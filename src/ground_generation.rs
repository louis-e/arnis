//! Ground layer generation — surface blocks, vegetation, shorelines, and underground fill.
//!
//! This module handles the final terrain pass that runs after all OSM element
//! processing is complete. It iterates over every block in the bounding box and:
//!
//! - Selects surface and sub-surface blocks based on ESA WorldCover land cover
//!   classification and terrain slope.
//! - Blends shorelines between water and land.
//! - Places vegetation (grass, flowers, trees, crops) according to land cover class.
//! - Cleans up stray vegetation from road surfaces.
//! - Fills underground columns with stone and places a bedrock floor.
//!
//! The generation is done chunk-by-chunk for better cache locality when writing
//! to region files.

use crate::args::Args;
use crate::block_definitions::{
    create_stair_with_properties, BlockWithProperties, StairFacing, StairShape,
    COBBLED_DEEPSLATE_SLAB, COBBLESTONE_SLAB, IRON_BARS, POLISHED_DEEPSLATE_SLAB, SNOW_LAYER,
    STONE_BLOCK_SLAB, STONE_STAIRS,
};
use crate::block_definitions::{
    Block, AIR, ANDESITE, ANDESITE_SLAB, BEDROCK, BLACK_CONCRETE, BRICK, CARROTS, COARSE_DIRT,
    COBBLED_DEEPSLATE, COBBLESTONE, CRACKED_STONE_BRICKS, CYAN_TERRACOTTA, DEAD_BUSH, DIRT,
    DIRT_PATH, FARMLAND, FERN, GRASS, GRASS_BLOCK, GRAVEL, GRAY_CONCRETE, GRAY_CONCRETE_POWDER,
    HAY_BALE, LARGE_FERN_LOWER, LIGHT_GRAY_CONCRETE, LIGHT_GRAY_CONCRETE_POWDER, MOSS_BLOCK, MUD,
    OAK_PLANKS, PACKED_ICE, PODZOL, POLISHED_ANDESITE, POTATOES, RED_SAND, SAND, SANDSTONE,
    SMOOTH_STONE, SNOW_BLOCK, STONE, STONE_BRICKS, TALL_GRASS_BOTTOM, TALL_GRASS_TOP, WATER, WHEAT,
    WHITE_CONCRETE, YELLOW_CONCRETE,
};
use crate::coordinate_system::cartesian::{XZBBox, XZPoint};
use crate::element_processing::bridges::BridgeSurfaceMap;
use crate::element_processing::field_texture::{place_cover, CroplandGrid, Plot};
use crate::element_processing::highways::{COBBLED, SIDEWALK_PAVING};
use crate::element_processing::swimming_pools;
use crate::element_processing::tree;
use crate::floodfill_cache::BuildingFootprintBitmap;
use crate::ground::Ground;
use crate::ground_decoration::{LOOSE_PLANTS, STACKED_PLANT_PARTS, WOOD};
use crate::land_cover;
use crate::progress::emit_gui_progress_update;
use crate::terrain_surface;
use crate::world_editor::WorldEditor;
use crate::world_editor::{min_y, terrain_floor_y};
use colored::Colorize;
use indicatif::{ProgressBar, ProgressStyle};
use rand::RngExt;

// Salts that keep the undergrowth fields independent of each other.
const SALT_FOREST_FLOOR: u32 = 0xF0E5_7F10;
const SALT_FOREST_LITTER: u32 = 0xF0E5_7117;
const SALT_SHRUB_FLOOR: u32 = 0x5B7B_F10A;
const SALT_SHRUB_DIRT: u32 = 0x5B7B_D127;
const SALT_BARE_EARTH: u32 = 0xBA4E_EA27;
const SALT_SWARD: u32 = 0x5A7D_0001;
const SALT_TALL_SWARD: u32 = 0x5A7D_0002;
const SALT_WETLAND_POOLS: u32 = 0x9001_5E75;
const SALT_PAVING_WEAR: u32 = 0xBA7E_3EA1;
const SALT_PAVING_KIND: u32 = 0xBA7E_3EA2;
const SALT_GARDEN: u32 = 0x6A2D_E001;
const SALT_GARDEN_SWARD: u32 = 0x6A2D_E002;
const SALT_PATIO: u32 = 0x6A2D_E003;
/// Share of the wild sward a mown park lawn keeps, as short grass only.
const MOWN_SWARD: f64 = 0.25;

/// Keep a mown strip beside a paved circuit, as wide as half the rendered track (up to
/// six blocks). Pit lanes only need one or two clear blocks at the edge. Follow the
/// road stamp round bends and across way splits. Short runs of cells keep the masks
/// local even for distant circuits or one long diagonal straight.
pub(crate) fn raceway_runoff(
    elements: &[crate::osm_parser::ProcessedElement],
    world: &XZBBox,
    scale: f64,
) -> Option<crate::floodfill_cache::HeldColumns> {
    use crate::element_processing::{highways::in_road_stamp, raceways};
    use crate::floodfill_cache::{CoordinateBitmap, HeldColumns};
    use crate::osm_parser::ProcessedElement;

    let mut masks = Vec::new();
    for element in elements {
        let ProcessedElement::Way(way) = element else {
            continue;
        };
        if way.tags.get("highway").map(String::as_str) != Some("raceway") {
            continue;
        }
        let radius = if let Some(half) = raceways::runoff_half_width(way, scale) {
            half + half.min(6)
        } else if let Some(half) = raceways::pit_half_width(way, scale) {
            half + ((2.0 * scale).round() as i32).clamp(1, 2)
        } else {
            continue;
        };
        for run in raceways::way_cells(way).chunks(128) {
            let (mut x0, mut z0) = run[0];
            let (mut x1, mut z1) = run[0];
            for &(x, z) in run {
                x0 = x0.min(x);
                z0 = z0.min(z);
                x1 = x1.max(x);
                z1 = z1.max(z);
            }
            let Ok(bounds) = XZBBox::rect_from_min_max(
                (x0 - radius).max(world.min_x()),
                (z0 - radius).max(world.min_z()),
                (x1 + radius).min(world.max_x()),
                (z1 + radius).min(world.max_z()),
            ) else {
                continue;
            };
            let mut cells = CoordinateBitmap::new(&bounds);
            for &(x, z) in run {
                for dz in -radius..=radius {
                    for dx in -radius..=radius {
                        if in_road_stamp(dx, dz, radius) {
                            cells.set(x + dx, z + dz);
                        }
                    }
                }
            }
            masks.push(cells);
        }
    }
    HeldColumns::new(masks)
}

/// Per-chunk cache of ground Y values.
///
/// Each Minecraft-chunk worth of surface/vegetation/depth logic fires
/// roughly 20-plus `get_ground_level` lookups per cell (own column + 8
/// water-column neighbours + 8 depth-fill neighbours + a handful of
/// slope/surface checks). At a typical city bbox that's ~10⁸ calls,
/// each touching the road-override map, an elevation-grid bilinear, and
/// a few f32→f64 casts. Precomputing one Y per cell up front — via a
/// flat 256-entry stack array aligned to the chunk's 16×16 footprint —
/// turns the 20-plus per-cell calls into stack array reads for
/// everything inside the chunk; neighbours that escape the chunk
/// boundary fall back to `editor.get_ground_level`. The cache is
/// populated once per chunk, read many times, then dropped.
struct ChunkGroundCache {
    /// Row-major `16*lz + lx` where `lx = x - base_x`, `lz = z - base_z`.
    /// Positions outside `[min_x..=max_x, min_z..=max_z]` are never read.
    grid: [i32; 256],
    base_x: i32,
    base_z: i32,
    min_x: i32,
    max_x: i32,
    min_z: i32,
    max_z: i32,
}

impl ChunkGroundCache {
    #[inline]
    fn populate(
        editor: &WorldEditor,
        chunk_x: i32,
        chunk_z: i32,
        min_x: i32,
        max_x: i32,
        min_z: i32,
        max_z: i32,
    ) -> Self {
        let base_x = chunk_x << 4;
        let base_z = chunk_z << 4;
        let mut grid = [0i32; 256];
        for x in min_x..=max_x {
            for z in min_z..=max_z {
                let lx = (x - base_x) as usize;
                let lz = (z - base_z) as usize;
                grid[lz * 16 + lx] = editor.get_ground_level(x, z);
            }
        }
        ChunkGroundCache {
            grid,
            base_x,
            base_z,
            min_x,
            max_x,
            min_z,
            max_z,
        }
    }

    /// Get the ground Y at `(nx, nz)`. Cached for cells inside this chunk's
    /// populated range; falls through to `editor.get_ground_level` for
    /// neighbour reads that cross a chunk boundary.
    #[inline]
    fn get(&self, editor: &WorldEditor, nx: i32, nz: i32) -> i32 {
        if nx >= self.min_x && nx <= self.max_x && nz >= self.min_z && nz <= self.max_z {
            let lx = (nx - self.base_x) as usize;
            let lz = (nz - self.base_z) as usize;
            self.grid[lz * 16 + lx]
        } else {
            editor.get_ground_level(nx, nz)
        }
    }

    /// Blocks the column at (x, z) is filled down below its surface at `ground_y` so its
    /// side over a lower neighbour shows no gap: past the lowest of the eight around it,
    /// two at least, and capped so an extreme step stays cheap.
    #[inline]
    fn seal_depth(&self, editor: &WorldEditor, x: i32, z: i32, ground_y: i32) -> i32 {
        let mut lowest = ground_y;
        for (dx, dz) in [
            (-1, 0),
            (1, 0),
            (0, -1),
            (0, 1),
            (-1, -1),
            (-1, 1),
            (1, -1),
            (1, 1),
        ] {
            lowest = lowest.min(self.get(editor, x + dx, z + dz));
        }
        (ground_y - lowest + 1).clamp(2, 64)
    }
}

/// Water answers for one chunk and the ring of columns around it.
///
/// Every column asks about itself and its eight neighbours, so each answer was worked
/// out up to nine times, three block lookups apiece. The ground pass only writes water
/// into the column it is on (trees keep water on their blacklist), so an answer holds
/// until that column is processed, and is forgotten then.
struct WaterColumnMemo {
    base_x: i32,
    base_z: i32,
    /// Row-major over the 18x18 window: 0 not asked yet, 1 dry, 2 water.
    state: [u8; 18 * 18],
}

impl WaterColumnMemo {
    fn new(chunk_x: i32, chunk_z: i32) -> Self {
        Self {
            base_x: (chunk_x << 4) - 1,
            base_z: (chunk_z << 4) - 1,
            state: [0; 18 * 18],
        }
    }

    #[inline]
    fn slot(&self, x: i32, z: i32) -> Option<usize> {
        let (dx, dz) = (x - self.base_x, z - self.base_z);
        ((0..18).contains(&dx) && (0..18).contains(&dz)).then_some((dz * 18 + dx) as usize)
    }

    #[inline]
    fn get(&mut self, x: i32, z: i32, probe: impl FnOnce() -> bool) -> bool {
        let Some(i) = self.slot(x, z) else {
            return probe();
        };
        match self.state[i] {
            1 => false,
            2 => true,
            _ => {
                let water = probe();
                self.state[i] = 1 + u8::from(water);
                water
            }
        }
    }

    /// Called once the column has been processed, which may have put water in it.
    #[inline]
    fn forget(&mut self, x: i32, z: i32) {
        if let Some(i) = self.slot(x, z) {
            self.state[i] = 0;
        }
    }
}

/// Whether the canopy map covers this column's lattice cell, and whether it
/// wants a trunk rooted here. Decided once per cell, at the cell's own trunk
/// slot, since every column in a cell snaps to that slot anyway. An unmeasured
/// cell reports `(false, false)` so the land cover keeps its say.
#[allow(clippy::too_many_arguments)]
pub(crate) fn canopy_verdict(
    ground: &Ground,
    x: i32,
    z: i32,
    origin_x: i32,
    origin_z: i32,
    spacing: i32,
    tree_pack: Option<&crate::trees::region::RegionLibrary>,
    scale: f64,
) -> (bool, bool) {
    let (x0, z0) = crate::trees::schematic::slot_cell(x, z, spacing);
    let cell = XZPoint::new(x0 - origin_x, z0 - origin_z);
    if (x, z) != crate::trees::schematic::trunk_slot_s(x, z, spacing) {
        return (ground.canopy_measured(cell, spacing), false);
    }
    let Some((fraction, top)) = ground.canopy_cell(cell, spacing) else {
        return (false, false);
    };
    let p = match tree_pack {
        None => crate::canopy::flat_slot_probability(
            fraction,
            spacing,
            crate::canopy::COLUMNS_PER_TREE_LEGACY,
        ),
        Some(_) if scale < crate::element_processing::tree::MICRO_TREE_MAX_SCALE => {
            crate::canopy::flat_slot_probability(
                fraction,
                spacing,
                crate::canopy::COLUMNS_PER_TREE_MICRO,
            )
        }
        // The crown the pack grows at the height the cell measured.
        Some(pack) => {
            let height = ((f64::from(top) * scale).round() as i32).max(1);
            crate::canopy::slot_probability(fraction, spacing, pack.crown_columns(height))
        }
    };
    // Its own salt, so no existing draw shifts when the option is off.
    let roll = (land_cover::coord_hash(x ^ 0x434D, z ^ 0x484D) % 10_000) as f64 / 10_000.0;
    (true, roll < p)
}

/// Generate the ground layer for the entire bounding box.
///
/// This must be called after all OSM element processing is complete and the
/// flood-fill / highway caches have been dropped. Regions remain in memory
/// and are saved in parallel by `save_java()` after generation completes.
pub fn generate_ground_layer(
    editor: &mut WorldEditor,
    ground: &Ground,
    args: &Args,
    xzbbox: &XZBBox,
    building_footprints: &BuildingFootprintBitmap,
    tunnel_footprint: &BuildingFootprintBitmap,
    bridge_surface: &BridgeSurfaceMap,
) -> Result<(), String> {
    generate_ground_region(
        editor,
        ground,
        args,
        xzbbox,
        building_footprints,
        tunnel_footprint,
        bridge_surface,
        xzbbox.min_x(),
        xzbbox.max_x(),
        xzbbox.min_z(),
        xzbbox.max_z(),
        true,
    );
    Ok(())
}

/// Generate ground for `[iter_min_*..=iter_max_*]`. The shared grid is indexed against
/// `xzbbox` (main origin); per-tile callers pass the main bbox + strict tile iter bounds.
#[allow(clippy::too_many_arguments)]
pub fn generate_ground_region(
    editor: &mut WorldEditor,
    ground: &Ground,
    args: &Args,
    xzbbox: &XZBBox,
    building_footprints: &BuildingFootprintBitmap,
    tunnel_footprint: &BuildingFootprintBitmap,
    bridge_surface: &BridgeSurfaceMap,
    iter_min_x: i32,
    iter_max_x: i32,
    iter_min_z: i32,
    iter_max_z: i32,
    show_progress: bool,
) {
    // `Some` only off Earth, where the body's palette replaces land cover and
    // every Earth-only surface pass is off.
    let planetary_body = (!args.body.is_earth()).then_some(args.body);
    let center_lat = ground
        .anchor()
        .or(args.bbox.as_ref())
        .map(|b| (b.min().lat() + b.max().lat()) * 0.5)
        .unwrap_or(0.0);
    let has_land_cover = ground.has_land_cover();
    let has_canopy = ground.has_canopy();
    let tree_spacing = editor.tree_slot_spacing();
    let tree_pack = editor.tree_pack();
    let terrain_enabled = ground.elevation_enabled;
    let has_survey = ground.has_survey();
    let garden_reach = GardenReach::at(args.scale);

    let total_blocks: u64 =
        (iter_max_x - iter_min_x + 1).max(0) as u64 * (iter_max_z - iter_min_z + 1).max(0) as u64;
    let desired_updates: u64 = 1500;
    let batch_size: u64 = (total_blocks / desired_updates).max(1);

    let mut block_counter: u64 = 0;

    if show_progress {
        println!("{} Generating ground...", "[6/7]".bold());
        emit_gui_progress_update(70.0, "Generating ground...");
    }

    let ground_pb: ProgressBar = if show_progress {
        ProgressBar::new(total_blocks)
    } else {
        ProgressBar::hidden()
    };
    ground_pb.set_style(
        ProgressStyle::default_bar()
            .template("{spinner:.green} [{elapsed_precise}] [{bar:45}] {pos}/{len} blocks ({eta})")
            .unwrap()
            .progress_chars("█▓░"),
    );

    let mut gui_progress_grnd: f64 = 70.0;
    let mut last_emitted_progress: f64 = gui_progress_grnd;
    let total_iterations_grnd: f64 = total_blocks as f64;
    let progress_increment_grnd: f64 = 20.0 / total_iterations_grnd;

    // Process ground generation chunk-by-chunk for better cache locality.
    // This keeps the same region/chunk HashMap entries hot in CPU cache,
    // rather than jumping between regions on every Z iteration.
    let min_chunk_x = iter_min_x >> 4;
    let max_chunk_x = iter_max_x >> 4;
    let min_chunk_z = iter_min_z >> 4;
    let max_chunk_z = iter_max_z >> 4;

    // Snow line and the band over which snow thickens into full cover.
    let snow_line = terrain_surface::SnowLine::new(ground, center_lat, args.rotation);
    // Wetland at or under it may be tidal flat, which keeps its mud.
    let sea_max_y = ground.sea_surface_max_y();
    let cropland = CroplandGrid::new(args.fields, args.scale);
    // Share of forest-floor grass that grows as ferns, by the habitat the forest is in.
    // Undergrowth thins out with dryness: sparse in deserts, thinner on steppe,
    // full in savanna, temperate and boreal country.
    let climate_sward = |climate| match climate {
        crate::climate::Climate::HotDesert => 0.25,
        crate::climate::Climate::ColdDesert => 0.3,
        crate::climate::Climate::IceCap => 0.3,
        crate::climate::Climate::HotSteppe => 0.55,
        crate::climate::Climate::ColdSteppe => 0.7,
        crate::climate::Climate::Tundra => 0.7,
        crate::climate::Climate::DryContinental => 0.85,
        crate::climate::Climate::Boreal => 0.9,
        crate::climate::Climate::Temperate | crate::climate::Climate::TropicalSavanna => 1.0,
    };
    // Read per chunk, as the ecoregion under the forest can change across the area.
    let fern_share_at = |x: i32, z: i32| {
        let point = XZPoint::new(x - xzbbox.min_x(), z - xzbbox.min_z());
        match crate::ground_decoration::habitat(
            land_cover::LC_TREE_COVER,
            ground.climate_at(point),
            ground.local_lat(point).unwrap_or(center_lat).abs(),
            false,
            ground.ecoregion(point),
        ) {
            Some(crate::ground_decoration::Habitat::Taiga) => 0.45,
            Some(crate::ground_decoration::Habitat::Jungle) => 0.3,
            _ => 0.12,
        }
    };

    // A flat world fills columns the outline leaves out, so a cut chunk's edge is no trench;
    // Bedrock, Luanti and Hytale are void around the area anyway.
    let shaped = xzbbox.outline().is_some();
    let filler_outside = shaped && args.world_type == crate::args::WorldType::Flat && args.java();

    for chunk_x in min_chunk_x..=max_chunk_x {
        for chunk_z in min_chunk_z..=max_chunk_z {
            // Calculate the block range for this chunk, clamped to bbox
            let chunk_min_x = (chunk_x << 4).max(iter_min_x);
            let chunk_max_x = ((chunk_x << 4) + 15).min(iter_max_x);
            let chunk_min_z = (chunk_z << 4).max(iter_min_z);
            let chunk_max_z = ((chunk_z << 4) + 15).min(iter_max_z);
            // A chunk the outline misses stays unwritten, filled by the save like the area's surroundings.
            if shaped && !xzbbox.touches_rect(chunk_min_x, chunk_min_z, chunk_max_x, chunk_max_z) {
                let cells = ((chunk_max_x - chunk_min_x + 1).max(0)
                    * (chunk_max_z - chunk_min_z + 1).max(0)) as u64;
                block_counter += cells;
                ground_pb.set_position(block_counter);
                if show_progress {
                    gui_progress_grnd += progress_increment_grnd * cells as f64;
                }
                continue;
            }
            let forest_fern_share = fern_share_at((chunk_x << 4) + 8, (chunk_z << 4) + 8);
            let forest_floor = {
                let point = XZPoint::new(
                    (chunk_x << 4) + 8 - xzbbox.min_x(),
                    (chunk_z << 4) + 8 - xzbbox.min_z(),
                );
                forest_floor_kind(ground, point, ground.climate_at(point), || {
                    ground.local_lat(point).unwrap_or(center_lat).abs()
                })
            };
            // Dwellings' gardens, worked out on the chunk's first built-up column.
            let mut gardens: Option<Option<Box<[bool; 256]>>> = None;
            // Fallen rock is only looked for where the relief could hold a cliff.
            let talus_field = (terrain_enabled && planetary_body.is_none())
                .then(|| {
                    terrain_surface::TalusField::new(
                        ground,
                        chunk_x,
                        chunk_z,
                        (xzbbox.min_x(), xzbbox.min_z()),
                    )
                })
                .flatten();

            // Precompute a per-chunk ground-Y cache so subsequent lookups
            // (main column + water-column + depth-fill neighbours, ~20+ per
            // cell) hit a stack array instead of re-running the bilinear
            // elevation interpolation. Only populated when terrain is on —
            // the flat-ground path never calls `editor.get_ground_level`.
            let chunk_ground_cache = terrain_enabled.then(|| {
                ChunkGroundCache::populate(
                    editor,
                    chunk_x,
                    chunk_z,
                    chunk_min_x,
                    chunk_max_x,
                    chunk_min_z,
                    chunk_max_z,
                )
            });

            let mut water_memo = WaterColumnMemo::new(chunk_x, chunk_z);
            // The columns that get bedrock, bit x of row z, laid in one go at the end.
            let mut bedrock = [0u16; 16];

            // --fillground fast path: bulk-fill fully-buried sections to
            // Uniform(STONE) so the per-column loop only walks the boundary
            // section. Gated on full bbox coverage so out-of-bbox columns
            // don't get stone underneath.
            let mut column_fill_y_min = terrain_floor_y() + 1;
            if args.fillground {
                let chunk_fully_in_bbox = chunk_min_x == chunk_x << 4
                    && chunk_max_x == (chunk_x << 4) + 15
                    && chunk_min_z == chunk_z << 4
                    && chunk_max_z == (chunk_z << 4) + 15;
                let rotated_in = chunk_fully_in_bbox
                    && ground.is_in_rotated_bounds(chunk_min_x, chunk_min_z)
                    && ground.is_in_rotated_bounds(chunk_max_x, chunk_min_z)
                    && ground.is_in_rotated_bounds(chunk_min_x, chunk_max_z)
                    && ground.is_in_rotated_bounds(chunk_max_x, chunk_max_z)
                    // Whole sections would put stone under columns an outline leaves out.
                    && (!shaped
                        || xzbbox.covers_rect(chunk_min_x, chunk_min_z, chunk_max_x, chunk_max_z));
                if rotated_in {
                    let min_ground_y: i32 = if let Some(ref cache) = chunk_ground_cache {
                        cache
                            .grid
                            .iter()
                            .copied()
                            .min()
                            .unwrap_or(args.ground_level)
                    } else {
                        args.ground_level
                    };
                    // Compare in i32: `as i8` on a section index below -128 wraps positive,
                    // which would pass the ordering check and stone-fill the whole column.
                    // Bounded below by the terrain floor, so an extended world floor does not
                    // stone-fill ~127 sections per chunk down to Y=-2032.
                    //
                    // This fills WHOLE sections, so it relies on the terrain floor sitting on a
                    // section boundary (set_terrain_floor_y snaps it). Otherwise the part of the
                    // bottom section below the floor would be stone under the bedrock plane.
                    debug_assert_eq!(terrain_floor_y().rem_euclid(16), 0);
                    let bottom_section = terrain_floor_y().div_euclid(16);
                    // section_top = section_y*16 + 15 <= min_ground_y - 3
                    let top_section = (min_ground_y - 18).div_euclid(16);
                    let in_i8 = (i8::MIN as i32..=i8::MAX as i32).contains(&bottom_section)
                        && (i8::MIN as i32..=i8::MAX as i32).contains(&top_section);
                    if in_i8 && top_section >= bottom_section {
                        let all_clean = editor.bulk_fill_chunk_sections_below(
                            chunk_x,
                            chunk_z,
                            bottom_section as i8,
                            top_section as i8,
                            STONE,
                        );
                        if all_clean {
                            column_fill_y_min = (top_section + 1) * 16;
                        }
                    }
                }
            }

            for x in chunk_min_x..=chunk_max_x {
                for z in chunk_min_z..=chunk_max_z {
                    // Skip blocks outside the rotated original bounding box
                    let outside_outline = shaped && !xzbbox.contains(&XZPoint::new(x, z));
                    if !ground.is_in_rotated_bounds(x, z) || outside_outline {
                        if outside_outline && filler_outside {
                            editor.set_filler_outside_outline(x, z);
                        }
                        block_counter += 1;
                        if block_counter.is_multiple_of(batch_size) {
                            ground_pb.set_position(block_counter);
                        }
                        continue;
                    }

                    // Get ground level. When terrain is enabled, pull from the
                    // per-chunk cache (one populated lookup, no bilinear); when
                    // disabled, use the constant ground_level.
                    let ground_y = if let Some(ref cache) = chunk_ground_cache {
                        cache.get(editor, x, z)
                    } else {
                        args.ground_level - i32::from(editor.on_sunk_street(x, z))
                    };

                    let coord = XZPoint::new(x - xzbbox.min_x(), z - xzbbox.min_z());
                    let climate = ground.climate_at(coord);
                    // Slope once per column (used for surface selection and depth), from
                    // unrounded heights so a contour doesn't flicker between tiers.
                    let (slope_f, gradient) = if terrain_enabled {
                        ground.slope_and_gradient(coord)
                    } else {
                        (0.0, (0.0, 0.0))
                    };
                    let slope = slope_f.round() as i32;

                    // On steep terrain, override any existing OSM surface block
                    // (e.g., a quarry's stone, a park's grass) with slope-appropriate
                    // rock material. Steep cliffs should always look like rock.
                    //
                    // Threshold must match the first "rock" tier below (`slope > 4`).
                    // At `slope == 4`, the material cascade falls through to land-
                    // cover selection (grass / farmland / etc.), so force-replacing
                    // at that slope would wipe e.g. a `landuse=quarry` STONE surface
                    // with GRASS_BLOCK for no good reason — it's only a 27° hiking
                    // slope, not a cliff.
                    //
                    // Mapped sand and scree hold up to their angle of repose (~34°, below the
                    // `slope > 6` tier), so a dune's slip face stays sand, not a stripe of
                    // scree down the dune field.
                    let lies = |blocks: &[Block]| {
                        editor.check_for_block_absolute(x, ground_y, z, Some(blocks), None)
                    };
                    let steep_override = terrain_enabled
                        && slope > 4
                        && (slope > 6
                            || !(lies(&[SAND, RED_SAND])
                                || editor
                                    .ground_marks(crate::world_editor::GroundMark::Scree)
                                    .is_some_and(|m| m.contains(x, z))
                                    && lies(crate::element_processing::natural::SCREE)));
                    let mut did_underfill = false;
                    // A ski run lays groomed snow whatever the ground would be.
                    let piste = editor.piste_ground(x, z);

                    // Mapped stone under snow or on bare ground snows and screes like the ground.
                    let has_existing_stone =
                        editor.check_for_block_absolute(x, ground_y, z, Some(&[STONE]), None)
                            && snow_line.depth(x, z, ground_y) < terrain_surface::SNOW_MIN_DEPTH
                            && !(has_land_cover
                                && matches!(
                                    ground.cover_class(coord),
                                    land_cover::LC_BARE | land_cover::LC_SNOW_ICE
                                ));

                    // Determine surface and under-block material for this column.
                    // steep_override means we always compute & place the right blocks,
                    // even if OSM already placed something here.
                    if steep_override || piste.is_some() || !has_existing_stone {
                        // Handle ESA water with variable depth as a special case.
                        // Use bilinear interpolation of the water grid to produce
                        // organic shorelines instead of rectangular grid-cell edges.
                        //
                        // water_distance > 0 acts as a floor: cells the grid already
                        // classifies as water are ALWAYS treated as water.  The blend
                        // can only EXTEND water into land (organic fringe), never
                        // retract it — so OSM rivers that overlap ESA water pixels
                        // are never overwritten with grass.
                        let blend_is_water = has_land_cover && ground.water_blend_is_water(coord);
                        let grid_is_water = has_land_cover && ground.water_distance(coord) > 0;
                        // Probe a column for water at its *own* ground level.
                        // Previously this closed over the outer-cell ground_y,
                        // so probing a neighbour column whose terrain sits at
                        // a different elevation (common on any sloped terrain)
                        // scanned the wrong Y range and silently missed water
                        // that OSM had placed at the neighbour's own ground
                        // level. Per-probe get_ground_level is a cheap
                        // bilinear lookup and fixes the false negatives in
                        // the osm_gap detection below.
                        let has_water_in_column = |wx: i32, wz: i32| {
                            // Pull from the chunk cache so the 9-neighbour
                            // fan-out around each cell doesn't trigger nine
                            // bilinear interpolations per cell. In flat-ground
                            // mode every column has the same constant Y, so
                            // we skip the `editor.get_ground_level` fallback
                            // (road overrides in flat mode always resolve to
                            // the same `args.ground_level` anyway).
                            let gy = match chunk_ground_cache {
                                Some(ref cache) => cache.get(editor, wx, wz),
                                None => args.ground_level,
                            };
                            editor.column_holds(WATER, wx, wz, gy, gy + 2)
                        };
                        let mut water_at = |wx: i32, wz: i32| {
                            water_memo.get(wx, wz, || has_water_in_column(wx, wz))
                        };
                        let placed_water = water_at(x, z);
                        let osm_gap = if placed_water {
                            false
                        } else {
                            let water_n = water_at(x, z - 1);
                            let water_s = water_at(x, z + 1);
                            let water_w = water_at(x - 1, z);
                            let water_e = water_at(x + 1, z);
                            let water_ne = water_at(x + 1, z - 1);
                            let water_nw = water_at(x - 1, z - 1);
                            let water_se = water_at(x + 1, z + 1);
                            let water_sw = water_at(x - 1, z + 1);

                            // Fill single-cell gaps when water spans opposite neighbors.
                            (water_n && water_s)
                                || (water_e && water_w)
                                || (water_ne && water_sw)
                                || (water_nw && water_se)
                        };
                        // Water classification: hard threshold on the
                        // Gaussian-smoothed water_blend_grid. Combined with
                        // the grid-level smoothing in `smooth_class_boundaries`
                        // this produces a clean curved shoreline contour —
                        // the 0.5 isoline of the smoothed water mask —
                        // instead of either the raw ESA 10 m rectangle grid
                        // or a stochastic noise-dithered transition.
                        let is_esa_water =
                            grid_is_water || placed_water || osm_gap || blend_is_water;

                        let mut water_y = 0;
                        let mut place_esa_water = false;
                        // A fountain on a slope can sit several blocks below
                        // the terrain. A second bed above it would fall into it.
                        if is_esa_water && !steep_override && !editor.in_fountain(x, z) {
                            // Snap water to local minimum on steep terrain to compensate
                            // for ESA/DEM spatial misalignment in canyons
                            let wy = ground.water_level(coord);
                            // Skip columns that sit above the water surface to avoid
                            // buried water pockets inside slopes.
                            if ground_y <= wy {
                                water_y = wy;
                                place_esa_water = true;
                            } else if grid_is_water && ground.is_interior_water(coord) {
                                // A step inside the body, not a bank the snap pulled
                                // below: water here, not a line of grass across the river.
                                water_y = ground_y;
                                place_esa_water = true;
                            }
                        }

                        if place_esa_water {
                            // Pre-paint. carve_lc_water_pass later overwrites LC_WATER
                            // cells with depth; the blended fringe keeps this bed.
                            editor.set_block_if_absent_absolute(WATER, x, water_y, z);
                            let (bed, under) = crate::water_depth::shallow_bed(editor, x, z);
                            if water_y - 1 > min_y() {
                                editor.set_block_if_absent_absolute(bed, x, water_y - 1, z);
                            }
                            if water_y - 2 > min_y() {
                                editor.set_block_if_absent_absolute(under, x, water_y - 2, z);
                            }
                        } else {
                            let cover_here = if has_land_cover {
                                ground.cover_class(coord)
                            } else {
                                0
                            };
                            // A pavement along a street with buildings, worked out once.
                            let street_here =
                                cover_here == land_cover::LC_BUILT_UP && street_side(editor, x, z);
                            let rock = terrain_surface::Rock::at(climate, x, z, |sx, sz| {
                                let p = XZPoint::new(sx - xzbbox.min_x(), sz - xzbbox.min_z());
                                ground.ecoregion(p)
                            });
                            // Snow by altitude and terrain shape. An ESA snow/ice cell near
                            // the snow line or in a cold climate is a glacier, which keeps
                            // patches of old snow even below the line.
                            let mut snow_depth = snow_line.depth(x, z, ground_y);
                            let glacier = planetary_body.is_none()
                                && terrain_surface::is_glacier_cover(cover_here)
                                && terrain_surface::is_plausible_ice(snow_depth, climate);
                            if glacier {
                                snow_depth = terrain_surface::glacier_depth(snow_depth);
                            }
                            let snow = if piste.is_some() {
                                terrain_surface::Snow::Block
                            } else if planetary_body.is_some()
                                || snow_depth < terrain_surface::SNOW_MIN_DEPTH
                            {
                                terrain_surface::Snow::None
                            } else {
                                terrain_surface::snow_cover(
                                    snow_depth,
                                    slope_f,
                                    || ground.convexity(coord),
                                    snow_line.shade(gradient, slope_f),
                                    x,
                                    z,
                                )
                            };

                            // Below a cliff, from gentle ground up to the talus's own angle.
                            let talus = match &talus_field {
                                Some(field)
                                    if slope <= 6 && terrain_surface::takes_talus(cover_here) =>
                                {
                                    field.near(x, z, ground.level_exact(coord))
                                }
                                _ => 0.0,
                            };
                            let talus_block =
                                terrain_surface::talus_palette(x, z, talus, cover_here, rock);
                            // Whether the cascade below laid this column's forest floor or garden.
                            let mut floored = false;
                            let mut gardened = false;
                            let garden_here = cover_here == land_cover::LC_BUILT_UP
                                && gardens
                                    .get_or_insert_with(|| {
                                        garden_columns(
                                            editor,
                                            building_footprints,
                                            garden_reach,
                                            chunk_x,
                                            chunk_z,
                                        )
                                    })
                                    .as_ref()
                                    .is_some_and(|g| g[((z & 15) * 16 + (x & 15)) as usize]);
                            // Forest cover outside measured clearings, or open cover inside a stand.
                            let floor_here = forest_floor.filter(|_| match cover_here {
                                land_cover::LC_TREE_COVER => ground
                                    .canopy_height_m(coord)
                                    .is_none_or(|h| h >= crate::canopy::CANOPY_MIN_M),
                                land_cover::LC_GRASSLAND | land_cover::LC_SHRUBLAND => {
                                    in_closed_stand(ground, coord)
                                }
                                _ => false,
                            });

                            // The field plot this column's cropland surface came from.
                            let mut cropland_plot: Option<(Plot, Block)> = None;
                            // Determine surface and sub-surface blocks based on available data
                            let (surface_block, under_block) = if let Some(body) = planetary_body {
                                // No land cover off Earth, so this replaces the
                                // whole ESA cascade below.
                                crate::celestial::surface_palette(
                                    body, slope, center_lat, ground_y, x, z,
                                )
                            } else if has_land_cover {
                                // ESA WorldCover + slope-based material selection
                                let cover = cover_here;

                                // Steep terrain overrides land cover classification.
                                //
                                // slope is max-min of 4 cardinal neighbours sampled
                                // STEP=4 away, so `slope = 8 · tan(incline)`. Thresholds:
                                //
                                //   slope > 8  → ≥ 45° : sheer cliff face
                                //   slope > 6  → ≥ 37° : very steep rocky face
                                //   slope > 4  → ≥ 27° : steep slope, soil between outcrops
                                //   slope ≤ 4  → < 27° : falls through to land cover
                                //                        (alpine meadow, forest, etc.)
                                //
                                // We don't force rock materials onto 21–27° slopes
                                // any more — that's a normal hiking incline where
                                // grass and trees belong.
                                if let Some(p) = talus_block {
                                    p
                                } else if slope > 4 {
                                    terrain_surface::steep_palette(
                                        x,
                                        z,
                                        ground_y,
                                        slope,
                                        cover,
                                        rock,
                                        || ground.convexity(coord),
                                    )
                                } else if glacier {
                                    terrain_surface::glacier_ice(x, z, slope, || {
                                        ground.convexity(coord)
                                    })
                                } else if let Some(p) = climate.surface_palette(
                                    cover,
                                    x,
                                    z,
                                    rock == terrain_surface::Rock::Red,
                                ) {
                                    p
                                } else if let Some(kind) = floor_here {
                                    floored = true;
                                    forest_floor_surface(x, z, kind)
                                } else {
                                    // Select surface block based on ESA land cover class
                                    match cover {
                                        land_cover::LC_TREE_COVER => (GRASS_BLOCK, DIRT),
                                        land_cover::LC_SHRUBLAND => {
                                            // Coarse-dirt patches on a fifth of the ground.
                                            let noise = ground_noise(x, z, 5, SALT_SHRUB_DIRT);
                                            let h = land_cover::coord_hash(x, z);
                                            if noise < 0.2 {
                                                if h.is_multiple_of(5) {
                                                    (GRASS_BLOCK, DIRT) // grass peek-through
                                                } else {
                                                    (COARSE_DIRT, DIRT) // dirt patch interior
                                                }
                                            } else {
                                                (GRASS_BLOCK, DIRT)
                                            }
                                        }
                                        land_cover::LC_GRASSLAND => (GRASS_BLOCK, DIRT),
                                        land_cover::LC_CROPLAND => match &cropland {
                                            // No plot under a column a mapped feature holds.
                                            Some(grid)
                                                if !editor
                                                    .block_exists_absolute(x, ground_y, z) =>
                                            {
                                                let plot = grid.plot_at(x, z);
                                                let top = plot.surface(x, z);
                                                cropland_plot = Some((plot, top));
                                                (top, DIRT)
                                            }
                                            _ => (FARMLAND, DIRT),
                                        },
                                        land_cover::LC_BUILT_UP
                                            if street_here
                                                && beside_asphalt(editor, x, ground_y, z) =>
                                        {
                                            (SMOOTH_STONE, STONE)
                                        }
                                        land_cover::LC_BUILT_UP if garden_here => {
                                            gardened = true;
                                            garden_surface(
                                                x,
                                                z,
                                                climate,
                                                rock == terrain_surface::Rock::Red,
                                            )
                                        }
                                        land_cover::LC_BUILT_UP if street_here => {
                                            (pavement_block(x, z), STONE)
                                        }
                                        // Ground reads the flag from args; roads and roofs read the
                                        // process flag set from the same args (surfaces::patches).
                                        land_cover::LC_BUILT_UP if args.surface_patches => {
                                            built_up_patch(x, z)
                                        }
                                        land_cover::LC_BUILT_UP => {
                                            let h = land_cover::coord_hash(x, z) % 100;
                                            if h < 72 {
                                                (STONE_BRICKS, STONE)
                                            } else if h < 87 {
                                                (CRACKED_STONE_BRICKS, STONE)
                                            } else if h < 92 {
                                                (STONE, STONE)
                                            } else {
                                                (COBBLESTONE, STONE)
                                            }
                                        }
                                        land_cover::LC_BARE | land_cover::LC_SNOW_ICE => {
                                            // Skip isolated bare pixels (surrounded by non-bare)
                                            // to avoid random single-block patches
                                            let neighbors_bare =
                                                [(-1i32, 0i32), (1, 0), (0, -1), (0, 1)]
                                                    .iter()
                                                    .filter(|(dx, dz)| {
                                                        let cc = ground.cover_class(XZPoint::new(
                                                            x + dx - xzbbox.min_x(),
                                                            z + dz - xzbbox.min_z(),
                                                        ));
                                                        cc == land_cover::LC_BARE
                                                            || cc == land_cover::LC_SNOW_ICE
                                                            || cc == land_cover::LC_BEACH
                                                    })
                                                    .count();
                                            let shape = || {
                                                terrain_surface::hollow_shape(
                                                    ground.convexity(coord),
                                                )
                                            };
                                            if neighbors_bare == 0 {
                                                // Isolated pixel - blend with surroundings
                                                (GRASS_BLOCK, DIRT)
                                            } else if ground_noise(x, z, 6, SALT_BARE_EARTH) < 0.45
                                            {
                                                // Bare/sparse terrain: earth patches at
                                                // ~6-block resolution between rock, whose
                                                // own patches come from a separate field.
                                                // Ribs shed their earth, hollows hold scree.
                                                match shape() {
                                                    s if s < -0.5 => {
                                                        terrain_surface::bare_rock_palette(x, z)
                                                    }
                                                    s if s > 0.35 => (
                                                        crate::climate::speckle(GRAVEL, x, z),
                                                        STONE,
                                                    ),
                                                    _ => (COARSE_DIRT, DIRT),
                                                }
                                            } else {
                                                terrain_surface::bare_rock_palette(x, z)
                                            }
                                        }
                                        // Sand, or shingle where it is cold. No slope
                                        // check needed: steep shores took the rock
                                        // tiers above.
                                        land_cover::LC_BEACH => {
                                            if matches!(
                                                climate,
                                                crate::climate::Climate::Tundra
                                                    | crate::climate::Climate::IceCap
                                            ) && value_noise_01(x + 41, z + 5, 6) < 0.7
                                            {
                                                (GRAVEL, STONE)
                                            } else {
                                                (SAND, SANDSTONE)
                                            }
                                        }
                                        // LC_WATER handled above with variable depth
                                        // Peat in the cold, marsh mud where it is warm or
                                        // tidal.
                                        land_cover::LC_WETLAND
                                            if terrain_surface::is_peat_climate(
                                                climate,
                                                ground.local_lat(coord).unwrap_or(center_lat).abs(),
                                            ) && sea_max_y.is_none_or(|s| ground_y > s) =>
                                        {
                                            terrain_surface::peat_bog(x, z)
                                        }
                                        land_cover::LC_WETLAND => (MUD, DIRT),
                                        land_cover::LC_MANGROVES => (MUD, DIRT),
                                        _ => (GRASS_BLOCK, DIRT),
                                    }
                                }
                            } else if let Some(p) = talus_block {
                                p
                            } else if terrain_enabled && slope > 4 {
                                // No land cover data: the same slope cascade, falling
                                // through to plain grass for the ≤4 slopes.
                                terrain_surface::steep_palette(
                                    x,
                                    z,
                                    ground_y,
                                    slope,
                                    0,
                                    rock,
                                    || ground.convexity(coord),
                                )
                            } else {
                                (GRASS_BLOCK, DIRT)
                            };

                            // Garden detail takes only the columns no mapped feature
                            // claimed: no surface placed, nothing sealed, no footprint;
                            // and only in towns, gardens, parks and woods, where its
                            // lawn and paving are what the laser tells apart.
                            let survey_owned = if has_survey && piste.is_none() {
                                ground.survey_cell(coord).filter(|_| {
                                    (!has_land_cover
                                        || crate::survey::place::claims_cover(cover_here))
                                        && !steep_override
                                        && talus_block.is_none()
                                        && !blend_is_water
                                        && !building_footprints.contains(x, z)
                                        && !editor.surface_is_sealed(x, z)
                                        && !editor.block_exists_absolute(x, ground_y, z)
                                })
                            } else {
                                None
                            };
                            // On a track's bed the laser's open or paved ground is the
                            // ballast, as under the rails themselves.
                            let survey_ground = survey_owned.and_then(|c| {
                                if matches!(
                                    c.kind,
                                    crate::survey::Kind::Paved | crate::survey::Kind::Bare
                                ) && editor.on_rail_bed(x, z)
                                {
                                    return Some((GRAVEL, STONE));
                                }
                                crate::survey::place::ground_blocks(c, x, z, cover_here)
                            });
                            // Measured ground wins over a guessed garden: no garden's
                            // plants or trees on it.
                            let (surface_block, under_block) = match survey_ground {
                                Some(blocks) => {
                                    cropland_plot = None;
                                    gardened = false;
                                    blocks
                                }
                                None => (surface_block, under_block),
                            };

                            // Banks keep their land cover. Beaches come from LC_BEACH
                            // and mapped sand, not from a sand ring around all water.

                            // Full snow cover takes over the surface, and so does any snow
                            // on ice, which the game won't hold as a layer. The under-block
                            // stays, so the faces of steps show the rock or ice below.
                            let surface_block = if (snow == terrain_surface::Snow::Block
                                || snow != terrain_surface::Snow::None
                                    && terrain_surface::is_ice(surface_block))
                                && !blend_is_water
                                && surface_block != WATER
                            {
                                SNOW_BLOCK
                            } else {
                                surface_block
                            };

                            // The garden is laid where no mapped feature holds the column
                            // and no snow covers it; its plants and trees grow only there.
                            let garden_laid = gardened
                                && surface_block != SNOW_BLOCK
                                && (steep_override
                                    || !editor.block_exists_absolute(x, ground_y, z));

                            // Snow faces where the run steps down, not rock.
                            let under_block = if piste.is_some() {
                                SNOW_BLOCK
                            } else {
                                under_block
                            };
                            if let Some(kind) = piste {
                                cropland_plot = None;
                                let rise = terrain_enabled
                                    .then(|| ground.level_exact(coord) - f64::from(ground_y) + 0.5);
                                crate::element_processing::pistes::lay_snow(
                                    editor, x, ground_y, z, rise, kind,
                                );
                            } else if steep_override {
                                // Force-replace existing OSM blocks on steep terrain
                                // Use blacklist to avoid replacing water/bedrock and
                                // common hard surfaces (roads/buildings). WHITE_CONCRETE
                                // protects lane-centre stripes and zebra crossings —
                                // without it, every dashed line on a hillside street
                                // gets buried under andesite/stone bricks by the
                                // slope-tier rock selector above. Cobbles and pavement are
                                // also natural rock, so they are told by the road mask.
                                let paved = (editor.surface_is_sealed(x, z)
                                    || editor.on_pedestrian_street(x, z))
                                    && editor.check_for_block_absolute(
                                        x,
                                        ground_y,
                                        z,
                                        Some(ROCKY_PAVING),
                                        None,
                                    );
                                let kept: &[Block] =
                                    if paved { ROCKY_PAVING } else { KEPT_ON_STEEP };
                                editor.set_block_absolute(
                                    surface_block,
                                    x,
                                    ground_y,
                                    z,
                                    None,
                                    Some(kept),
                                );
                            } else if talus_block.is_some_and(|(top, _)| top == surface_block) {
                                // Fallen rock buries a mapped meadow at the wall's foot too,
                                // never its roads, fields or paths.
                                editor.set_block_absolute(
                                    surface_block,
                                    x,
                                    ground_y,
                                    z,
                                    Some(terrain_surface::TALUS_BURIES),
                                    None,
                                );
                            } else {
                                // Snow can still take the plot's place.
                                if cropland_plot.is_some_and(|(_, top)| top != surface_block) {
                                    cropland_plot = None;
                                }
                                // Only replace the default lawn. Mapped surfaces, measured
                                // ground, paths and the pit lane itself keep their blocks.
                                let top = if !editor.pit_apron.is_empty()
                                    && surface_block == GRASS_BLOCK
                                    && editor.pit_apron.contains(&(x, z))
                                    && survey_ground.is_none()
                                    && !editor.is_barrier(x, z)
                                    && !editor.on_mapped_path(x, z)
                                    && !editor.surface_is_sealed(x, z)
                                    && !building_footprints.contains(x, z)
                                {
                                    SMOOTH_STONE
                                } else {
                                    surface_block
                                };
                                editor.set_block_if_absent_absolute(top, x, ground_y, z);
                            }

                            // Don't place dirt/under blocks below water surfaces.
                            // OSM water (rivers, lakes) is placed during element processing;
                            // placing dirt underneath would show through shallow water.
                            let top = editor.get_block_absolute(x, ground_y, z);
                            let surface_is_water = top == Some(WATER);

                            // Streets a block below their sidewalks, edged by a stair curb.
                            let shift = if surface_is_water
                                || building_footprints.contains(x, z)
                                || piste.is_some()
                            {
                                0
                            } else {
                                // A mapped sidewalk by a sunk street is one whatever the land
                                // cover, as by a river.
                                let mapped = editor.on_mapped_path(x, z)
                                    && sunk_street_in_sight(editor, x, z);
                                street_step(
                                    editor,
                                    x,
                                    ground_y,
                                    z,
                                    street_here || mapped,
                                    &|e, a, b| {
                                        e.on_mapped_path(a, b)
                                            || (has_land_cover
                                                && e.cover_class(a, b) == land_cover::LC_BUILT_UP
                                                && street_side(e, a, b))
                                    },
                                )
                            };
                            // The step may have laid a curb or a ramp without moving the column.
                            let (ground_y, top) = if !editor.lowers_streets() {
                                (ground_y, top)
                            } else {
                                let y = ground_y + shift;
                                (y, editor.get_block_absolute(x, y, z))
                            };

                            // The kerb: half a block of darker stone along the street, dropped at
                            // crossings and driveways; measured ground keeps its own surface.
                            if street_here
                                && !near_sunk_street(editor, x, z)
                                && survey_ground.is_none()
                                && snow == terrain_surface::Snow::None
                                && top.is_some_and(|b| SIDEWALK_PAVING.contains(&b))
                                && kerb_slab(editor, x, ground_y, z)
                                && !editor.near_crossing(x, z)
                            {
                                editor.set_block_if_absent_absolute(
                                    ANDESITE_SLAB,
                                    x,
                                    ground_y + 1,
                                    z,
                                );
                            }

                            // Snow layers, also over any surface a mapped feature set before
                            // full cover could. Skip water (placed block or ESA-classified,
                            // e.g. a steep lake edge where rock sits at ground_y). On natural
                            // ground they rise with the unrounded terrain, while mapped
                            // surfaces only get a dusting.
                            // A curb stair or a ramp's half slab holds no snow layer in the game.
                            if snow != terrain_surface::Snow::None
                                && piste.is_none()
                                && !surface_is_water
                                && !blend_is_water
                                && !top.is_some_and(|b| {
                                    matches!(
                                        b,
                                        STONE_STAIRS | POLISHED_DEEPSLATE_SLAB | STONE_BLOCK_SLAB
                                    )
                                })
                            {
                                let eighths =
                                    if top == Some(surface_block) || top == Some(PACKED_ICE) {
                                        let rise = terrain_enabled.then(|| {
                                            ground.level_exact(coord) - f64::from(ground_y) + 0.5
                                        });
                                        terrain_surface::snow_eighths(snow, rise)
                                    } else {
                                        1
                                    };
                                terrain_surface::place_snow(editor, x, ground_y, z, top, eighths);
                            }

                            // Top of the fill below the surface: right under the ground, or
                            // under the bed the water lies on.
                            let fill_top = if !surface_is_water {
                                ground_y - 1
                            } else {
                                // Under OSM water: find bottom of water column and
                                // lay a bed there.
                                let mut water_bottom = ground_y;
                                while water_bottom - 1 > min_y()
                                    && editor.check_for_block_absolute(
                                        x,
                                        water_bottom - 1,
                                        z,
                                        Some(&[WATER]),
                                        None,
                                    )
                                {
                                    water_bottom -= 1;
                                }
                                let floor_y = water_bottom - 1;
                                // Carved water already has its bed.
                                if floor_y > min_y() && !editor.block_exists_absolute(x, floor_y, z)
                                {
                                    let (bed, under) =
                                        crate::water_depth::shallow_bed(editor, x, z);
                                    editor.set_block_absolute(bed, x, floor_y, z, None, None);
                                    if floor_y - 1 > min_y() {
                                        editor.set_block_if_absent_absolute(
                                            under,
                                            x,
                                            floor_y - 1,
                                            z,
                                        );
                                    }
                                }
                                floor_y - 2
                            };
                            // Fill deep enough to seal any visible gap on cliff faces, down to
                            // the lowest neighbour, so no void is ever visible: under a stream
                            // going over the edge as well as beside it.
                            let depth = chunk_ground_cache
                                .as_ref()
                                .map_or(2, |cache| cache.seal_depth(editor, x, z, ground_y));
                            let y_min = (ground_y - depth).max(min_y() + 1);
                            if y_min <= fill_top {
                                // Where grading cuts through soil, face just the
                                // exposed fill. Leave turf, markings and existing
                                // structures at their original levels.
                                if depth >= 3
                                    && under_block == DIRT
                                    && planetary_body.is_none()
                                    && !building_footprints.contains(x, z)
                                    && !bridge_surface.contains(x, z)
                                    && !tunnel_footprint.contains(x, z)
                                    && shift == 0
                                {
                                    if let Some(low) = road_face(editor, x, ground_y, z, top) {
                                        let masonry = if rock == terrain_surface::Rock::Red {
                                            rock.base()
                                        } else {
                                            STONE_BRICKS
                                        };
                                        editor.fill_column_absolute(
                                            masonry,
                                            x,
                                            z,
                                            (low + 1).max(y_min),
                                            fill_top,
                                            true,
                                        );
                                    }
                                }
                                // Rock faces show their bedding down the whole step.
                                // Off Earth the column stays plain stone.
                                if slope > 4
                                    && under_block == rock.base()
                                    && planetary_body.is_none()
                                {
                                    terrain_surface::fill_strata(
                                        editor,
                                        x,
                                        z,
                                        y_min,
                                        fill_top,
                                        slope > 6,
                                        rock,
                                    );
                                } else {
                                    editor.fill_column_absolute(
                                        under_block,
                                        x,
                                        z,
                                        y_min,
                                        fill_top,
                                        true,
                                    );
                                }
                            }
                            did_underfill = true;

                            // Place vegetation from ESA land cover classification
                            // Only if nothing was already placed above ground by OSM processing
                            // and the ground block is a natural surface (not a road, building slab, etc.)
                            // A road or pitch owns its column whatever block it ended up
                            // with, and surface=dirt or surface=grass make the block check
                            // below say "natural" on both.
                            let sealed = editor.surface_is_sealed(x, z);
                            // Podzol and moss come from the boreal and tundra palettes.
                            let ground_is_natural = !sealed
                                && editor.check_for_block_absolute(
                                    x,
                                    ground_y,
                                    z,
                                    Some(&[
                                        GRASS_BLOCK,
                                        COARSE_DIRT,
                                        DIRT,
                                        MUD,
                                        FARMLAND,
                                        PODZOL,
                                        MOSS_BLOCK,
                                    ]),
                                    None,
                                );
                            // Trees can also grow through stone surfaces (urban tree cover)
                            // A laid garden holds trees whatever ground its climate gives it.
                            let ground_allows_trees = ground_is_natural
                                || (garden_laid && !sealed)
                                || (!sealed
                                    && editor.check_for_block_absolute(
                                        x,
                                        ground_y,
                                        z,
                                        Some(&[
                                            SMOOTH_STONE,
                                            STONE_BRICKS,
                                            CRACKED_STONE_BRICKS,
                                            ANDESITE,
                                            LIGHT_GRAY_CONCRETE_POWDER,
                                        ]),
                                        None,
                                    ));
                            // Where the canopy map reaches, it decides which columns get
                            // trees on any class, and land cover keeps the surface and the
                            // undergrowth. Its roll uses its own hash, so turning the option
                            // off leaves every other draw untouched.
                            let (canopy_covered, canopy_tree) = if has_canopy && has_land_cover {
                                canopy_verdict(
                                    ground,
                                    x,
                                    z,
                                    xzbbox.min_x(),
                                    xzbbox.min_z(),
                                    tree_spacing,
                                    tree_pack.as_deref(),
                                    args.scale,
                                )
                            } else {
                                (false, false)
                            };
                            // Measured hedges, bushes, beds and fences, before the trees.
                            // A mapped hedge, fence or wall next to the column is the
                            // same one, already drawn.
                            if let Some(cell) = survey_owned {
                                let linear = matches!(
                                    cell.kind,
                                    crate::survey::Kind::Hedge | crate::survey::Kind::Fence
                                );
                                let mapped_beside = linear
                                    && (-1..=1).any(|dx| {
                                        (-1..=1).any(|dz| editor.is_barrier(x + dx, z + dz))
                                    });
                                if !mapped_beside {
                                    crate::survey::place::place_objects(
                                        editor, cell, x, ground_y, z,
                                    );
                                }
                            }
                            // Over measured ground a canopy tree grows only where the
                            // laser saw one, never on a lawn or a terrace it saw bare.
                            let survey_allows_tree = survey_owned.is_none_or(|c| {
                                c.kind == crate::survey::Kind::Tree
                                    || (-1..=1).any(|dx| {
                                        (-1..=1).any(|dz| {
                                            ground
                                                .survey_cell(XZPoint::new(
                                                    coord.x + dx,
                                                    coord.z + dz,
                                                ))
                                                .is_some_and(|n| {
                                                    n.kind == crate::survey::Kind::Tree
                                                })
                                        })
                                    })
                            });
                            // Placed before the vegetation pass, whose own guard then sees
                            // the trunk and leaves the column alone.
                            if canopy_tree
                                && survey_allows_tree
                                && slope <= 4
                                && ground_allows_trees
                                && !tunnel_footprint.contains(x, z)
                                && !editor.block_exists_absolute(x, ground_y + 1, z)
                                && !editor.under_mapped_crown(x, z)
                            {
                                // A street tree stands in a pit of soil, not on the paving; the
                                // paving comes back if no tree takes the pit.
                                let paved = editor
                                    .get_block_absolute(x, ground_y, z)
                                    .filter(|b| SIDEWALK_PAVING.contains(b));
                                if paved.is_some() {
                                    editor.set_block_absolute(
                                        COARSE_DIRT,
                                        x,
                                        ground_y,
                                        z,
                                        Some(SIDEWALK_PAVING),
                                        None,
                                    );
                                }
                                // A raised or lowered sidewalk moved its column off the ground level.
                                tree::Tree::create_from_canopy(
                                    editor,
                                    (x, 1 + shift, z),
                                    Some(building_footprints),
                                    Some(bridge_surface),
                                );
                                if let Some(b) = paved {
                                    if !editor.block_exists_absolute(x, ground_y + 1, z) {
                                        editor.set_block_absolute(
                                            b,
                                            x,
                                            ground_y,
                                            z,
                                            Some(&[COARSE_DIRT]),
                                            None,
                                        );
                                    }
                                }
                            }
                            if survey_owned.is_some_and(|c| c.kind == crate::survey::Kind::Lawn)
                                && ground_is_natural
                                && !editor.block_exists_absolute(x, ground_y + 1, z)
                                && crate::survey::place::lawn_tuft(x, z)
                            {
                                // A mown lawn: a tuft here and there, flowers from the decoration pass.
                                editor.set_block_absolute(GRASS, x, ground_y + 1, z, None, None);
                            } else if has_land_cover
                                && survey_owned.is_none()
                                && !sealed
                                && !editor.block_exists_absolute(x, ground_y + 1, z)
                            {
                                let cover = ground.cover_class(coord);
                                let mut rng = crate::deterministic_rng::coord_rng(x, z, 0);
                                // Worn coarse-dirt ground carries half the grass of a lawn.
                                let worn = editor.check_for_block_absolute(
                                    x,
                                    ground_y,
                                    z,
                                    Some(&[COARSE_DIRT]),
                                    None,
                                );
                                // A mown lawn keeps a short sward: no tall grass, no wild bushes.
                                let mown = editor.is_lawn(x, z);
                                let sward = climate_sward(climate)
                                    * if worn { 0.5 } else { 1.0 }
                                    * if mown { MOWN_SWARD } else { 1.0 };
                                // Litter carries ferns alone; the sward under a crown thins out.
                                let litter = floored
                                    && editor.check_for_block_absolute(
                                        x,
                                        ground_y,
                                        z,
                                        Some(FOREST_LITTER),
                                        None,
                                    );
                                let floor_mean = match (floored, litter) {
                                    (_, true) => 0.08,
                                    (true, false) => 0.15,
                                    (false, _) => 0.4,
                                };
                                let forest_fern = |x: i32, z: i32| {
                                    litter
                                        || (land_cover::coord_hash(x ^ 0xFE, z ^ 0x4E) % 100) as f64
                                            / 100.0
                                            < forest_fern_share
                                };

                                match cover {
                                    land_cover::LC_TREE_COVER
                                        if slope <= 4
                                            && ground_allows_trees
                                            && !tunnel_footprint.contains(x, z) =>
                                    {
                                        // Micro trees cover ~5 blocks instead of ~80, so the
                                        // normal rate would read as bare ground from altitude.
                                        let tree_rate = if args.scale
                                            < crate::element_processing::tree::MICRO_TREE_MAX_SCALE
                                        {
                                            4
                                        } else {
                                            30
                                        };
                                        let choice = rng.random_range(0..tree_rate);
                                        if choice == 0
                                            && !canopy_covered
                                            && !editor.under_mapped_crown(x, z)
                                        {
                                            tree::Tree::create(
                                                editor,
                                                (x, 1 + shift, z),
                                                Some(building_footprints),
                                                Some(bridge_surface),
                                            );
                                        } else if ground_is_natural
                                            && undergrowth_roll(
                                                x,
                                                z,
                                                floor_mean * sward,
                                                SALT_FOREST_FLOOR,
                                            )
                                        {
                                            // Undergrowth only on natural surfaces. Flowers
                                            // come in patches from the decoration pass.
                                            let fern = forest_fern(x, z);
                                            editor.set_block_absolute(
                                                if fern { FERN } else { GRASS },
                                                x,
                                                ground_y + 1,
                                                z,
                                                None,
                                                None,
                                            );
                                        }
                                    }
                                    // Meadow and scrub under a measured crown are forest floor.
                                    land_cover::LC_GRASSLAND | land_cover::LC_SHRUBLAND
                                        if floored && ground_is_natural =>
                                    {
                                        // Scrub keeps its wild bushes under the crowns.
                                        if cover == land_cover::LC_SHRUBLAND
                                            && rng.random_range(0..100) < 2
                                        {
                                            crate::element_processing::bush::place_bush(
                                                editor,
                                                x,
                                                z,
                                                crate::element_processing::bush::BushKind::Wild,
                                            );
                                        } else if undergrowth_roll(
                                            x,
                                            z,
                                            floor_mean * sward,
                                            SALT_FOREST_FLOOR,
                                        ) {
                                            editor.set_block_absolute(
                                                if forest_fern(x, z) { FERN } else { GRASS },
                                                x,
                                                ground_y + 1,
                                                z,
                                                None,
                                                None,
                                            );
                                        }
                                    }
                                    // A garden: a lawn with the odd tuft, flower and shrub.
                                    land_cover::LC_BUILT_UP
                                        if garden_laid && ground_is_natural && !mown =>
                                    {
                                        let roll = rng.random_range(0..1000);
                                        if roll < 8 {
                                            crate::ground_decoration::place_scattered_flower(
                                                editor,
                                                x,
                                                z,
                                                crate::ground_decoration::FlowerSetting::Garden,
                                            );
                                        } else if roll < 12 {
                                            crate::element_processing::bush::place_bush(
                                                editor,
                                                x,
                                                z,
                                                crate::element_processing::bush::BushKind::Garden,
                                            );
                                        } else if undergrowth_roll(
                                            x,
                                            z,
                                            0.06 * sward,
                                            SALT_GARDEN_SWARD,
                                        ) {
                                            editor.set_block_absolute(
                                                GRASS,
                                                x,
                                                ground_y + 1,
                                                z,
                                                None,
                                                None,
                                            );
                                        }
                                    }
                                    land_cover::LC_SHRUBLAND if ground_is_natural => {
                                        let choice = rng.random_range(0..100);
                                        if choice < 2 && !mown {
                                            crate::element_processing::bush::place_bush(
                                                editor,
                                                x,
                                                z,
                                                crate::element_processing::bush::BushKind::Wild,
                                            );
                                        } else if undergrowth_roll(
                                            x,
                                            z,
                                            0.28 * sward,
                                            SALT_SHRUB_FLOOR,
                                        ) {
                                            editor.set_block_absolute(
                                                GRASS,
                                                x,
                                                ground_y + 1,
                                                z,
                                                None,
                                                None,
                                            );
                                        }
                                    }
                                    // Short grass on grassland (~55%), thick in some
                                    // stretches and thin in others, with tall grass
                                    // gathered in its own stands.
                                    land_cover::LC_GRASSLAND
                                        if ground_is_natural
                                            && undergrowth_roll(x, z, 0.55 * sward, SALT_SWARD) =>
                                    {
                                        let stand = patch_noise(x, z, 9, SALT_TALL_SWARD) > 0.8;
                                        let tall_share = match (mown, stand) {
                                            (true, _) => 0,
                                            (false, true) => 35,
                                            (false, false) => 4,
                                        };
                                        if rng.random_range(0..100) < tall_share {
                                            editor.set_block_absolute(
                                                TALL_GRASS_BOTTOM,
                                                x,
                                                ground_y + 1,
                                                z,
                                                None,
                                                None,
                                            );
                                            editor.set_block_absolute(
                                                TALL_GRASS_TOP,
                                                x,
                                                ground_y + 2,
                                                z,
                                                None,
                                                None,
                                            );
                                        } else {
                                            editor.set_block_absolute(
                                                GRASS,
                                                x,
                                                ground_y + 1,
                                                z,
                                                None,
                                                None,
                                            );
                                        }
                                    }
                                    land_cover::LC_CROPLAND if cropland.is_some() => {
                                        if let Some((plot, top)) = cropland_plot {
                                            if let Some(cover) = plot.cover(top, x, z) {
                                                place_cover(editor, cover, x, ground_y, z);
                                            }
                                        }
                                    }
                                    land_cover::LC_CROPLAND
                                        if editor.check_for_block_absolute(
                                            x,
                                            ground_y,
                                            z,
                                            Some(&[FARMLAND]),
                                            None,
                                        ) =>
                                    {
                                        if rng.random_range(0..76) == 0 {
                                            if rng.random_range(1..=10) <= 4 {
                                                editor.set_block_absolute(
                                                    HAY_BALE,
                                                    x,
                                                    ground_y + 1,
                                                    z,
                                                    None,
                                                    None,
                                                );
                                            }
                                        } else {
                                            let crop =
                                                [WHEAT, CARROTS, POTATOES][rng.random_range(0..3)];
                                            editor.set_block_absolute(
                                                crop,
                                                x,
                                                ground_y + 1,
                                                z,
                                                None,
                                                None,
                                            );
                                        }
                                    }
                                    land_cover::LC_WETLAND | land_cover::LC_MANGROVES
                                        if ground_is_natural =>
                                    {
                                        let choice = rng.random_range(0..100);
                                        // Standing water in pools rather than single-block
                                        // holes, and only where it cannot run off downhill.
                                        if patch_noise(x, z, 5, SALT_WETLAND_POOLS) < 0.28
                                            && editor.water_source_is_enclosed(x, z)
                                        {
                                            editor.set_block_absolute(
                                                WATER,
                                                x,
                                                ground_y,
                                                z,
                                                Some(&[MUD, GRASS_BLOCK, MOSS_BLOCK, PODZOL]),
                                                None,
                                            );
                                        } else if choice < 50 {
                                            editor.set_block_absolute(
                                                GRASS,
                                                x,
                                                ground_y + 1,
                                                z,
                                                None,
                                                None,
                                            );
                                        } else if choice < 64 {
                                            editor.set_block_absolute(
                                                TALL_GRASS_BOTTOM,
                                                x,
                                                ground_y + 1,
                                                z,
                                                None,
                                                None,
                                            );
                                            editor.set_block_absolute(
                                                TALL_GRASS_TOP,
                                                x,
                                                ground_y + 2,
                                                z,
                                                None,
                                                None,
                                            );
                                        }
                                    }
                                    land_cover::LC_BARE if ground_is_natural => {
                                        // Coarse-dirt patches (from the bare-terrain soil
                                        // blobs above) get a light scatter of weeds: a bit
                                        // of grass with rare fallen-leaf clumps and dead
                                        // bushes. Kept sparse on purpose so the terrain
                                        // still reads as bare/arid rather than shrubland.
                                        // Other bare surfaces (stone/gravel scree) keep
                                        // only the original occasional dead bush.
                                        let on_coarse_dirt = editor.check_for_block_absolute(
                                            x,
                                            ground_y,
                                            z,
                                            Some(&[COARSE_DIRT]),
                                            None,
                                        );
                                        if on_coarse_dirt {
                                            match rng.random_range(0..100) {
                                                0..=5 => editor.set_block_absolute(
                                                    GRASS,
                                                    x,
                                                    ground_y + 1,
                                                    z,
                                                    None,
                                                    None,
                                                ),
                                                6..=8 => crate::element_processing::bush::place_bush(
                                                    editor,
                                                    x,
                                                    z,
                                                    crate::element_processing::bush::BushKind::Low,
                                                ),
                                                9 => editor.set_block_absolute(
                                                    DEAD_BUSH,
                                                    x,
                                                    ground_y + 1,
                                                    z,
                                                    None,
                                                    None,
                                                ),
                                                _ => {}
                                            }
                                        } else if rng.random_range(0..100) == 0 {
                                            editor.set_block_absolute(
                                                DEAD_BUSH,
                                                x,
                                                ground_y + 1,
                                                z,
                                                None,
                                                None,
                                            );
                                        }
                                    }
                                    _ => {}
                                }
                            }
                        } // end else (non-water)
                    }

                    // Depth fill: ensure ALL columns have under-blocks deep enough
                    // to seal cliff faces. This runs unconditionally (even for columns
                    // skipped above because OSM already placed a surface block) so that
                    // quarries, landuse areas, and other OSM elements on slopes don't
                    // leave visible gaps. Uses set_block_if_absent so it won't overwrite
                    // material-specific under-blocks already placed above.
                    if let Some(ref cache) = chunk_ground_cache {
                        if !did_underfill {
                            let depth = cache.seal_depth(editor, x, z, ground_y);
                            // Water has its bed already, and only needs what lies below that.
                            if depth > 2
                                || !editor.check_for_block_absolute(
                                    x,
                                    ground_y,
                                    z,
                                    Some(&[WATER]),
                                    None,
                                )
                            {
                                let y_max = ground_y - 1;
                                let y_min = (ground_y - depth).max(min_y() + 1);
                                if y_min <= y_max {
                                    editor.fill_column_absolute(STONE, x, z, y_min, y_max, true);
                                }
                            }
                        }
                    }

                    // Post-processing: remove stray vegetation from road and water surfaces.
                    // Despite guards in natural/landuse processing, overlapping elements
                    // with the same priority can still place vegetation on roads depending
                    // on sort order, and an area that floods its ground later (a wetland
                    // puddle, a shoal) leaves another area's plants floating on the water.
                    // A plant with a trunk or branch right above it reads as having
                    // taken the wood's place, so it goes too. This cleanup pass
                    // catches any remaining cases.
                    let stray_surface = editor.check_for_block_absolute(
                        x,
                        ground_y,
                        z,
                        Some(&[
                            BLACK_CONCRETE,
                            GRAY_CONCRETE_POWDER,
                            CYAN_TERRACOTTA,
                            GRAY_CONCRETE,
                            LIGHT_GRAY_CONCRETE,
                            WHITE_CONCRETE,
                            YELLOW_CONCRETE,
                            DIRT_PATH,
                            POLISHED_ANDESITE,
                            SMOOTH_STONE,
                            WATER,
                        ]),
                        None,
                    );
                    let stray_surface = stray_surface
                        || editor.surface_is_sealed(x, z)
                            && editor.check_for_block_absolute(
                                x,
                                ground_y,
                                z,
                                Some(ROCKY_PAVING),
                                None,
                            );
                    // Mow only grass and ferns on circuit verges. Doing it here keeps the
                    // random draws for the rest of the meadow unchanged. A mapped hedge
                    // or tree keeps its leaves.
                    if !editor.is_hedge(x, z)
                        && editor.check_for_block_absolute(
                            x,
                            ground_y + 1,
                            z,
                            Some(LOOSE_PLANTS),
                            None,
                        )
                        && (stray_surface
                            || editor.in_raceway_runoff(x, z)
                                && editor.check_for_block_absolute(
                                    x,
                                    ground_y + 1,
                                    z,
                                    Some(&[GRASS, TALL_GRASS_BOTTOM, FERN, LARGE_FERN_LOWER]),
                                    None,
                                )
                            || editor.check_for_block_absolute(
                                x,
                                ground_y + 2,
                                z,
                                Some(WOOD),
                                None,
                            ))
                    {
                        editor.set_block_absolute(
                            AIR,
                            x,
                            ground_y + 1,
                            z,
                            Some(LOOSE_PLANTS),
                            None,
                        );
                        // Also clear the top of a two-block plant, or a stack of cane.
                        for y in ground_y + 2..=ground_y + 3 {
                            if !editor.check_for_block_absolute(
                                x,
                                y,
                                z,
                                Some(STACKED_PLANT_PARTS),
                                None,
                            ) {
                                break;
                            }
                            editor.set_block_absolute(
                                AIR,
                                x,
                                y,
                                z,
                                Some(STACKED_PLANT_PARTS),
                                None,
                            );
                        }
                    }

                    // A river or bowl bed next door digs below this column's crust.
                    if !args.fillground {
                        if let Some(lowest) = editor.lowest_water_beside(x, z) {
                            editor.fill_column_absolute(STONE, x, z, lowest, ground_y - 1, true);
                        }
                    }

                    // Fill underground; column_fill_y_min skips already-Uniform sections.
                    if args.fillground {
                        editor.fill_column_absolute(
                            STONE,
                            x,
                            z,
                            column_fill_y_min,
                            ground_y - 3,
                            true, // skip_existing: don't overwrite blocks placed by element processing
                        );
                    }
                    bedrock[(z & 15) as usize] |= 1 << (x & 15);

                    water_memo.forget(x, z);
                    block_counter += 1;
                    #[allow(clippy::manual_is_multiple_of)]
                    if block_counter % batch_size == 0 {
                        ground_pb.inc(batch_size);
                    }

                    if show_progress {
                        gui_progress_grnd += progress_increment_grnd;
                        if (gui_progress_grnd - last_emitted_progress).abs() > 0.25 {
                            emit_gui_progress_update(gui_progress_grnd, "");
                            last_emitted_progress = gui_progress_grnd;
                        }
                    }
                }
            }
            // Bedrock is a flat plane at the terrain floor, as in vanilla.
            editor.set_chunk_layer_absolute(BEDROCK, chunk_x, chunk_z, terrain_floor_y(), &bedrock);
        }

        // Regions stay in memory and are saved in parallel by save_java()
        // at the end of generation for maximum throughput.
    }

    // Plant patches need every column of the region finished first, and grow
    // around any rocks and bushes scattered there.
    crate::ground_scatter::scatter_region(
        editor, ground, args, xzbbox, iter_min_x, iter_max_x, iter_min_z, iter_max_z,
    );
    crate::ground_decoration::decorate_region(
        editor, ground, args, xzbbox, iter_min_x, iter_max_x, iter_min_z, iter_max_z,
    );

    ground_pb.inc(block_counter % batch_size);
    ground_pb.finish();
}

/// How far a garden looks around it, in blocks at the run's scale.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct GardenReach {
    /// Coarse cells to the nearest low dwelling, or tall building: about 12 m, at most 7
    /// cells. A piece of a One World builds 32 blocks past its seam, and `seam_window`
    /// keeps the search inside that, which this one reach is bound by.
    cells: i32,
    /// Blocks of paving kept beside streets and car parks: about 3 m.
    street: i32,
    /// Blocks of paving kept beside footways, paths, driveways and other mapped paving:
    /// about 1 m, none on a small map.
    path: i32,
    /// Blocks from a wall a patio takes: about 1 m.
    wall: i32,
}

impl GardenReach {
    fn at(scale: f64) -> Self {
        let blocks = |m: f64| (m * scale).round() as i32;
        let cell = f64::from(crate::floodfill_cache::CoarseMask::CELL);
        Self {
            cells: ((12.0 * scale / cell).ceil() as i32).clamp(1, 7),
            street: blocks(3.0).max(1),
            path: blocks(1.0).max(0),
            wall: blocks(1.0).max(1),
        }
    }
}

/// The world-grid cells a garden in coarse cell `c` looks through for dwellings and
/// tall buildings along one axis, at most `reach` either way. A piece of a One World
/// builds `PIECE_HALO_BLOCKS` past each seam, which lie on region edges, and decides the
/// gardens there too, since trees rooted in them reach across. So within that halo of a
/// region edge the window reaches no further from the edge than the halo does: both
/// pieces then hold every mark it covers and agree.
fn seam_window(c: i32, reach: i32) -> (i32, i32) {
    const REGION: i32 = 512 / crate::floodfill_cache::CoarseMask::CELL;
    const HALO: i32 =
        crate::one_world::PIECE_HALO_BLOCKS / crate::floodfill_cache::CoarseMask::CELL;
    let into = c.rem_euclid(REGION);
    let before_next = REGION - 1 - into;
    let mut window = (c - reach, c + reach);
    if into < HALO {
        window.1 = window.1.min(c + HALO - 1 - into);
    }
    if before_next < HALO {
        window.0 = window.0.max(c - (HALO - 1 - before_next));
    }
    window
}

/// Running sums of a square grid of `side`, for counting set cells in any rectangle.
struct GridSums {
    side: usize,
    sums: Vec<u32>,
}

impl GridSums {
    fn new(side: usize, set: impl Fn(usize, usize) -> bool) -> Self {
        let w = side + 1;
        let mut sums = vec![0u32; w * w];
        for z in 0..side {
            for x in 0..side {
                sums[(z + 1) * w + x + 1] =
                    u32::from(set(x, z)) + sums[z * w + x + 1] + sums[(z + 1) * w + x]
                        - sums[z * w + x];
            }
        }
        Self { side, sums }
    }

    /// The grid of `side` from (`x0`, `z0`) up as `mask` marks it, read a row at a time;
    /// nothing is marked without a mask.
    fn of_mask(
        side: usize,
        x0: i32,
        z0: i32,
        mask: Option<&crate::floodfill_cache::CoordinateBitmap>,
    ) -> Self {
        let words = side.div_ceil(32);
        let mut rows = vec![0u32; side * words];
        if let Some(mask) = mask {
            for (dz, row) in rows.chunks_mut(words).enumerate() {
                for (k, word) in row.iter_mut().enumerate() {
                    let n = (side - 32 * k).min(32) as u32;
                    *word = mask.row_bits(x0 + 32 * k as i32, z0 + dz as i32, n);
                }
            }
        }
        Self::new(side, |x, z| (rows[z * words + x / 32] >> (x % 32)) & 1 != 0)
    }

    /// Whether any cell of the inclusive square of `r` around (x, z) is set.
    fn any_around(&self, x: usize, z: usize, r: usize) -> bool {
        let w = self.side + 1;
        let (x0, z0, x1, z1) = (x - r, z - r, x + r + 1, z + r + 1);
        self.sums[z1 * w + x1] + self.sums[z0 * w + x0]
            > self.sums[z0 * w + x1] + self.sums[z1 * w + x0]
    }
}

/// A chunk's garden columns, if any: near a low dwelling, off paving, footprints and city blocks.
fn garden_columns(
    editor: &WorldEditor,
    footprints: &BuildingFootprintBitmap,
    reach: GardenReach,
    chunk_x: i32,
    chunk_z: i32,
) -> Option<Box<[bool; 256]>> {
    use crate::floodfill_cache::CoarseMask;
    use crate::world_editor::GroundMark;
    let dwellings = editor.ground_marks(GroundMark::Dwelling)?;
    let tall = editor.ground_marks(GroundMark::Tall);
    let houses = editor.ground_marks(GroundMark::House);
    let land = editor.garden_land();
    let margin = reach.street.max(reach.path).max(reach.wall);
    let side = (16 + 2 * margin) as usize;
    let (x0, z0) = (chunk_x << 4, chunk_z << 4);
    // The chunk's 4 x 4 cells near a low dwelling and off tall buildings and paved grounds,
    // found before the masks round the chunk are read: most chunks have none.
    let open: Vec<(i32, i32)> = (0..16)
        .step_by(4)
        .flat_map(|cz| (0..16).step_by(4).map(move |cx| (cx, cz)))
        .filter(|&(cx, cz)| {
            let (x, z) = (x0 + cx, z0 + cz);
            let wx = seam_window(CoarseMask::cell_index(x), reach.cells);
            let wz = seam_window(CoarseMask::cell_index(z), reach.cells);
            // School and hospital grounds stay paved but round a house mapped there.
            dwellings.any_in(wx, wz)
                && !tall.is_some_and(|m| m.any_in(wx, wz))
                && !(land.is_some_and(|l| l.grounds.contains(x, z))
                    && !houses.is_some_and(|m| m.any_in(wx, wz)))
        })
        .collect();
    if open.is_empty() {
        return None;
    }
    let (gx0, gz0) = (x0 - margin, z0 - margin);
    // Without the shared street mask (a test editor) all paving keeps the street's margin.
    let streets = GridSums::of_mask(
        side,
        gx0,
        gz0,
        land.map_or(editor.sealed_surface(), |land| Some(&land.streets)),
    );
    let sealed = GridSums::of_mask(side, gx0, gz0, editor.sealed_surface());
    let built = GridSums::of_mask(side, gx0, gz0, Some(footprints));
    let mut out = Box::new([false; 256]);
    let mut any = false;
    for (cx, cz) in open {
        for lz in cz..cz + 4 {
            for lx in cx..cx + 4 {
                let (gx, gz) = ((lx + margin) as usize, (lz + margin) as usize);
                if built.any_around(gx, gz, 0) {
                    continue;
                }
                let paved_near = streets.any_around(gx, gz, reach.street as usize)
                    || sealed.any_around(gx, gz, reach.path as usize);
                let patio = built.any_around(gx, gz, reach.wall as usize)
                    && ground_noise(x0 + lx, z0 + lz, 9, SALT_PATIO) < 0.5;
                if !paved_near && !patio {
                    out[(lz * 16 + lx) as usize] = true;
                    any = true;
                }
            }
        }
    }
    any.then_some(out)
}

/// Surface of a garden: the climate's own ground, else a lawn worn bare in patches.
fn garden_surface(x: i32, z: i32, climate: crate::climate::Climate, red: bool) -> (Block, Block) {
    if let Some(p) = climate.surface_palette(land_cover::LC_GRASSLAND, x, z, red) {
        return p;
    }
    if ground_noise(x, z, 6, SALT_GARDEN) < 0.07 {
        (COARSE_DIRT, DIRT)
    } else {
        (GRASS_BLOCK, DIRT)
    }
}

/// What carpets the floor of a temperate forest.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ForestFloor {
    /// Needles: podzol and coarse dirt in patches.
    Conifer,
    /// Leaf litter and moss between the sward.
    Broadleaf,
    /// Dry oak and pine woodland: bare coarse dirt.
    Dry,
}

/// The forest floor of a temperate forest at `point`; None where the climate palettes or the
/// tropics decide the ground.
fn forest_floor_kind(
    ground: &Ground,
    point: XZPoint,
    climate: crate::climate::Climate,
    abs_lat: impl FnOnce() -> f64,
) -> Option<ForestFloor> {
    use crate::climate::Climate;
    if !matches!(climate, Climate::Temperate | Climate::DryContinental) {
        return None;
    }
    use crate::ecoregion::EcoBiome::*;
    match ground.ecoregion(point).map(|e| e.biome) {
        Some(TemperateConifer | Boreal) => Some(ForestFloor::Conifer),
        Some(TemperateBroadleaf | TemperateGrassland | MontaneGrassland) => {
            Some(ForestFloor::Broadleaf)
        }
        Some(Mediterranean) => Some(ForestFloor::Dry),
        Some(_) => None,
        // Temperate also holds the wet tropics, which keep their own ground.
        None => match abs_lat() {
            lat if lat < 23.5 => None,
            lat if lat > 55.0 => Some(ForestFloor::Conifer),
            _ => Some(ForestFloor::Broadleaf),
        },
    }
}

/// Whether a measured crown at `coord` stands among others, not alone on a lawn.
fn in_closed_stand(ground: &Ground, coord: XZPoint) -> bool {
    let crown = |dx: i32, dz: i32| {
        ground
            .canopy_height_m(XZPoint::new(coord.x + dx, coord.z + dz))
            .is_some_and(|h| h >= crate::canopy::CANOPY_MIN_M)
    };
    crown(0, 0)
        && [(6, 0), (-6, 0), (0, 6), (0, -6)]
            .iter()
            .filter(|&&(dx, dz)| crown(dx, dz))
            .count()
            >= 3
}

/// Top block of a mapped wood at `point` (world `x, z`): the forest floor of a temperate
/// forest, except in a clearing the canopy map measured; None keeps the area's grass.
pub(crate) fn mapped_forest_floor(
    ground: &Ground,
    point: XZPoint,
    x: i32,
    z: i32,
    world_lat: f64,
) -> Option<Block> {
    let abs_lat = || ground.local_lat(point).unwrap_or(world_lat).abs();
    let climate = ground.climate_at(point);
    // Boreal land cover gets podzol from its climate palette; a mapped wood there matches it.
    let kind = if matches!(climate, crate::climate::Climate::Boreal) {
        ForestFloor::Conifer
    } else {
        forest_floor_kind(ground, point, climate, abs_lat)?
    };
    if ground
        .canopy_height_m(point)
        .is_some_and(|h| h < crate::canopy::CANOPY_MIN_M)
    {
        return None;
    }
    Some(forest_floor_surface(x, z, kind).0)
}

/// Blocks of a forest floor's litter, which carries ferns rather than grass.
pub(crate) const FOREST_LITTER: &[Block] = &[PODZOL, COARSE_DIRT, MOSS_BLOCK];

/// Surface and under-block of a forest floor column: litter in patches between the sward.
fn forest_floor_surface(x: i32, z: i32, kind: ForestFloor) -> (Block, Block) {
    let n = ground_noise(x, z, 7, SALT_FOREST_LITTER);
    let top = match kind {
        ForestFloor::Conifer if n < 0.30 => PODZOL,
        ForestFloor::Conifer if n < 0.42 => COARSE_DIRT,
        ForestFloor::Broadleaf if n < 0.12 => PODZOL,
        ForestFloor::Broadleaf if n < 0.20 => COARSE_DIRT,
        ForestFloor::Broadleaf if n < 0.25 => MOSS_BLOCK,
        ForestFloor::Dry if n < 0.22 => COARSE_DIRT,
        ForestFloor::Dry if n < 0.28 => PODZOL,
        _ => GRASS_BLOCK,
    };
    (top, DIRT)
}

/// Whether a column carries undergrowth: `mean` of the ground on average, but
/// thick in some stretches and thin in others, as the game's grass patches are.
fn undergrowth_roll(x: i32, z: i32, mean: f64, salt: u32) -> bool {
    let density = (mean * (0.3 + 1.4 * patch_noise(x, z, 11, salt))).min(0.95);
    let roll = land_cover::coord_hash(x ^ salt as i32, z ^ salt.rotate_left(9) as i32) % 1000;
    (roll as f64) < density * 1000.0
}

/// Smooth scalar noise in `[0, 1]` at approximately `scale`-block resolution.
///
/// Used for organic surface-material patches (coarse-dirt vs rock, etc.).
/// Works by sampling the deterministic coord_hash at the four corners of
/// a `scale × scale` lattice cell containing `(x, z)`, then bilinearly
/// interpolating with a cubic Hermite smoothstep so the boundaries between
/// high- and low-noise regions curve rather than snap along axis-aligned
/// lattice edges. Compared to `coord_hash(x / scale, z / scale)` (which
/// produces the rectangular patches seen in the first iteration of the
/// patch code) the output has organic blob-shaped contours.
///
/// Cost: 4 hash calls + a few f64 ops per block — still well under 100 ns,
/// negligible over the whole ground pass.
pub(crate) fn value_noise_01(x: i32, z: i32, scale: i32) -> f64 {
    let s = scale.max(1);
    // Integer lattice cell containing (x, z). div_euclid gives floor
    // division for negative coordinates too, so patches tile uniformly
    // across the origin.
    let x0 = x.div_euclid(s) * s;
    let z0 = z.div_euclid(s) * s;
    let x1 = x0 + s;
    let z1 = z0 + s;
    // Fractional position inside the cell.
    let tx = (x - x0) as f64 / s as f64;
    let tz = (z - z0) as f64 / s as f64;
    // Cubic Hermite smoothstep: derivative = 0 at both ends, so neighbouring
    // cells join smoothly instead of with a visible slope change.
    let fx = tx * tx * (3.0 - 2.0 * tx);
    let fz = tz * tz * (3.0 - 2.0 * tz);
    let sample = |x: i32, z: i32| (land_cover::coord_hash(x, z) % 1000) as f64 / 1000.0;
    let v00 = sample(x0, z0);
    let v10 = sample(x1, z0);
    let v01 = sample(x0, z1);
    let v11 = sample(x1, z1);
    let a = v00 * (1.0 - fx) + v10 * fx;
    let b = v01 * (1.0 - fx) + v11 * fx;
    a * (1.0 - fz) + b * fz
}

/// `value_noise_01` on its own lattice, so layers with different salts are
/// independent instead of shifted copies of one field. The lattice is turned
/// about 27 degrees to the block grid, so patches don't come out boxy and
/// lined up with the axes.
pub(crate) fn value_noise_salted(x: i32, z: i32, scale: i32, salt: u32) -> f64 {
    salted_noise_with(x, z, scale, salt, land_cover::coord_hash)
}

/// `value_noise_salted` that `--seed` leaves alone, for geography such as climate borders.
pub(crate) fn geo_noise_salted(x: i32, z: i32, scale: i32, salt: u32) -> f64 {
    salted_noise_with(x, z, scale, salt, land_cover::geo_coord_hash)
}

#[inline(always)]
fn salted_noise_with(x: i32, z: i32, scale: i32, salt: u32, hash: impl Fn(i32, i32) -> u64) -> f64 {
    const COS: f64 = 0.891_006_524_188_368;
    const SIN: f64 = 0.453_990_499_739_547;
    let s = f64::from(scale.max(1));
    let (fx, fz) = (f64::from(x), f64::from(z));
    let u = (fx * COS - fz * SIN) / s;
    let v = (fx * SIN + fz * COS) / s;
    let (u0, v0) = (u.floor(), v.floor());
    let (tu, tv) = (u - u0, v - v0);
    let su = tu * tu * (3.0 - 2.0 * tu);
    let sv = tv * tv * (3.0 - 2.0 * tv);
    let (cu, cv) = (u0 as i32, v0 as i32);
    let salt_x = salt as i32;
    let salt_z = salt.rotate_left(16) as i32;
    let sample = |cx: i32, cz: i32| (hash(cx ^ salt_x, cz ^ salt_z) % 1000) as f64 / 1000.0;
    let a = sample(cu, cv) * (1.0 - su) + sample(cu + 1, cv) * su;
    let b = sample(cu, cv + 1) * (1.0 - su) + sample(cu + 1, cv + 1) * su;
    a * (1.0 - sv) + b * sv
}

/// Paving that is rock or masonry elsewhere, so only the road mask tells it is a street's.
const ROCKY_PAVING: &[Block] = &[
    COBBLESTONE,
    COBBLED_DEEPSLATE,
    STONE_BRICKS,
    ANDESITE,
    LIGHT_GRAY_CONCRETE_POWDER,
];

/// Surfaces that stay on ground so steep that rock takes the place of the rest.
const KEPT_ON_STEEP: &[Block] = &[
    WATER,
    BEDROCK,
    GRAY_CONCRETE_POWDER,
    CYAN_TERRACOTTA,
    GRAY_CONCRETE,
    LIGHT_GRAY_CONCRETE,
    WHITE_CONCRETE,
    YELLOW_CONCRETE,
    DIRT_PATH,
    // A footway's or cycle path's asphalt, and the
    // paving of a sidewalk or paved path.
    POLISHED_ANDESITE,
    SMOOTH_STONE,
    STONE_BRICKS,
    BRICK,
    OAK_PLANKS,
    BLACK_CONCRETE,
    swimming_pools::COPING,
    swimming_pools::LINING,
];

/// The low edge of a short vertical cut beside an asphalt lane, or
/// of the fill carrying it over a slope. A natural ledge, a step along
/// the carriageway and the gap under a bridge are not retaining walls.
fn road_face(editor: &WorldEditor, x: i32, y: i32, z: i32, top: Option<Block>) -> Option<i32> {
    let road = match top? {
        b if ROAD_TOPS.contains(&b) => true,
        GRASS_BLOCK | PODZOL | COARSE_DIRT | DIRT | MOSS_BLOCK => false,
        _ => return None,
    };
    if editor.on_carriageway(x, z) != road {
        return None;
    }
    SIDES
        .iter()
        .filter_map(|&((dx, dz), _)| {
            let (a, b) = (x + dx, z + dz);
            if road == editor.on_carriageway(a, b) || !editor.in_bounds(a, b) {
                return None;
            }
            let low = editor.get_ground_level(a, b);
            if !(2..=6).contains(&(y - low)) {
                return None;
            }
            if road {
                if editor.is_mapped_water(a, b)
                    || editor.check_for_block_absolute(a, low, b, Some(&[WATER]), None)
                {
                    return None;
                }
            } else if !editor.was_road_top(a, low, b)
                && !editor.check_for_block_absolute(a, low, b, Some(ROAD_TOPS), None)
            {
                return None;
            }
            // Look one step along the bank, allowing a diagonal. A single
            // exposed cell between two gentle steps keeps its soil. Check
            // heights and lane masks, independent of which verge filled first.
            let continues = [-1, 1].into_iter().any(|side| {
                (-1..=1).any(|along| {
                    let (u, v) = (x + side * dz + along * dx, z + side * dx + along * dz);
                    let (p, q) = (u + dx, v + dz);
                    if !editor.in_bounds(u, v)
                        || !editor.in_bounds(p, q)
                        || editor.on_carriageway(u, v) != road
                        || editor.on_carriageway(p, q) == road
                    {
                        return false;
                    }
                    let h = editor.get_ground_level(u, v);
                    let l = editor.get_ground_level(p, q);
                    (h - y).abs() <= 1 && (l - low).abs() <= 1 && (2..=6).contains(&(h - l))
                })
            });
            continues.then_some(low)
        })
        .min()
}

/// A built-up cell beside a road's asphalt is its kerb: one row of plain stone along the street,
/// so the mixed paving behind it reads as a pavement.
fn beside_asphalt(editor: &WorldEditor, x: i32, y: i32, z: i32) -> bool {
    [(1, 0), (-1, 0), (0, 1), (0, -1)]
        .iter()
        .any(|&(dx, dz)| street_top(editor, x + dx, y, z + dz))
}

/// Whether a street's surface lies at (x, y, z). A sunk street counts wherever its column has
/// got to; setts by the street under them, since they are also laid as plain paving.
fn street_top(editor: &WorldEditor, x: i32, y: i32, z: i32) -> bool {
    editor.on_sunk_street(x, z)
        || editor.was_road_top(x, y, z)
        || editor.check_for_block_absolute(x, y, z, Some(STREET), None)
        || (editor.on_sett_street(x, z)
            && editor.check_for_block_absolute(x, y, z, Some(COBBLED), None))
}

/// The street surface a kerb runs along: asphalt and the paint on it, so a zebra or a stop line
/// does not cut the kerb.
const STREET: &[Block] = &[
    GRAY_CONCRETE_POWDER,
    CYAN_TERRACOTTA,
    WHITE_CONCRETE,
    YELLOW_CONCRETE,
];

/// A kerb slab: on a straight kerb, or on a kerb cell up to three steps along the kerb from one,
/// so it follows a rounded corner; a long diagonal street, with no straight stretch, stays flat.
fn kerb_slab(editor: &WorldEditor, x: i32, y: i32, z: i32) -> bool {
    let street = |a: i32, b: i32| street_top(editor, a, y, b);
    let kerb = |a: i32, b: i32| {
        !street(a, b)
            && [(1, 0), (-1, 0), (0, 1), (0, -1)]
                .iter()
                .any(|&(dx, dz)| street(a + dx, b + dz))
    };
    if !kerb(x, z) {
        return false;
    }
    if straight_kerb(editor, x, y, z) {
        return true;
    }
    let mut seen = vec![(x, z)];
    let mut ring = vec![(x, z)];
    for _ in 0..3 {
        let mut next = Vec::new();
        for &(a, b) in &ring {
            for dx in -1..=1 {
                for dz in -1..=1 {
                    let c = (a + dx, b + dz);
                    if seen.contains(&c) || !kerb(c.0, c.1) {
                        continue;
                    }
                    if straight_kerb(editor, c.0, y, c.1) {
                        return true;
                    }
                    seen.push(c);
                    next.push(c);
                }
            }
        }
        ring = next;
    }
    false
}

/// Pavement: light grey concrete and andesite mixed block by block, or in Europe smooth stone flags,
/// whose joints read as laid slabs. Patches of andesite read as stains; single blocks do not.
pub(crate) fn pavement_block(x: i32, z: i32) -> Block {
    pavement_block_with(
        crate::element_processing::surfaces::concrete_pavements(),
        x,
        z,
    )
}

fn pavement_block_with(concrete: bool, x: i32, z: i32) -> Block {
    if !concrete {
        return SMOOTH_STONE;
    }
    // About as much andesite as concrete, block by block, as hand-built American pavements are.
    // No plain stone: the ground pass reads that as rock.
    match land_cover::coord_hash(x, z) % 23 {
        0..=8 => ANDESITE,
        9..=11 => SMOOTH_STONE,
        _ => LIGHT_GRAY_CONCRETE_POWDER,
    }
}

/// The four sides, as (dx, dz) and the stair facing that turns its tall half away from them.
const SIDES: [((i32, i32), StairFacing); 4] = [
    ((0, -1), StairFacing::South),
    ((0, 1), StairFacing::North),
    ((1, 0), StairFacing::West),
    ((-1, 0), StairFacing::East),
];

/// A sunk street as far along a row or column as a sidewalk looks for its street.
fn sunk_street_in_sight(editor: &WorldEditor, x: i32, z: i32) -> bool {
    SIDES
        .iter()
        .any(|&((dx, dz), _)| (1..=8).any(|k| editor.on_sunk_street(x + k * dx, z + k * dz)))
}

/// Within two blocks of a sunk street, whose stair curb is the kerb there: a slab behind it
/// would be a second one.
fn near_sunk_street(editor: &WorldEditor, x: i32, z: i32) -> bool {
    (-2i32..=2).any(|dx| {
        (-2i32..=2).any(|dz| dx.abs() + dz.abs() <= 2 && editor.on_sunk_street(x + dx, z + dz))
    })
}

/// A path laid in asphalt is walked on: it takes a curb as a sidewalk does. A driveway or an
/// alley comes down to the curb too, which drops for it.
fn walked_by_sunk(editor: &WorldEditor, x: i32, z: i32) -> bool {
    (editor.walks_by_sunk(x, z) && !editor.on_carriageway(x, z)) || editor.drives_by_sunk(x, z)
}

/// Sets the row beside a sunk street to the level it was sunk from, as a stair curb or a
/// dropped curb where something driven on meets it, and the sidewalk behind to that level.
/// A town sidewalk high above a level road comes down to one step. Returns the column's move.
fn street_step(
    editor: &mut WorldEditor,
    x: i32,
    y: i32,
    z: i32,
    street_here: bool,
    sidewalk: &dyn Fn(&WorldEditor, i32, i32) -> bool,
) -> i32 {
    if !editor.lowers_streets() || editor.on_sunk_street(x, z) || editor.fixed_step(x, z) {
        return 0;
    }
    // A level road keeps its height; its mouth on a sunk street may be a slab already.
    let road_at = |rx: i32, rz: i32| -> Option<i32> {
        if !editor.surface_is_sealed(rx, rz) {
            return None;
        }
        let road_y = editor.surface_override(rx, rz)?;
        let top = editor.get_block_absolute(rx, road_y, rz)?;
        // The searches for what is walked on come last, as few cells get that far.
        ((road_top(editor, rx, rz, top) || editor.was_road_top(rx, road_y, rz))
            && !walked_by_sunk(editor, rx, rz))
        .then_some(road_y)
    };
    let on_road = road_at(x, z).is_some();
    // Level roads shape the town sidewalks beside them, never another road.
    let by_level_roads = street_here && !on_road;
    // The street beside, sunk or level, and the level its curb keeps.
    let street_at = |dx: i32, dz: i32| -> Option<(i32, bool)> {
        let (sx, sz) = (x + dx, z + dz);
        if editor.on_sunk_street(sx, sz) {
            return Some((editor.get_ground_level(sx, sz) + 1, true));
        }
        if !by_level_roads {
            return None;
        }
        road_at(sx, sz).map(|road_y| (road_y + 1, false))
    };
    // A sidewalk follows the street down a cross slope; a verge or a lawn only a step.
    let reach = if street_here { 2 } else { 1 };
    let sides: Vec<(usize, i32, bool)> = (0..4)
        .filter_map(|i| street_at(SIDES[i].0 .0, SIDES[i].0 .1).map(|(l, s)| (i, l, s)))
        .collect();
    // A sunk street's curb wins over a level road's.
    let any_sunk = sides.iter().any(|s| s.2);
    let sides: Vec<(usize, i32, bool)> = sides.into_iter().filter(|s| s.2 == any_sunk).collect();
    // A cell the road stamps left inside a junction, with sunk street on three sides, is
    // road: it takes the surface of the lowest of them. One holding a post stays an island.
    if any_sunk
        && sides.len() >= 3
        && !on_road
        && editor
            .get_block_absolute(x, y + 1, z)
            .is_none_or(|b| b == SNOW_LAYER)
    {
        let Some(&(i, level, _)) = sides.iter().min_by_key(|s| s.1) else {
            return 0;
        };
        let ((dx, dz), _) = SIDES[i];
        let road_y = level - 1;
        let d = road_y - y;
        if d.abs() > 2 || !shift_column(editor, x, y, z, d) {
            return 0;
        }
        if let Some(road) = editor.get_block_absolute(x + dx, road_y, z + dz) {
            if editor.get_block_absolute(x, road_y + 1, z).is_none() {
                editor.set_block_absolute(road, x, road_y, z, None, Some(&[]));
            }
        }
        return d;
    }
    let curb = if sides.is_empty() {
        // The inside corner of a curb, where the street touches only a diagonal.
        let corners: Vec<(i32, i32, (i32, bool))> = [(1, 1), (1, -1), (-1, 1), (-1, -1)]
            .into_iter()
            .filter_map(|(dx, dz)| street_at(dx, dz).map(|s| (dx, dz, s)))
            .collect();
        match corners.as_slice() {
            &[(dx, dz, (level, sunk))] => Some((level, Some(inner_curb(dx, dz)), sunk)),
            _ => None,
        }
    } else {
        let high = sides.iter().map(|s| s.1).max().unwrap_or(y);
        let low = sides.iter().map(|s| s.1).min().unwrap_or(y);
        // Where the street climbs a block at the curb, the curb stands a step over the lower
        // side, not two; a level road's mouth keeps its height and slab at the upper side.
        let level = if any_sunk && high - low == 1 && !on_road {
            low
        } else {
            high
        };
        let roads: Vec<usize> = sides
            .iter()
            .filter(|s| level == high || s.1 == level)
            .map(|s| s.0)
            .collect();
        Some((level, outer_curb(&roads), any_sunk))
    };
    if let Some((street_level, stair, sunk)) = curb {
        let d = street_level - y;
        // A level road only ever takes the side above it down, and a road keeps its height.
        if (!sunk && d >= 0)
            || d.abs() > reach
            || (on_road && d != 0)
            || !shift_column(editor, x, y, z, d)
        {
            return 0;
        }
        let top = street_level;
        // Grass and flowers on a verge give way to its curb.
        let cover = editor
            .get_block_absolute(x, top + 1, z)
            .filter(|&b| ground_cover(b));
        let open = cover.is_some()
            || editor
                .get_block_absolute(x, top + 1, z)
                .is_none_or(|b| b == SNOW_LAYER);
        match editor.get_block_absolute(x, top, z) {
            Some(surface) if open => {
                if let Some(plant) = cover {
                    editor.clear_block_absolute(x, top + 1, z);
                    if editor
                        .get_block_absolute(x, top + 2, z)
                        .is_some_and(|b| b.name() == plant.name())
                    {
                        editor.clear_block_absolute(x, top + 2, z);
                    }
                }
                let lanes = editor.on_carriageway(x, z);
                let driven = (lanes || road_top(editor, x, z, surface)).then_some(match surface {
                    COBBLED_DEEPSLATE => COBBLED_DEEPSLATE_SLAB,
                    COBBLESTONE => COBBLESTONE_SLAB,
                    _ => STONE_BLOCK_SLAB,
                });
                // Only a level road's lanes keep their dark slab; a walkway or a car park laid
                // like a road drops in the curb's stone, as one in concrete does.
                let ramp = ramp_for(surface).map(|r| {
                    if !lanes || walked_by_sunk(editor, x, z) {
                        STONE_BLOCK_SLAB
                    } else {
                        r
                    }
                });
                if let Some(ramp) = ramp.or(driven) {
                    // Its neighbours read it as the road it was, whichever comes first.
                    if road_top(editor, x, z, surface) {
                        editor.mark_slabbed_road_top(x, y, z);
                    }
                    editor.set_block_absolute(ramp, x, top, z, None, Some(&[]));
                } else if let Some(stair) = stair {
                    editor.set_block_with_properties_absolute(stair, x, top, z, None, Some(&[]));
                }
            }
            _ => {}
        }
        return d;
    }
    // The sidewalk behind the curb takes the street's level, up to the walls along it. A
    // square keeps its own, which would otherwise step where the sidewalk's reach ends.
    if !street_here || on_road || editor.on_carriageway(x, z) || editor.in_square(x, z) {
        return 0;
    }
    // A car park in asphalt behind a sidewalk keeps its level; a path or a way in asphalt,
    // which records its level, is walked on and follows.
    let lot = !walked_by_sunk(editor, x, z)
        && !editor.on_mapped_path(x, z)
        && editor.surface_override(x, z).is_none()
        && editor
            .get_block_absolute(x, y, z)
            .is_some_and(|b| ramp_for(b).is_some());
    let lot_on = |dx: i32, dz: i32, k: i32| {
        (1..k).all(|j| {
            let (cx, cz) = (x + j * dx, z + j * dz);
            editor.surface_is_sealed(cx, cz) && !editor.on_mapped_path(cx, cz)
        })
    };
    // Only a sidewalk that runs on from the curb: every cell between is sidewalk the same
    // level could reach, so a lawn or a garden beyond keeps its ground.
    let sidewalk_on = |dx: i32, dz: i32, k: i32, level: i32| {
        (!lot || lot_on(dx, dz, k))
            && (1..k - 1).all(|j| {
                let (cx, cz) = (x + j * dx, z + j * dz);
                sidewalk(editor, cx, cz) && (level - editor.get_ground_level(cx, cz)).abs() <= reach
            })
    };
    // The nearest street only: a sunk one beyond a level road is not this sidewalk's.
    let nearest = SIDES.map(|((dx, dz), _)| {
        (2..=8)
            .take_while(|&k| !editor.on_wall_footprint(x + k * dx, z + k * dz))
            .find_map(|k| street_at(k * dx, k * dz).map(|s| (k, s)))
    });
    let look = |want_sunk: bool| {
        SIDES
            .iter()
            .zip(nearest)
            .filter_map(|(&((dx, dz), _), hit)| {
                hit.filter(|&(k, s)| s.1 == want_sunk && sidewalk_on(dx, dz, k, s.0))
            })
            .min_by_key(|&(k, _)| k)
            .map(|(_, s)| s)
    };
    let behind = look(true).or_else(|| look(false));
    match behind {
        Some((street_level, sunk))
            if (1..=reach).contains(&(street_level - y).abs()) && (sunk || street_level < y) =>
        {
            let d = street_level - y;
            if shift_column(editor, x, y, z, d) {
                d
            } else {
                0
            }
        }
        _ => 0,
    }
}

/// Grass, ferns and flowers growing on the ground.
fn ground_cover(block: Block) -> bool {
    let name = block.name();
    matches!(
        name,
        "short_grass"
            | "tall_grass"
            | "fern"
            | "large_fern"
            | "dandelion"
            | "poppy"
            | "allium"
            | "cornflower"
            | "oxeye_daisy"
            | "azure_bluet"
            | "lily_of_the_valley"
    ) || name.ends_with("_tulip")
}

/// The surfaces a road is laid in, paint included.
const ROAD_TOPS: &[Block] = &[
    GRAY_CONCRETE_POWDER,
    CYAN_TERRACOTTA,
    WHITE_CONCRETE,
    YELLOW_CONCRETE,
];

/// Whether `block` on column (x, z) is a road's surface; setts are where a street is.
fn road_top(editor: &WorldEditor, x: i32, z: i32, block: Block) -> bool {
    ROAD_TOPS.contains(&block) || COBBLED.contains(&block) && editor.on_sett_street(x, z)
}

/// The half step where something driven on meets a sunk street: a road's own dark slab, or the
/// curb's stone dropped at a car park or a path's asphalt. None for paving and ground, which
/// get the stair curb.
fn ramp_for(surface: Block) -> Option<Block> {
    match surface {
        s if ROAD_TOPS.contains(&s) => Some(POLISHED_DEEPSLATE_SLAB),
        GRAY_CONCRETE | BLACK_CONCRETE => Some(STONE_BLOCK_SLAB),
        _ => None,
    }
}

/// The stair curb for a cell with the sunk street on the given sides: straight along one side,
/// an outer corner round two that meet. None where the street lies on opposite sides.
fn outer_curb(roads: &[usize]) -> Option<BlockWithProperties> {
    let away = |i: usize| SIDES[i].1;
    let shape = match *roads {
        [a] => (away(a), StairShape::Straight),
        [a, b] if SIDES[a].0 .0 == 0 && SIDES[b].0 .1 == 0 => {
            (away(a), outer_turn(away(a), away(b)))
        }
        _ => return None,
    };
    Some(create_stair_with_properties(STONE_STAIRS, shape.0, shape.1))
}

/// The outer shape whose tall quarter lies between `facing` and `other`.
fn outer_turn(facing: StairFacing, other: StairFacing) -> StairShape {
    if other == counter_clockwise(facing) {
        StairShape::OuterLeft
    } else {
        StairShape::OuterRight
    }
}

/// The inner corner whose low quarter points at the diagonal (dx, dz) the street touches.
fn inner_curb(dx: i32, dz: i32) -> BlockWithProperties {
    let facing = if dz < 0 {
        StairFacing::South
    } else {
        StairFacing::North
    };
    let front = if dx > 0 {
        StairFacing::West
    } else {
        StairFacing::East
    };
    let shape = if front == counter_clockwise(facing) {
        StairShape::InnerLeft
    } else {
        StairShape::InnerRight
    };
    create_stair_with_properties(STONE_STAIRS, facing, shape)
}

fn counter_clockwise(facing: StairFacing) -> StairFacing {
    match facing {
        StairFacing::North => StairFacing::West,
        StairFacing::West => StairFacing::South,
        StairFacing::South => StairFacing::East,
        StairFacing::East => StairFacing::North,
    }
}

/// Moves a column's surface and what stands on it `d` blocks; a post keeps its top. False when
/// it stays: something with data, track, or taller than a few blocks and not a post, stands there.
fn shift_column(editor: &mut WorldEditor, x: i32, y: i32, z: i32, d: i32) -> bool {
    if d == 0 {
        return true;
    }
    let mut top = y;
    while top < y + 8 && editor.get_block_absolute(x, top + 1, z).is_some() {
        top += 1;
    }
    let stack: Vec<Block> = ((y + 1)..=top)
        .filter_map(|yy| editor.get_block_absolute(x, yy, z))
        .collect();
    // Track keeps its own grade; a dip under one rail would also open onto a bore below.
    if stack
        .iter()
        .any(|b| holds_data(*b) || b.name().ends_with("rail"))
    {
        return false;
    }
    let post = stack.first().is_some_and(|b| is_post(*b)) && (d < 0 || stack.len() as i32 >= 2 + d);
    if !post && stack.len() > 5 {
        return false;
    }
    let copy = |editor: &mut WorldEditor, from: i32, to: i32| match editor
        .get_block_absolute(x, from, z)
    {
        Some(b) => {
            let props = editor.block_properties_absolute(x, from, z);
            editor.set_block_with_properties_absolute(
                BlockWithProperties::new(b, props),
                x,
                to,
                z,
                None,
                Some(&[]),
            );
        }
        None => editor.clear_block_absolute(x, to, z),
    };
    match (d < 0, post) {
        // The surface drops; the post reaches down to it.
        (true, true) => {
            copy(editor, y, y + d);
            for yy in (y + d + 1)..=y {
                copy(editor, y + 1, yy);
            }
        }
        (true, false) => {
            for yy in y..=top {
                copy(editor, yy, yy + d);
            }
            for yy in (top + d + 1)..=top {
                editor.clear_block_absolute(x, yy, z);
            }
        }
        // The surface rises into the post's foot.
        (false, true) => {
            for yy in (y + 1)..=(y + d) {
                copy(editor, y, yy);
            }
        }
        // The old surface fills in under the raised one.
        (false, false) => {
            for yy in (y..=top).rev() {
                copy(editor, yy, yy + d);
            }
            for yy in (y + 1)..(y + d) {
                copy(editor, y, yy);
            }
        }
    }
    true
}

/// Lamp posts, poles, fences and trunks: a block more or less at the foot changes nothing.
fn is_post(block: Block) -> bool {
    let name = block.name();
    block == IRON_BARS
        || ["_wall", "_fence", "_log", "_wood", "_stem"]
            .iter()
            .any(|end| name.ends_with(end))
}

/// Blocks whose text, contents or second half live apart from them, which a move would lose.
fn holds_data(block: Block) -> bool {
    let name = block.name();
    [
        "sign",
        "banner",
        "chest",
        "barrel",
        "lectern",
        "bell",
        "skull",
        "head",
        "shulker",
        "furnace",
        "smoker",
        "hopper",
        "dropper",
        "dispenser",
        "spawner",
        "beehive",
        "bee_nest",
        "campfire",
        "pot",
        "jukebox",
        "bed",
        "brewing",
        "frame",
        "shelf",
        "vault",
        "crafter",
    ]
    .iter()
    .any(|k| name.contains(k))
}

/// A pavement: within reach of a street's lanes (past any parking row) with buildings along it,
/// not the verge of a park or a field. Lanes and buildings are at least two blocks wide, so every
/// other distance finds them.
fn street_side(editor: &WorldEditor, x: i32, z: i32) -> bool {
    let near = |hit: &dyn Fn(i32, i32) -> bool, reach: &[i32]| {
        reach
            .iter()
            .any(|&k| hit(x + k, z) || hit(x - k, z) || hit(x, z + k) || hit(x, z - k))
    };
    near(&|a, b| editor.on_carriageway(a, b), &[1, 3, 5, 6])
        && near(
            &|a, b| editor.on_wall_footprint(a, b),
            &[1, 2, 4, 6, 8, 10, 12, 14, 16],
        )
}

/// A kerb cell on a straight edge (five in a line), or on a run of three that turns a street
/// corner into the cross street's kerb. A diagonal street's edge steps, and a slab on every step
/// reads as scattered blocks.
fn straight_kerb(editor: &WorldEditor, x: i32, y: i32, z: i32) -> bool {
    let asphalt = |a: i32, b: i32| street_top(editor, a, y, b);
    let kerb = |a: i32, b: i32, dx: i32, dz: i32| !asphalt(a, b) && asphalt(a + dx, b + dz);
    // Kerb cells for the side (dx, dz) from (a, b) along (ax, az), up to four.
    let run = |a: i32, b: i32, dx: i32, dz: i32, ax: i32, az: i32| {
        (1..=4)
            .take_while(|&k| kerb(a + k * ax, b + k * az, dx, dz))
            .count() as i32
    };
    [(1i32, 0i32), (-1, 0), (0, 1), (0, -1)]
        .iter()
        .any(|&(dx, dz)| {
            if !asphalt(x + dx, z + dz) {
                return false;
            }
            let (ax, az) = (dz.abs(), dx.abs());
            let (fwd, back) = (run(x, z, dx, dz, ax, az), run(x, z, dx, dz, -ax, -az));
            if fwd + back + 1 >= 5 {
                return true;
            }
            fwd + back + 1 >= 3
                && [(1, fwd), (-1, back)].iter().any(|&(s, r)| {
                    let (ex, ez) = (x + s * r * ax, z + s * r * az);
                    asphalt(ex + s * ax, ez + s * az) && run(ex, ez, s * ax, s * az, -dx, -dz) >= 2
                })
        })
}

/// Built-up paving for `--surface-patches`: stone bricks with worn patches of
/// cracked bricks, stone and cobblestone, in about the shares of the speckle.
pub(crate) fn built_up_patch(x: i32, z: i32) -> (Block, Block) {
    if ground_noise(x, z, 5, SALT_PAVING_WEAR) >= 0.28 {
        return (STONE_BRICKS, STONE);
    }
    let kind = ground_noise(x, z, 12, SALT_PAVING_KIND);
    let top = if kind < 0.54 {
        CRACKED_STONE_BRICKS
    } else if kind < 0.71 {
        STONE
    } else {
        COBBLESTONE
    };
    (top, STONE)
}

/// `patch_noise` bent by a coarser field and mixed with a finer octave: irregular, still uniform.
pub(crate) fn ground_noise(x: i32, z: i32, scale: i32, salt: u32) -> f64 {
    // One coarse sample shifts both axes along a diagonal, which bends the lattice away.
    let bend = value_noise_salted(x, z, scale * 3, salt ^ 0x5A5A_0F0F) - 0.5;
    let shift = (bend * f64::from(scale) * 2.5) as i32;
    let coarse = patch_noise(x + shift, z - shift, scale * 2, salt);
    let fine = patch_noise(
        x - shift,
        z + shift,
        (scale / 2).max(2),
        salt.rotate_left(7),
    );
    mix_uniform(coarse, fine, 0.7)
}

/// `a * u + (1 - a) * v` of uniform values mapped back to uniform; needs `a >= 0.5`.
#[inline]
fn mix_uniform(u: f64, v: f64, a: f64) -> f64 {
    let b = 1.0 - a;
    let s = a * u + b * v;
    let k = 0.5 / (a * b);
    if s <= b {
        s * s * k
    } else if s <= a {
        (s - b * 0.5) / a
    } else {
        1.0 - (1.0 - s) * (1.0 - s) * k
    }
}

/// Smooth noise remapped to a roughly uniform `[0, 1]`, so `patch_noise(..) < 0.2`
/// covers about a fifth of the ground in patches about `scale` blocks across.
///
/// Bilinear value noise piles up around 0.5; the table is its measured quantiles.
pub(crate) fn patch_noise(x: i32, z: i32, scale: i32, salt: u32) -> f64 {
    const QUANTILES: [(f64, f64); 13] = [
        (0.0, 0.0),
        (0.15, 0.05),
        (0.21, 0.1),
        (0.30, 0.2),
        (0.37, 0.3),
        (0.435, 0.4),
        (0.496, 0.5),
        (0.558, 0.6),
        (0.625, 0.7),
        (0.702, 0.8),
        (0.796, 0.9),
        (0.858, 0.95),
        (1.0, 1.0),
    ];
    let v = value_noise_salted(x, z, scale, salt);
    let i = QUANTILES
        .partition_point(|&(v1, _)| v1 < v)
        .clamp(1, QUANTILES.len() - 1);
    let ((v0, q0), (v1, q1)) = (QUANTILES[i - 1], QUANTILES[i]);
    q0 + (v - v0) / (v1 - v0) * (q1 - q0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn raceway_runoff_follows_track_width_scale_and_surface() {
        use crate::element_processing::building_test_support::rect_way;
        use crate::osm_parser::ProcessedElement;
        let world = XZBBox::rect_from_min_max(-160, -32, 160, 32).unwrap();
        let mut line = rect_way(
            1,
            -180,
            0,
            180,
            0,
            &[("highway", "raceway"), ("sport", "motor")],
        );
        line.nodes.truncate(2);
        let band = |way, scale| raceway_runoff(&[ProcessedElement::Way(way)], &world, scale);
        for (scale, edge) in [(0.5, 6), (1.0, 12)] {
            let mask = band(line.clone(), scale).unwrap();
            for x in -160..=160 {
                assert!(mask.contains(x, edge));
                assert!(mask.contains(x, -edge));
                assert!(!mask.contains(x, edge + 1));
            }
            assert!(!mask.contains(-161, 0));
        }
        line.tags.insert("width".to_string(), "8".to_string());
        let narrow = band(line.clone(), 1.0).unwrap();
        assert!(narrow.contains(0, 8));
        assert!(!narrow.contains(0, 9));
        let mut pit = line.clone();
        pit.tags.insert("raceway".into(), "pit_lane".into());
        for (scale, edge) in [(0.5, 3), (1.0, 6), (2.0, 6)] {
            let mask = band(pit.clone(), scale).unwrap();
            assert!(mask.contains(0, edge));
            assert!(!mask.contains(0, edge + 1));
        }
        pit.tags.insert("surface".into(), "dirt".into());
        assert!(band(pit, 1.0).is_none());
        for (tag, value) in [
            ("highway", "primary"),
            ("sport", "karting"),
            ("location", "indoor"),
            ("surface", "dirt"),
            ("bridge", "yes"),
            ("tunnel", "yes"),
            ("area", "yes"),
        ] {
            let mut other = line.clone();
            other.tags.insert(tag.to_string(), value.to_string());
            assert!(band(other, 1.0).is_none(), "{tag}={value}");
        }
    }

    #[test]
    fn raceway_verges_mow_the_sward_but_keep_mapped_trees_and_hedges() {
        use crate::block_definitions::OAK_LEAVES;
        use crate::element_processing::building_test_support::{
            flat_ground_args, rect_way, test_editor,
        };
        use crate::element_processing::bush::{place_bush, BushKind};
        use crate::element_processing::landuse::generate_landuse;
        use crate::element_processing::tree::{Tree, TreeType};
        use crate::floodfill_cache::{CoordinateBitmap, FloodFillCache};
        use crate::osm_parser::ProcessedElement;
        use std::sync::Arc;

        let world = XZBBox::rect_from_min_max(0, 0, 63, 63).unwrap();
        let args = flat_ground_args();
        let mut editor = test_editor(&world);
        let ground = Ground::new_flat(0);
        editor.set_ground(Arc::new(ground.clone()));
        let mut track = rect_way(
            1,
            0,
            32,
            63,
            32,
            &[("highway", "raceway"), ("sport", "motor")],
        );
        track.nodes.truncate(2);
        editor.raceway_runoff =
            raceway_runoff(&[ProcessedElement::Way(track)], &world, 1.0).map(Arc::new);
        let empty = CoordinateBitmap::new_empty();
        let bridges = BridgeSurfaceMap::empty();
        generate_landuse(
            &mut editor,
            &rect_way(2, 1, 1, 29, 61, &[("landuse", "grass")]),
            &args,
            &FloodFillCache::new(),
            &empty,
            &empty,
            &bridges,
        );
        for x in 30..=62 {
            editor.set_block(GRASS_BLOCK, x, 0, 40, None, None);
        }
        editor.set_block(TALL_GRASS_BOTTOM, 31, 1, 40, None, None);
        editor.set_block(TALL_GRASS_TOP, 31, 2, 40, None, None);
        editor.set_block(OAK_LEAVES, 34, 1, 40, None, None);
        editor.register_hedge(34, 40);
        place_bush(&mut editor, 37, 40, BushKind::Wild);
        for (x, mapped) in [(41, false), (54, true)] {
            Tree::create_of_type(
                &mut editor,
                (x, 1, 40),
                TreeType::Oak,
                None,
                None,
                mapped,
                false,
            );
        }
        generate_ground_region(
            &mut editor,
            &ground,
            &args,
            &world,
            &empty,
            &empty,
            &bridges,
            0,
            63,
            0,
            63,
            false,
        );
        for x in 4..26 {
            for z in 39..=44 {
                assert!(editor.check_for_block(x, 0, z, Some(&[GRASS_BLOCK])));
                assert!(!editor.check_for_block(x, 1, z, Some(LOOSE_PLANTS)));
                assert!(!editor.check_for_block(x, 2, z, Some(LOOSE_PLANTS)));
            }
        }
        assert!((4..26).any(|x| editor.check_for_block(x, 1, 50, Some(&[GRASS]))));
        assert!(!editor.check_for_block(31, 1, 40, Some(LOOSE_PLANTS)));
        assert!(!editor.check_for_block(31, 2, 40, Some(LOOSE_PLANTS)));
        assert!(editor.check_for_block(34, 1, 40, Some(&[OAK_LEAVES])));
        assert!(!editor.check_for_block(37, 1, 40, Some(LOOSE_PLANTS)));
        assert!(!editor.check_for_block(41, 1, 40, Some(WOOD)));
        assert!(editor.check_for_block(54, 1, 40, Some(WOOD)));
    }

    fn street_editor(bbox: &XZBBox) -> WorldEditor<'_> {
        use crate::coordinate_system::geographic::LLBBox;
        let llbbox = LLBBox::new(41.0, -87.0, 41.01, -86.99).unwrap();
        WorldEditor::new(std::env::temp_dir(), bbox, llbbox)
    }

    // A street x 10..=14 sunk from 1 to 0 with a car and a lamp post on it; sidewalk at 0 east
    // up to houses at x 22, at 2 west up to houses at x 1, with a barrel.
    fn sunk_street_world(bbox: &XZBBox) -> WorldEditor<'_> {
        use crate::block_definitions::{BARREL, STONE_BRICK_WALL};
        use crate::floodfill_cache::CoordinateBitmap;
        let mut editor = street_editor(bbox);
        let mut sunk = CoordinateBitmap::new(bbox);
        let mut walls = CoordinateBitmap::new(bbox);
        for x in 0..64 {
            for z in 0..64 {
                if (10..=14).contains(&x) {
                    sunk.set(x, z);
                    editor.register_road_surface_y(x, z, 0);
                }
                let y = sidewalk_y(x);
                let block = if (10..=14).contains(&x) {
                    GRAY_CONCRETE_POWDER
                } else {
                    LIGHT_GRAY_CONCRETE_POWDER
                };
                editor.set_block_absolute(block, x, y, z, None, None);
            }
            walls.set(22, x);
            walls.set(1, x);
        }
        editor.set_sunk_streets(std::sync::Arc::new(sunk));
        editor.set_wall_footprints(std::sync::Arc::new(walls));
        editor.set_block_absolute(BLACK_CONCRETE, 12, 1, 20, None, None);
        for y in 1..=7 {
            editor.set_block_absolute(STONE_BRICK_WALL, 11, y, 30, None, None);
        }
        editor.set_block_absolute(BARREL, 5, 3, 40, None, None);
        editor
    }

    #[test]
    fn a_level_road_s_mouth_comes_out_the_same_in_any_order() {
        use crate::floodfill_cache::CoordinateBitmap;
        let bbox = XZBBox::rect_from_min_max(0, 0, 63, 63).unwrap();
        // A street x 10..=14 sunk from 1 to 0 up to z 26, where it ends; a level road at 1 runs
        // east from it over z 20..=26, lanes on z 22..=24 and parking rows either side.
        let build = || {
            let mut e = street_editor(&bbox);
            let (mut sunk, mut sealed, mut lanes) = (
                CoordinateBitmap::new(&bbox),
                CoordinateBitmap::new(&bbox),
                CoordinateBitmap::new(&bbox),
            );
            for x in 0..64 {
                for z in 0..64 {
                    let (block, y) = if (10..=14).contains(&x) && z <= 26 {
                        sunk.set(x, z);
                        e.register_road_surface_y(x, z, 0);
                        (GRAY_CONCRETE_POWDER, 0)
                    } else if x > 14 && (20..=26).contains(&z) {
                        sealed.set(x, z);
                        e.register_road_surface_y(x, z, 1);
                        if (22..=24).contains(&z) {
                            lanes.set(x, z);
                        }
                        (GRAY_CONCRETE_POWDER, 1)
                    } else {
                        (LIGHT_GRAY_CONCRETE_POWDER, 1)
                    };
                    e.set_block_absolute(block, x, y, z, None, None);
                }
            }
            e.set_sunk_streets(std::sync::Arc::new(sunk));
            e.set_sealed_surface(std::sync::Arc::new(sealed));
            e.set_carriageway(std::sync::Arc::new(lanes));
            e
        };
        let cells: Vec<(i32, i32)> = (0..64).flat_map(|x| (0..64).map(move |z| (x, z))).collect();
        // Each cell's kerb reads, as the ground pass makes them around its step.
        let run = |order: &[(i32, i32)]| {
            let mut e = build();
            let mut reads = std::collections::HashMap::new();
            for &(x, z) in order {
                let y = if (10..=14).contains(&x) && z <= 26 {
                    0
                } else {
                    1
                };
                let beside = beside_asphalt(&e, x, y, z);
                let d = street_step(&mut e, x, y, z, true, &|_, _, _| true);
                reads.insert((x, z), (beside, kerb_slab(&e, x, y + d, z)));
            }
            (e, reads)
        };
        let (forward, ahead) = run(&cells);
        let (backward, behind) = run(&cells.iter().rev().copied().collect::<Vec<_>>());
        for &(x, z) in &cells {
            assert_eq!(ahead[&(x, z)], behind[&(x, z)], "reads at ({x}, {z})");
            for y in -1..=3 {
                assert_eq!(
                    forward.get_block_absolute(x, y, z),
                    backward.get_block_absolute(x, y, z),
                    "({x}, {y}, {z})"
                );
            }
        }
        // The mouth: the dark slab at the lanes, the curb's stone at the parking rows; past the
        // street's end the paving still lies beside the road.
        assert_eq!(
            forward.get_block_absolute(15, 1, 23),
            Some(POLISHED_DEEPSLATE_SLAB)
        );
        assert_eq!(
            forward.get_block_absolute(15, 1, 26),
            Some(STONE_BLOCK_SLAB)
        );
        assert!(ahead[&(15, 27)].0);
        assert!(forward.was_road_top(15, 1, 26) && !forward.was_road_top(15, 2, 26));
    }

    #[test]
    fn a_post_keeps_its_top_when_its_column_moves() {
        use crate::block_definitions::{GRASS, RAIL, STONE_BRICK_WALL};
        let bbox = XZBBox::rect_from_min_max(0, 0, 15, 15).unwrap();
        let mut e = street_editor(&bbox);
        let column = |e: &mut WorldEditor, x: i32, above: &[Block]| {
            e.set_block_absolute(LIGHT_GRAY_CONCRETE_POWDER, x, 1, 0, None, None);
            for (k, b) in above.iter().enumerate() {
                e.set_block_absolute(*b, x, 2 + k as i32, 0, None, None);
            }
        };
        column(&mut e, 0, &[STONE_BRICK_WALL; 3]);
        column(&mut e, 1, &[STONE_BRICK_WALL; 3]);
        column(&mut e, 2, &[GRASS]);
        column(&mut e, 3, &[STONE_BRICKS; 6]);
        column(&mut e, 4, &[RAIL]);
        // Raised, the surface takes the post's foot; lowered, the post reaches down to it.
        assert!(shift_column(&mut e, 0, 1, 0, 1));
        assert_eq!(
            e.get_block_absolute(0, 2, 0),
            Some(LIGHT_GRAY_CONCRETE_POWDER)
        );
        assert_eq!(e.get_block_absolute(0, 4, 0), Some(STONE_BRICK_WALL));
        assert_eq!(e.get_block_absolute(0, 5, 0), None);
        assert!(shift_column(&mut e, 1, 1, 0, -1));
        assert_eq!(
            e.get_block_absolute(1, 0, 0),
            Some(LIGHT_GRAY_CONCRETE_POWDER)
        );
        assert_eq!(e.get_block_absolute(1, 1, 0), Some(STONE_BRICK_WALL));
        assert_eq!(e.get_block_absolute(1, 4, 0), Some(STONE_BRICK_WALL));
        // A plant moves with its ground; a tall stack that is no post stays.
        assert!(shift_column(&mut e, 2, 1, 0, -1));
        assert_eq!(e.get_block_absolute(2, 1, 0), Some(GRASS));
        assert_eq!(e.get_block_absolute(2, 2, 0), None);
        assert!(!shift_column(&mut e, 3, 1, 0, 1));
        assert_eq!(
            e.get_block_absolute(3, 1, 0),
            Some(LIGHT_GRAY_CONCRETE_POWDER)
        );
        // Track keeps its grade.
        assert!(!shift_column(&mut e, 4, 1, 0, -1));
        assert_eq!(e.get_block_absolute(4, 2, 0), Some(RAIL));
    }

    #[test]
    fn only_a_short_soil_face_beside_an_actual_lane_gets_masonry() {
        use crate::element_processing::building_test_support::test_editor;
        use crate::floodfill_cache::CoordinateBitmap;
        let bounds = XZBBox::rect_from_min_max(0, 0, 20, 20).unwrap();
        let mut editor = test_editor(&bounds);
        let mut lanes = CoordinateBitmap::new(&bounds);
        for z in 2..18 {
            lanes.set(10, z);
        }
        editor.set_carriageway(std::sync::Arc::new(lanes));
        let bank = |e: &WorldEditor, y| road_face(e, 11, y, 10, Some(GRASS_BLOCK));
        assert_eq!(bank(&editor, 3), None, "no road built");
        editor.set_block_absolute(CYAN_TERRACOTTA, 10, 0, 10, None, None);
        assert_eq!(bank(&editor, 2), None, "isolated spot");
        editor.register_road_surface_y(11, 9, 2);
        assert_eq!(bank(&editor, 2), Some(0));
        assert_eq!(bank(&editor, 1), None, "a single step has no exposed fill");
        assert_eq!(bank(&editor, 8), None, "a cliff");
        assert_eq!(road_face(&editor, 11, 3, 10, Some(WATER)), None);
        assert_eq!(road_face(&editor, 11, 3, 10, Some(SAND)), None);
        assert_eq!(
            road_face(&editor, 11, 3, 11, Some(GRASS_BLOCK)),
            None,
            "only diagonal"
        );
        editor.register_road_surface_y(10, 10, 3);
        editor.register_road_surface_y(10, 11, 3);
        editor.register_road_surface_y(9, 10, 2);
        let fill = |e: &WorldEditor| road_face(e, 10, 3, 10, Some(GRAY_CONCRETE_POWDER));
        assert_eq!(fill(&editor), Some(0));
        editor.set_block_absolute(WATER, 11, 0, 10, None, None);
        assert_eq!(
            fill(&editor),
            None,
            "no wall along the water or across lanes"
        );
    }

    #[test]
    fn grass_and_flowers_on_a_verge_give_way_to_its_curb() {
        use crate::block_definitions::{GRASS, GRASS_BLOCK, TALL_GRASS_BOTTOM, TALL_GRASS_TOP};
        let bbox = XZBBox::rect_from_min_max(0, 0, 63, 63).unwrap();
        let mut e = sunk_street_world(&bbox);
        for z in [50, 51] {
            e.set_block_absolute(GRASS_BLOCK, 15, 0, z, None, Some(&[]));
        }
        e.set_block_absolute(GRASS, 15, 1, 50, None, None);
        e.set_block_absolute(TALL_GRASS_BOTTOM, 15, 1, 51, None, None);
        e.set_block_absolute(TALL_GRASS_TOP, 15, 2, 51, None, None);
        let cells: Vec<(i32, i32)> = (0..64).flat_map(|x| (0..64).map(move |z| (x, z))).collect();
        step_all(&mut e, &cells);
        for z in [50, 51] {
            assert_eq!(e.get_block_absolute(15, 1, z), Some(STONE_STAIRS), "z={z}");
            assert_eq!(e.get_block_absolute(15, 2, z), None, "z={z}");
            assert_eq!(e.get_block_absolute(15, 3, z), None, "z={z}");
        }
    }

    fn sidewalk_y(x: i32) -> i32 {
        if x <= 8 {
            2
        } else {
            0
        }
    }

    fn step_all(editor: &mut WorldEditor, cells: &[(i32, i32)]) {
        for &(x, z) in cells {
            street_step(editor, x, sidewalk_y(x), z, true, &|_, _, _| true);
        }
    }

    #[test]
    fn a_sunk_street_is_one_stair_curb_below_its_sidewalk_in_any_order() {
        use crate::block_definitions::{BARREL, STONE_BRICK_WALL};
        let bbox = XZBBox::rect_from_min_max(0, 0, 63, 63).unwrap();
        let cells: Vec<(i32, i32)> = (0..64).flat_map(|x| (0..64).map(move |z| (x, z))).collect();
        let mut forward = sunk_street_world(&bbox);
        step_all(&mut forward, &cells);
        let mut backward = sunk_street_world(&bbox);
        step_all(
            &mut backward,
            &cells.iter().rev().copied().collect::<Vec<_>>(),
        );
        for &(x, z) in &cells {
            for y in -2..=10 {
                assert_eq!(
                    forward.get_block_absolute(x, y, z),
                    backward.get_block_absolute(x, y, z),
                    "({x}, {y}, {z})"
                );
            }
        }
        let e = &forward;
        // The street and what stands on it stay as drawn.
        assert_eq!(e.get_block_absolute(12, 0, 5), Some(GRAY_CONCRETE_POWDER));
        assert_eq!(e.get_block_absolute(12, 1, 20), Some(BLACK_CONCRETE));
        assert_eq!(e.get_block_absolute(11, 1, 30), Some(STONE_BRICK_WALL));
        // The curbs keep the level the street was sunk from, their tall sides away from it.
        assert_eq!(e.get_block_absolute(15, 1, 5), Some(STONE_STAIRS));
        assert_eq!(e.get_block_absolute(9, 1, 5), Some(STONE_STAIRS));
        assert_eq!(e.get_block_absolute(9, 2, 5), None);
        let facing = |x| {
            e.block_properties_absolute(x, 1, 5).and_then(|p| match p {
                fastnbt::Value::Compound(m) => m.get("facing").cloned(),
                _ => None,
            })
        };
        assert_eq!(facing(15), Some(fastnbt::Value::String("east".into())));
        assert_eq!(facing(9), Some(fastnbt::Value::String("west".into())));
        // The sidewalks behind take that level right up to the houses.
        for x in 16..=20 {
            assert_eq!(
                e.get_block_absolute(x, 1, 5),
                Some(LIGHT_GRAY_CONCRETE_POWDER),
                "x={x}"
            );
        }
        assert_eq!(
            e.get_block_absolute(21, 1, 5),
            Some(LIGHT_GRAY_CONCRETE_POWDER)
        );
        for x in 2..=8 {
            assert_eq!(
                e.get_block_absolute(x, 1, 5),
                Some(LIGHT_GRAY_CONCRETE_POWDER),
                "x={x}"
            );
            assert_eq!(e.get_block_absolute(x, 2, 5), None, "x={x}");
        }
        // Nothing the map placed is lowered: the barrel keeps its square of sidewalk.
        assert_eq!(
            e.get_block_absolute(5, 2, 40),
            Some(LIGHT_GRAY_CONCRETE_POWDER)
        );
        assert_eq!(e.get_block_absolute(5, 3, 40), Some(BARREL));
    }

    #[test]
    fn driveways_and_lots_meet_a_sunk_street_by_a_ramp_and_stay_open_after_a_merge() {
        use crate::floodfill_cache::CoordinateBitmap;
        let bbox = XZBBox::rect_from_min_max(0, 0, 63, 63).unwrap();
        let mut editor = street_editor(&bbox);
        let mut sunk = CoordinateBitmap::new(&bbox);
        let mut sealed = CoordinateBitmap::new(&bbox);
        let mut lanes = CoordinateBitmap::new(&bbox);
        // Street x 10..=14 sunk from 1 to 0; east of it a level road at 1 (z < 10), a car park
        // in road asphalt at 1 (z 10..=13), a lot two too high (z 20..=29), paving elsewhere.
        let east = |z: i32| match z {
            0..=9 => (GRAY_CONCRETE_POWDER, 1),
            10..=13 => (CYAN_TERRACOTTA, 1),
            20..=29 => (GRAY_CONCRETE, 3),
            // Lanes in setts and in cobbles, then a parking row in setts.
            30..=32 | 36..=38 => (COBBLED_DEEPSLATE, 1),
            33..=35 => (COBBLESTONE, 1),
            _ => (LIGHT_GRAY_CONCRETE_POWDER, 1),
        };
        for x in 0..64 {
            for z in 0..64 {
                let (block, y) = if (10..=14).contains(&x) {
                    sunk.set(x, z);
                    editor.register_road_surface_y(x, z, 0);
                    (GRAY_CONCRETE_POWDER, 0)
                } else if x > 14 {
                    if !(14..20).contains(&z) {
                        sealed.set(x, z);
                    }
                    if z < 10 || (30..=38).contains(&z) {
                        editor.register_road_surface_y(x, z, 1);
                        if z < 36 {
                            lanes.set(x, z);
                        } else {
                            editor.register_sett_row(x, z);
                        }
                    }
                    east(z)
                } else {
                    (LIGHT_GRAY_CONCRETE_POWDER, 1)
                };
                editor.set_block_absolute(block, x, y, z, None, None);
            }
        }
        editor.set_sunk_streets(std::sync::Arc::new(sunk));
        editor.set_sealed_surface(std::sync::Arc::new(sealed));
        editor.set_carriageway(std::sync::Arc::new(lanes));
        for x in 0..64 {
            for z in 0..64 {
                let y = if x > 14 { east(z).1 } else { 1 };
                street_step(&mut editor, x, y, z, true, &|_, _, _| true);
            }
        }
        assert_eq!(
            editor.get_block_absolute(15, 1, 5),
            Some(POLISHED_DEEPSLATE_SLAB)
        );
        assert_eq!(editor.get_block_absolute(15, 1, 12), Some(STONE_BLOCK_SLAB));
        assert_eq!(editor.get_block_absolute(15, 1, 25), Some(STONE_BLOCK_SLAB));
        assert_eq!(editor.get_block_absolute(15, 1, 40), Some(STONE_STAIRS));
        let setts = Some(COBBLED_DEEPSLATE_SLAB);
        assert_eq!(editor.get_block_absolute(15, 1, 31), setts);
        assert_eq!(editor.get_block_absolute(15, 1, 34), Some(COBBLESTONE_SLAB));
        assert_eq!(editor.get_block_absolute(15, 1, 37), setts);
        for x in 16..=20 {
            assert_eq!(
                editor.get_block_absolute(x, 1, 25),
                Some(GRAY_CONCRETE),
                "x={x}"
            );
            assert_eq!(editor.get_block_absolute(x, 2, 25), None, "x={x}");
        }
        // The emptied cells stay empty when a neighbouring tile's halo is merged in.
        let mut halo = street_editor(&bbox).into_world();
        halo.set_block_with_properties(17, 3, 25, BlockWithProperties::new(GRAY_CONCRETE, None));
        let mut main = crate::world_editor::common::WorldToModify::default();
        main.merge(editor.into_world(), 0, 0, 63, 63);
        main.merge(halo, 64, 0, 127, 63);
        assert!(main.get_block(17, 3, 25).is_none_or(|b| b == AIR));
        assert_eq!(main.get_block(17, 1, 25), Some(GRAY_CONCRETE));
    }

    #[test]
    fn a_town_sidewalk_high_above_a_level_road_comes_down_to_one_curb_step() {
        use crate::floodfill_cache::CoordinateBitmap;
        let bbox = XZBBox::rect_from_min_max(0, 0, 63, 63).unwrap();
        let build = |lowered: bool, road: Block| {
            let mut editor = street_editor(&bbox);
            let mut sealed = CoordinateBitmap::new(&bbox);
            // A level road x 10..=14 at 0; uphill (x > 14) the sidewalk lies at 2, downhill
            // (x < 10) at 0.
            for x in 0..64 {
                for z in 0..64 {
                    let (block, y) = match x {
                        10..=14 => {
                            sealed.set(x, z);
                            editor.register_road_surface_y(x, z, 0);
                            (road, 0)
                        }
                        15.. => (LIGHT_GRAY_CONCRETE_POWDER, 2),
                        _ => (LIGHT_GRAY_CONCRETE_POWDER, 0),
                    };
                    editor.set_block_absolute(block, x, y, z, None, None);
                }
            }
            // Cobbles stand for a street with parking rows at both kerbs, off its lanes.
            let mut lanes = CoordinateBitmap::new(&bbox);
            for z in 0..64 {
                for x in 10..=14 {
                    if road == COBBLESTONE && (x == 10 || x == 14) {
                        editor.register_sett_row(x, z);
                    } else {
                        lanes.set(x, z);
                    }
                }
            }
            editor.set_carriageway(std::sync::Arc::new(lanes));
            editor.set_sealed_surface(std::sync::Arc::new(sealed));
            if lowered {
                editor.set_sunk_streets(std::sync::Arc::new(CoordinateBitmap::new(&bbox)));
            }
            for x in 0..64 {
                for z in 0..64 {
                    let y = if x > 14 { 2 } else { 0 };
                    street_step(&mut editor, x, y, z, true, &|_, _, _| true);
                }
            }
            editor
        };
        for street in [COBBLED_DEEPSLATE, COBBLESTONE] {
            let setts = build(true, street);
            assert_eq!(setts.get_block_absolute(15, 1, 5), Some(STONE_STAIRS));
            assert_eq!(setts.get_block_absolute(18, 2, 5), None);
            assert_eq!(setts.get_block_absolute(12, 0, 5), Some(street));
        }
        let e = build(true, GRAY_CONCRETE_POWDER);
        assert_eq!(e.get_block_absolute(15, 1, 5), Some(STONE_STAIRS));
        assert_eq!(e.get_block_absolute(15, 2, 5), None);
        for x in 16..=22 {
            assert_eq!(
                e.get_block_absolute(x, 1, 5),
                Some(LIGHT_GRAY_CONCRETE_POWDER),
                "x={x}"
            );
            assert_eq!(e.get_block_absolute(x, 2, 5), None, "x={x}");
        }
        // The flush side keeps its level.
        assert_eq!(
            e.get_block_absolute(9, 0, 5),
            Some(LIGHT_GRAY_CONCRETE_POWDER)
        );
        assert_eq!(e.get_block_absolute(9, 1, 5), None);
        // Without lowered streets nothing moves.
        let off = build(false, GRAY_CONCRETE_POWDER);
        assert_eq!(
            off.get_block_absolute(15, 2, 5),
            Some(LIGHT_GRAY_CONCRETE_POWDER)
        );
    }

    #[test]
    fn a_lawn_between_keeps_the_ground_beyond_it_at_its_own_level() {
        let bbox = XZBBox::rect_from_min_max(0, 0, 63, 63).unwrap();
        let mut e = sunk_street_world(&bbox);
        // West of the street, x 5 is a strip of lawn, not sidewalk.
        for x in 0..64 {
            for z in 0..64 {
                street_step(&mut e, x, sidewalk_y(x), z, x != 5, &|_, a, _| a != 5);
            }
        }
        for x in 6..=8 {
            assert_eq!(e.get_block_absolute(x, 2, 5), None, "x={x}");
        }
        for x in 2..=4 {
            assert_eq!(
                e.get_block_absolute(x, 2, 5),
                Some(LIGHT_GRAY_CONCRETE_POWDER),
                "x={x}"
            );
        }
    }

    #[test]
    fn a_car_park_behind_the_sidewalk_keeps_its_level_and_a_path_in_asphalt_follows() {
        use crate::floodfill_cache::CoordinateBitmap;
        let bbox = XZBBox::rect_from_min_max(0, 0, 63, 63).unwrap();
        let mut e = sunk_street_world(&bbox);
        // West of the street at z 5, x 2..=6 is a car park in the road's asphalt; at z 6 a
        // mapped path laid in asphalt, at z 7 a pedestrian street, which records its level.
        let mut paths = CoordinateBitmap::new(&bbox);
        let mut sealed = CoordinateBitmap::new(&bbox);
        for x in 2..=6 {
            e.set_block_absolute(GRAY_CONCRETE_POWDER, x, 2, 5, None, Some(&[]));
            e.set_block_absolute(GRAY_CONCRETE, x, 2, 6, None, Some(&[]));
            e.set_block_absolute(GRAY_CONCRETE, x, 2, 7, None, Some(&[]));
            e.register_road_surface_y(x, 7, 2);
            sealed.set(x, 5);
            paths.set(x, 6);
        }
        e.set_mapped_paths(std::sync::Arc::new(paths));
        e.set_sealed_surface(std::sync::Arc::new(sealed));
        for x in 0..64 {
            for z in 0..64 {
                street_step(&mut e, x, sidewalk_y(x), z, true, &|_, _, _| true);
            }
        }
        for x in 2..=6 {
            assert_eq!(
                e.get_block_absolute(x, 2, 5),
                Some(GRAY_CONCRETE_POWDER),
                "x={x}"
            );
            assert_eq!(e.get_block_absolute(x, 2, 6), None, "x={x}");
            assert_eq!(e.get_block_absolute(x, 2, 7), None, "x={x}");
        }
        for x in 7..=8 {
            assert_eq!(e.get_block_absolute(x, 2, 5), None, "x={x}");
        }
    }

    #[test]
    fn a_curb_where_the_street_climbs_stands_one_step_over_the_lower_side() {
        use crate::floodfill_cache::CoordinateBitmap;
        let bbox = XZBBox::rect_from_min_max(0, 0, 63, 63).unwrap();
        // A street sunk to 0 along x 10..=14 to z 9, then a block higher on x 10..=13; beside
        // the upper part a sidewalk, or a level road's mouth, at 2.
        let build = |road: bool| {
            let mut editor = street_editor(&bbox);
            let mut sunk = CoordinateBitmap::new(&bbox);
            let mut lanes = CoordinateBitmap::new(&bbox);
            for x in 0..64 {
                for z in 0..64 {
                    let street = if z < 10 {
                        (10..=14).contains(&x)
                    } else {
                        (10..=13).contains(&x)
                    };
                    let y = if street { i32::from(z >= 10) } else { 2 };
                    let level_road = road && !street && x > 13;
                    if street || level_road {
                        editor.register_road_surface_y(x, z, y);
                    }
                    if street {
                        sunk.set(x, z);
                    }
                    if level_road {
                        lanes.set(x, z);
                    }
                    let block = if street || level_road {
                        GRAY_CONCRETE_POWDER
                    } else {
                        LIGHT_GRAY_CONCRETE_POWDER
                    };
                    editor.set_block_absolute(block, x, y, z, None, None);
                }
            }
            editor.set_sealed_surface(std::sync::Arc::new(lanes.clone()));
            editor.set_carriageway(std::sync::Arc::new(lanes));
            editor.set_sunk_streets(std::sync::Arc::new(sunk));
            street_step(&mut editor, 14, 2, 10, true, &|_, _, _| true);
            editor
        };
        let e = build(false);
        assert_eq!(e.get_block_absolute(14, 1, 10), Some(STONE_STAIRS));
        assert_eq!(e.get_block_absolute(14, 2, 10), None);
        // A level road keeps its height there and drops to its slab.
        let e = build(true);
        assert_eq!(
            e.get_block_absolute(14, 2, 10),
            Some(POLISHED_DEEPSLATE_SLAB)
        );
    }

    #[test]
    fn a_road_near_a_sunk_street_keeps_its_height() {
        use crate::floodfill_cache::CoordinateBitmap;
        let bbox = XZBBox::rect_from_min_max(0, 0, 63, 63).unwrap();
        let mut e = sunk_street_world(&bbox);
        // A lane at x 17, z 50 beside the east sidewalk, which comes up to the curb's level.
        let mut lanes = CoordinateBitmap::new(&bbox);
        lanes.set(17, 50);
        e.set_carriageway(std::sync::Arc::new(lanes));
        assert_eq!(street_step(&mut e, 17, 0, 50, true, &|_, _, _| true), 0);
        assert_eq!(street_step(&mut e, 17, 0, 51, true, &|_, _, _| true), 1);
    }

    #[test]
    fn a_gap_left_inside_a_junction_takes_the_lowest_street() {
        use crate::floodfill_cache::CoordinateBitmap;
        let bbox = XZBBox::rect_from_min_max(0, 0, 63, 63).unwrap();
        let mut editor = street_editor(&bbox);
        let mut sunk = CoordinateBitmap::new(&bbox);
        // A junction x 10..=20, z 10..=20 sunk to 0, the west half one higher on the hill, and
        // one cell no stamp reached, paved at the ground's level 2.
        for x in 10..=20 {
            for z in 10..=20 {
                if (x, z) == (15, 15) {
                    editor.set_block_absolute(LIGHT_GRAY_CONCRETE_POWDER, x, 2, z, None, None);
                    continue;
                }
                let y = i32::from(x < 15);
                sunk.set(x, z);
                editor.register_road_surface_y(x, z, y);
                editor.set_block_absolute(GRAY_CONCRETE_POWDER, x, y, z, None, None);
            }
        }
        editor.set_sunk_streets(std::sync::Arc::new(sunk));
        street_step(&mut editor, 15, 2, 15, false, &|_, _, _| true);
        assert_eq!(
            editor.get_block_absolute(15, 0, 15),
            Some(GRAY_CONCRETE_POWDER)
        );
        assert_eq!(editor.get_block_absolute(15, 1, 15), None);
        assert_eq!(editor.get_block_absolute(15, 2, 15), None);
    }

    #[test]
    fn curb_corners_take_the_game_own_shapes() {
        let props = |b: BlockWithProperties| format!("{:?}", b.properties);
        // Street to the north and east: the tall quarter is south-west.
        let outer = outer_curb(&[0, 2]).unwrap();
        assert!(props(outer.clone()).contains("south") && props(outer).contains("outer_right"));
        // Only the north-east diagonal is street: the low quarter points there.
        let inner = inner_curb(1, -1);
        assert!(props(inner.clone()).contains("south") && props(inner).contains("inner_right"));
        // A strip between two lanes stays a full block.
        assert!(outer_curb(&[0, 1]).is_none());
    }

    #[test]
    fn a_kerb_slab_runs_the_straight_edge_and_turns_the_corner_but_not_a_diagonal() {
        let bbox = XZBBox::rect_from_min_max(0, 0, 63, 63).unwrap();
        let mut editor = street_editor(&bbox);
        // A street along z (x 10..=14) meeting one along x (z 40..=44); pavement in the corner.
        for x in 0..64 {
            for z in 0..64 {
                let road = (10..=14).contains(&x) || (40..=44).contains(&z);
                let block = if road {
                    GRAY_CONCRETE_POWDER
                } else {
                    LIGHT_GRAY_CONCRETE_POWDER
                };
                editor.set_block_absolute(block, x, 0, z, None, None);
            }
        }
        for z in 2..39 {
            assert!(kerb_slab(&editor, 15, 0, z), "straight kerb at z={z}");
        }
        assert!(
            kerb_slab(&editor, 15, 39, 39) || kerb_slab(&editor, 15, 0, 39),
            "corner"
        );
        assert!(!kerb_slab(&editor, 20, 0, 20), "inside the pavement");
        // A zebra's paint does not cut the kerb.
        editor.set_block_absolute(
            WHITE_CONCRETE,
            14,
            0,
            20,
            Some(&[GRAY_CONCRETE_POWDER]),
            None,
        );
        assert!(kerb_slab(&editor, 15, 0, 20));
        // The row behind the kerb stays flat.
        assert!(!kerb_slab(&editor, 16, 0, 20));

        // A diagonal edge, one step per block, has no straight stretch to follow.
        let mut editor = street_editor(&bbox);
        for x in 0..64 {
            for z in 0..64 {
                let block = if x > z {
                    GRAY_CONCRETE_POWDER
                } else {
                    LIGHT_GRAY_CONCRETE_POWDER
                };
                editor.set_block_absolute(block, x, 0, z, None, None);
            }
        }
        for d in 5..55 {
            assert!(!kerb_slab(&editor, d, 0, d), "diagonal at {d}");
        }
    }

    #[test]
    fn pavements_are_stone_flags_in_europe_and_mixed_concrete_elsewhere() {
        let cells = (0..60).flat_map(|x| (0..60).map(move |z| (x, z)));
        assert!(cells
            .clone()
            .all(|(x, z)| pavement_block_with(false, x, z) == SMOOTH_STONE));
        let count = |b: Block| {
            cells
                .clone()
                .filter(|&(x, z)| pavement_block_with(true, x, z) == b)
                .count()
        };
        let (concrete, andesite) = (count(LIGHT_GRAY_CONCRETE_POWDER), count(ANDESITE));
        assert!(concrete > 1200 && andesite > 1000, "{concrete} {andesite}");
        assert!(count(SMOOTH_STONE) > 0 && count(STONE) == 0);
    }

    #[test]
    fn only_a_closed_stand_counts_as_one() {
        // One 5-block crown on a lawn, and a closed stand to its east.
        let side = 128usize;
        let mut grid = vec![0u8; side * side];
        for z in 0..side {
            for x in 0..side {
                let lone = (18..23).contains(&x) && (18..23).contains(&z);
                if lone || x >= 64 {
                    grid[z * side + x] = 15;
                }
            }
        }
        let ground =
            Ground::new_flat_canopy_test(CanopyData::from_grid(grid, side, side), side, side);
        assert!(!in_closed_stand(&ground, XZPoint::new(20, 20)));
        assert!(in_closed_stand(&ground, XZPoint::new(90, 40)));
        // The stand's edge row still has crowns on three sides.
        assert!(in_closed_stand(&ground, XZPoint::new(64, 40)));
        assert!(!in_closed_stand(&ground, XZPoint::new(40, 40)));
    }

    fn garden_editor<'a>(bbox: &'a XZBBox, sealed: &[(i32, i32)]) -> WorldEditor<'a> {
        use crate::coordinate_system::geographic::LLBBox;
        let llbbox = LLBBox::new(48.0, 11.0, 48.01, 11.01).unwrap();
        let mut editor = WorldEditor::new(std::env::temp_dir(), bbox, llbbox);
        let mut mask = crate::floodfill_cache::CoordinateBitmap::new(bbox);
        for &(x, z) in sealed {
            mask.set(x, z);
        }
        editor.set_sealed_surface(std::sync::Arc::new(mask));
        editor
    }

    /// Shares the commercial land of `elements` and the streets among the sealed cells.
    fn with_garden_land(
        editor: &mut WorldEditor,
        bbox: &XZBBox,
        elements: &[crate::osm_parser::ProcessedElement],
        streets: &[(i32, i32)],
    ) {
        let mut street_mask = crate::floodfill_cache::CoordinateBitmap::new(bbox);
        for &(x, z) in streets {
            street_mask.set(x, z);
        }
        let (grounds, residential) =
            crate::element_processing::landuse::garden_areas(elements, bbox);
        editor.set_garden_land(std::sync::Arc::new(crate::world_editor::GardenLand {
            grounds,
            residential,
            streets: street_mask,
        }));
    }

    fn landuse_way(
        id: u64,
        value: &str,
        (x0, z0): (i32, i32),
        (x1, z1): (i32, i32),
    ) -> crate::osm_parser::ProcessedWay {
        let node = |i: u64, x: i32, z: i32| crate::osm_parser::ProcessedNode {
            id: id * 10 + i,
            tags: Default::default(),
            x,
            z,
        };
        crate::osm_parser::ProcessedWay {
            id,
            nodes: vec![
                node(0, x0, z0),
                node(1, x1, z0),
                node(2, x1, z1),
                node(3, x0, z1),
                node(0, x0, z0),
            ],
            tags: std::collections::HashMap::from([("landuse".to_string(), value.to_string())]),
        }
    }

    #[test]
    fn gardens_lie_behind_houses_away_from_paving() {
        use crate::osm_parser::ProcessedElement;
        use crate::world_editor::GroundMark;
        let bbox = XZBBox::rect_from_min_max(0, 0, 63, 63).unwrap();
        // A street along z = 0..=1, a footway down x = 15, a house at x 4..12, z 6..12.
        let street: Vec<(i32, i32)> = (0..64).flat_map(|x| [(x, 0), (x, 1)]).collect();
        let footway: Vec<(i32, i32)> = (0..64).map(|z| (15, z)).collect();
        let sealed: Vec<(i32, i32)> = street.iter().chain(&footway).copied().collect();
        let mut footprints = crate::floodfill_cache::CoordinateBitmap::new(&bbox);
        let mut editor = garden_editor(&bbox, &sealed);
        with_garden_land(&mut editor, &bbox, &[], &street);
        let reach = GardenReach::at(1.0);
        assert!(
            garden_columns(&editor, &footprints, reach, 0, 0).is_none(),
            "no house, no garden"
        );
        for x in 4..12 {
            for z in 6..12 {
                editor.mark_ground(GroundMark::Dwelling, x, z);
                footprints.set(x, z);
            }
        }
        let g = garden_columns(&editor, &footprints, reach, 0, 0).expect("a garden");
        let at = |x: i32, z: i32| g[(z * 16 + x) as usize];
        assert!(at(8, 14), "behind the house");
        assert!(!at(8, 8), "inside the house");
        assert!(!at(8, 3) && !at(13, 4), "three metres from the street");
        assert!(at(13, 5), "four blocks from the street");
        // A footway keeps only a step of paving beside it, so a front garden reaches it.
        assert!(!at(14, 8) && at(13, 8), "one block from the footway");
        // A tower among the houses makes it a city block, paved as before.
        editor.mark_ground(GroundMark::Tall, 6, 14);
        assert!(garden_columns(&editor, &footprints, reach, 0, 0).is_none());
        // So does commercial land, where it lies. It leaves its ground to the land cover
        // and is never placed, so it comes from the element list.
        let mut editor = garden_editor(&bbox, &sealed);
        let land = [
            ProcessedElement::Way(landuse_way(1, "commercial", (0, 12), (7, 15))),
            ProcessedElement::Way(landuse_way(2, "residential", (8, 12), (14, 15))),
        ];
        with_garden_land(&mut editor, &bbox, &land, &street);
        for x in 4..12 {
            for z in 6..12 {
                editor.mark_ground(GroundMark::Dwelling, x, z);
            }
        }
        let g = garden_columns(&editor, &footprints, reach, 0, 0).expect("a garden");
        assert!(!g[14 * 16 + 4] && g[14 * 16 + 9]);
        // Retail land the same.
        let mut editor = garden_editor(&bbox, &sealed);
        let land = [ProcessedElement::Way(landuse_way(
            3,
            "retail",
            (0, 12),
            (7, 15),
        ))];
        with_garden_land(&mut editor, &bbox, &land, &street);
        for x in 4..12 {
            for z in 6..12 {
                editor.mark_ground(GroundMark::Dwelling, x, z);
            }
        }
        let g = garden_columns(&editor, &footprints, reach, 0, 0).expect("a garden");
        assert!(!g[14 * 16 + 4] && g[14 * 16 + 9]);
    }

    /// School grounds stay paved round a dwelling, but a house mapped there, a
    /// caretaker's or a rectory, keeps its garden; ground away from it stays paved.
    #[test]
    fn a_house_in_school_grounds_keeps_its_garden() {
        use crate::osm_parser::ProcessedElement;
        use crate::world_editor::GroundMark;
        let bbox = XZBBox::rect_from_min_max(0, 0, 127, 127).unwrap();
        let mut footprints = crate::floodfill_cache::CoordinateBitmap::new(&bbox);
        let school = [ProcessedElement::Way(landuse_way(
            1,
            "education",
            (0, 0),
            (127, 127),
        ))];
        let reach = GardenReach::at(1.0);
        let garden = |house: bool, footprints: &crate::floodfill_cache::CoordinateBitmap| {
            let mut editor = garden_editor(&bbox, &[]);
            with_garden_land(&mut editor, &bbox, &school, &[]);
            for x in 4..12 {
                for z in 6..12 {
                    editor.mark_ground(GroundMark::Dwelling, x, z);
                    if house {
                        editor.mark_ground(GroundMark::House, x, z);
                    }
                }
            }
            let near = garden_columns(&editor, footprints, reach, 0, 0);
            let far = garden_columns(&editor, footprints, reach, 4, 4);
            (near, far)
        };
        for x in 4..12 {
            for z in 6..12 {
                footprints.set(x, z);
            }
        }
        let (near, _) = garden(false, &footprints);
        assert!(near.is_none(), "a plain dwelling's grounds stay paved");
        let (near, far) = garden(true, &footprints);
        let near = near.expect("the house keeps its garden");
        assert!(near[14 * 16 + 8], "behind the house");
        assert!(far.is_none(), "school ground away from it stays paved");
    }

    /// The reaches are lengths, so they follow the scale at any scale, and the dwelling
    /// reach stays inside the halo a One World piece builds past its seam.
    #[test]
    fn garden_reach_follows_the_scale() {
        let at = |scale| {
            let r = GardenReach::at(scale);
            (r.cells, r.street, r.path, r.wall)
        };
        assert_eq!(at(1.0), (3, 3, 1, 1));
        assert_eq!(at(0.5), (2, 2, 1, 1));
        assert_eq!(at(0.25), (1, 1, 0, 1));
        assert_eq!(at(2.0), (6, 6, 2, 2));
        assert_eq!(at(4.0), (7, 12, 4, 4));
        for scale in [0.1, 0.5, 1.0, 2.0, 3.0, 4.0, 5.0, 10.0] {
            let r = GardenReach::at(scale);
            let farthest = (r.cells + 1) * crate::floodfill_cache::CoarseMask::CELL - 1;
            assert!(farthest < crate::one_world::PIECE_HALO_BLOCKS, "{scale}");
        }
        // A garden lies as far from the street, in metres, at every scale.
        let bbox = XZBBox::rect_from_min_max(0, 0, 63, 63).unwrap();
        let street: Vec<(i32, i32)> = (0..64).map(|x| (x, 0)).collect();
        let footprints = crate::floodfill_cache::CoordinateBitmap::new(&bbox);
        let mut editor = garden_editor(&bbox, &street);
        with_garden_land(&mut editor, &bbox, &[], &street);
        editor.mark_ground(crate::world_editor::GroundMark::Dwelling, 8, 8);
        for (scale, last_paved) in [(0.5, 2), (1.0, 3), (2.0, 6), (4.0, 12)] {
            let g = garden_columns(&editor, &footprints, GardenReach::at(scale), 0, 0).unwrap();
            let first = last_paved + 1;
            assert!(!g[last_paved * 16 + 8] && g[first * 16 + 8], "{scale}");
        }
    }

    /// Two pieces of a One World meet at x = 512, each building 32 blocks past it and
    /// knowing only the buildings that reach into what it builds. Where both build, they
    /// decide every garden alike, at any scale, so trees rooted there agree too.
    #[test]
    fn pieces_agree_on_the_gardens_either_side_of_a_seam() {
        use crate::world_editor::GroundMark;
        let halo = crate::one_world::PIECE_HALO_BLOCKS;
        let west = XZBBox::rect_from_min_max(-halo, 0, 511 + halo, 63).unwrap();
        let east = XZBBox::rect_from_min_max(512 - halo, 0, 1023 + halo, 63).unwrap();
        let whole = XZBBox::rect_from_min_max(-halo, 0, 1023 + halo, 63).unwrap();
        // Houses and a tower on both sides, some in a halo, some just past one.
        let houses = [
            (440, 20),
            (470, 30),
            (500, 10),
            (508, 40),
            (520, 20),
            (530, 44),
            (548, 12),
            (575, 30),
        ];
        let towers = [(489, 50), (546, 50)];
        let mut footprints = crate::floodfill_cache::CoordinateBitmap::new(&whole);
        let street: Vec<(i32, i32)> = (-halo..1023 + halo).map(|x| (x, 0)).collect();
        // Each piece marks only the cells inside what it builds.
        fn piece<'a>(
            bbox: &'a XZBBox,
            street: &[(i32, i32)],
            marks: &[(GroundMark, (i32, i32))],
        ) -> WorldEditor<'a> {
            let mut editor = garden_editor(bbox, street);
            for &(kind, (bx, bz)) in marks {
                for x in bx..bx + 6 {
                    for z in bz..bz + 6 {
                        editor.mark_ground(kind, x, z);
                    }
                }
            }
            editor
        }
        let marks: Vec<(GroundMark, (i32, i32))> = houses
            .iter()
            .map(|&h| (GroundMark::Dwelling, h))
            .chain(towers.iter().map(|&t| (GroundMark::Tall, t)))
            .collect();
        for &(hx, hz) in houses.iter().chain(&towers) {
            for x in hx..hx + 6 {
                for z in hz..hz + 6 {
                    footprints.set(x, z);
                }
            }
        }
        let (w, e) = (piece(&west, &street, &marks), piece(&east, &street, &marks));
        for scale in [0.5, 1.0, 2.0, 4.0] {
            let reach = GardenReach::at(scale);
            for chunk_x in (512 - halo) / 16..(512 + halo) / 16 {
                for chunk_z in 0..4 {
                    assert_eq!(
                        garden_columns(&w, &footprints, reach, chunk_x, chunk_z),
                        garden_columns(&e, &footprints, reach, chunk_x, chunk_z),
                        "chunk {chunk_x},{chunk_z} at scale {scale}"
                    );
                }
            }
        }
    }

    /// Garden plants and trees grow only where the garden was laid: a farmyard, a
    /// construction site or any mapped ground on built-up land keeps what it had.
    #[test]
    fn garden_plants_grow_only_where_the_garden_was_laid() {
        use crate::land_cover::{InlandWater, LandCoverData, LC_BUILT_UP};
        use crate::world_editor::GroundMark;
        use clap::Parser;
        const SIDE: usize = 64;
        let bbox = XZBBox::rect_from_min_max(0, 0, SIDE as i32 - 1, SIDE as i32 - 1).unwrap();
        let args = crate::args::Args::parse_from(["arnis", "--bbox", "1,2,3,4"].iter());
        let street: Vec<(i32, i32)> = (0..SIDE as i32).map(|x| (x, 0)).collect();
        // Plants on x 33.. (mapped farmyard) and on x 2..31 (open), counted with and
        // without the houses that make the open part a garden.
        let run = |houses: bool| {
            let lc = LandCoverData {
                grid: vec![vec![LC_BUILT_UP; SIDE]; SIDE],
                water_distance: vec![vec![0; SIDE]; SIDE],
                water_blend_cache: Default::default(),
                beach_tiles: Default::default(),
                inland_water: InlandWater::new(SIDE, SIDE),
                width: SIDE,
                height: SIDE,
                cells_per_meter: 1.0,
            };
            let ground =
                crate::ground::Ground::new_elevation_test(vec![vec![8.0; SIDE]; SIDE], SIDE, SIDE)
                    .with_land_cover_test(lc);
            let mut editor = garden_editor(&bbox, &street);
            with_garden_land(&mut editor, &bbox, &[], &street);
            editor.set_ground(std::sync::Arc::new(ground.clone()));
            let footprints = crate::floodfill_cache::CoordinateBitmap::new(&bbox);
            if houses {
                for x in 0..SIDE as i32 {
                    for z in 60..64 {
                        editor.mark_ground(GroundMark::Dwelling, x, z);
                    }
                }
                for x in 28..36 {
                    for z in 20..28 {
                        editor.mark_ground(GroundMark::Dwelling, x, z);
                    }
                }
            }
            for x in 33..SIDE as i32 {
                for z in 0..SIDE as i32 {
                    editor.set_block(COARSE_DIRT, x, 0, z, None, None);
                }
            }
            let empty = crate::floodfill_cache::CoordinateBitmap::new_empty();
            generate_ground_region(
                &mut editor,
                &ground,
                &args,
                &bbox,
                &footprints,
                &empty,
                &BridgeSurfaceMap::empty(),
                0,
                SIDE as i32 - 1,
                0,
                SIDE as i32 - 1,
                false,
            );
            let planted = |xs: std::ops::Range<i32>| {
                xs.flat_map(|x| (4..SIDE as i32).map(move |z| (x, z)))
                    .filter(|&(x, z)| {
                        let y = editor.get_ground_level(x, z);
                        editor.block_exists_absolute(x, y + 1, z)
                    })
                    .count()
            };
            (planted(33..SIDE as i32), planted(2..31))
        };
        let (mapped_before, open_before) = run(false);
        let (mapped_after, open_after) = run(true);
        assert_eq!(
            mapped_before, mapped_after,
            "the farmyard grows no garden plants"
        );
        assert!(open_after > open_before, "{open_before} -> {open_after}");
    }

    /// Water at the edge of a step is backed down to the lower ground like the land beside
    /// it, so no void shows in the face under it. On the flat it keeps its thin bed.
    #[test]
    fn water_over_a_step_leaves_no_gap_under_it() {
        use crate::land_cover::{InlandWater, LandCoverData, LC_GRASSLAND, LC_WATER};
        use clap::Parser;
        const SIDE: usize = 64;
        const EDGE: i32 = 32;
        let last = SIDE as i32 - 1;
        let bbox = XZBBox::rect_from_min_max(0, 0, last, last).unwrap();
        let args = crate::args::Args::parse_from(["arnis", "--bbox", "1,2,3,4"].iter());
        let wet = 24..40;
        // A mapped stream down a cliff, and land-cover water over a step too low for rock.
        for (mapped, top) in [(true, 50), (false, 14)] {
            let foot = 10;
            let level = |z: i32| if z < EDGE { top } else { foot };
            let water = |x: usize| !mapped && wet.contains(&(x as i32));
            let ground = crate::ground::Ground::new_elevation_test(
                (0..SIDE as i32)
                    .map(|z| vec![level(z) as f32; SIDE])
                    .collect(),
                SIDE,
                SIDE,
            )
            .with_land_cover_test(LandCoverData {
                grid: vec![
                    (0..SIDE)
                        .map(|x| if water(x) { LC_WATER } else { LC_GRASSLAND })
                        .collect();
                    SIDE
                ],
                water_distance: vec![(0..SIDE).map(|x| u8::from(water(x))).collect(); SIDE],
                water_blend_cache: Default::default(),
                beach_tiles: Default::default(),
                inland_water: InlandWater::new(SIDE, SIDE),
                width: SIDE,
                height: SIDE,
                cells_per_meter: 1.0,
            });
            let mut editor = garden_editor(&bbox, &[]);
            editor.set_ground(std::sync::Arc::new(ground.clone()));
            if mapped {
                for x in wet.clone() {
                    for z in 0..=last {
                        editor.set_block_absolute(WATER, x, level(z), z, None, None);
                    }
                }
            }
            let empty = crate::floodfill_cache::CoordinateBitmap::new_empty();
            generate_ground_region(
                &mut editor,
                &ground,
                &args,
                &bbox,
                &empty,
                &empty,
                &BridgeSurfaceMap::empty(),
                0,
                last,
                0,
                last,
                false,
            );
            let is_water = |x: i32, y: i32, z: i32| {
                editor.check_for_block_absolute(x, y, z, Some(&[WATER]), None)
            };
            for x in 0..=last {
                assert_eq!(
                    is_water(x, top, EDGE - 1),
                    wet.contains(&x),
                    "mapped {mapped}, x={x}"
                );
                for y in foot..top {
                    assert!(
                        editor.block_exists_absolute(x, y, EDGE - 1),
                        "mapped {mapped}: a gap at x={x}, y={y}"
                    );
                }
            }
            for x in wet.clone() {
                assert!(is_water(x, top, 8), "mapped {mapped}, x={x}");
                assert!(!is_water(x, top - 1, 8), "mapped {mapped}, x={x}");
                assert!(
                    editor.block_exists_absolute(x, top - 2, 8)
                        && !editor.block_exists_absolute(x, top - 3, 8),
                    "mapped {mapped}: the flat at x={x} keeps a two-block bed"
                );
            }
        }
    }

    #[test]
    fn the_uphill_side_of_a_fountain_keeps_a_single_water_surface() {
        use crate::floodfill_cache::CoordinateBitmap;
        use clap::Parser;
        let bbox = XZBBox::rect_from_min_max(0, 0, 63, 63).unwrap();
        let args = Args::parse_from(["arnis", "--bbox", "1,2,3,4"]);
        let ground = crate::ground::Ground::new_elevation_test(
            vec![(0..64).map(|x| if x >= 30 { 12.0 } else { 10.0 }).collect(); 64],
            64,
            64,
        );
        let mut editor = garden_editor(&bbox, &[]);
        editor.set_ground(std::sync::Arc::new(ground.clone()));
        let cells: Vec<_> = (10..35)
            .flat_map(|z| (10..50).map(move |x| (x, z)))
            .collect();
        let base = editor.get_ground_level(10, 12);
        assert_eq!(editor.get_ground_level(46, 12), base + 2);
        crate::structures::fountain::place_area(&mut editor, &Default::default(), &cells);
        let empty = CoordinateBitmap::new_empty();
        generate_ground_region(
            &mut editor,
            &ground,
            &args,
            &bbox,
            &empty,
            &empty,
            &BridgeSurfaceMap::empty(),
            0,
            63,
            0,
            63,
            false,
        );
        assert_eq!(
            editor.get_block_absolute(46, base - 1, 12),
            Some(SMOOTH_STONE)
        );
        assert_eq!(editor.get_block_absolute(46, base, 12), Some(WATER));
        for h in 1..=2 {
            assert!(!editor.block_exists_absolute(46, base + h, 12));
        }
    }

    #[test]
    fn setts_and_mapped_scree_hold_on_a_slope() {
        use crate::floodfill_cache::CoordinateBitmap;
        use crate::world_editor::GroundMark;
        use clap::Parser;
        const SIDE: usize = 64;
        let last = SIDE as i32 - 1;
        let bbox = XZBBox::rect_from_min_max(0, 0, last, last).unwrap();
        let args = Args::parse_from(["arnis", "--bbox", "1,2,3,4"].iter());
        // A square at z 6..=10, not under the road mask, streets at z 20..=24 with a plant left
        // on them, scree at z 40..=59, over ground rising `rise` a block.
        let lay = |rise: f32, street: Block| {
            let ground = crate::ground::Ground::new_elevation_test(
                vec![(0..SIDE).map(|x| x as f32 * rise).collect(); SIDE],
                SIDE,
                SIDE,
            );
            let mut editor = garden_editor(&bbox, &[]);
            editor.set_ground(std::sync::Arc::new(ground.clone()));
            let mut road = CoordinateBitmap::new(&bbox);
            for x in 0..=last {
                for z in 20..=24 {
                    editor.set_block(street, x, 0, z, None, None);
                    road.set(x, z);
                }
                for z in 6..=10 {
                    editor.set_block(street, x, 0, z, None, None);
                    editor.register_pedestrian(x, z);
                }
                editor.set_block(crate::block_definitions::GRASS, x, 1, 22, None, None);
                for z in 40..=59 {
                    editor.set_block(GRAVEL, x, 0, z, None, None);
                    editor.mark_ground(GroundMark::Scree, x, z);
                }
                editor.set_block(COBBLESTONE, x, 0, 30, None, None);
                // A square the road mask and the walks know nothing of.
                editor.set_block(STONE_BRICKS, x, 0, 34, None, None);
            }
            editor.set_sealed_surface(std::sync::Arc::new(road));
            let empty = CoordinateBitmap::new_empty();
            generate_ground_region(
                &mut editor,
                &ground,
                &args,
                &bbox,
                &empty,
                &empty,
                &BridgeSurfaceMap::empty(),
                0,
                last,
                0,
                last,
                false,
            );
            let at = |z: i32, b: Block| editor.check_for_block(32, 0, z, Some(&[b]));
            let plants = Some(crate::ground_decoration::LOOSE_PLANTS);
            assert!(
                !editor.check_for_block(32, 1, 22, plants),
                "a plant stays on the street"
            );
            (
                at(22, street) && at(8, street) && at(34, STONE_BRICKS),
                at(30, COBBLESTONE),
                at(50, GRAVEL),
            )
        };
        for street in [COBBLED_DEEPSLATE, STONE_BRICKS, COBBLESTONE, ANDESITE] {
            let (street, loose, scree) = lay(1.0, street);
            assert!(street, "the street and the square stay on a cliff");
            assert!(!loose && !scree, "loose stone turns to rock on a cliff");
        }
        for street in [COBBLED_DEEPSLATE, STONE_BRICKS, COBBLESTONE] {
            lay(0.0, street);
        }
        assert!(
            lay(0.69, COBBLED_DEEPSLATE).2,
            "scree holds at its angle of repose"
        );
    }

    #[test]
    fn a_kerb_runs_along_setts_only_where_they_are_a_street() {
        let bbox = XZBBox::rect_from_min_max(0, 0, 63, 63).unwrap();
        let mut editor = street_editor(&bbox);
        let mut lanes = crate::floodfill_cache::CoordinateBitmap::new(&bbox);
        for z in 0..64 {
            for x in 0..64 {
                let setts = (10..=14).contains(&x) || (40..=44).contains(&x);
                let block = if setts { COBBLESTONE } else { SMOOTH_STONE };
                editor.set_block_absolute(block, x, 0, z, None, None);
                if x < 20 && setts {
                    lanes.set(x, z);
                }
            }
        }
        editor.set_carriageway(std::sync::Arc::new(lanes));
        assert!(kerb_slab(&editor, 15, 0, 20));
        assert!(!kerb_slab(&editor, 45, 0, 20), "a paved square");
    }

    #[test]
    fn mapped_woods_stay_unmown_inside_parks() {
        use crate::world_editor::GroundMark;
        let bbox = XZBBox::rect_from_min_max(0, 0, 63, 63).unwrap();
        let mut editor = garden_editor(&bbox, &[]);
        assert!(!editor.is_lawn(4, 4));
        for x in 0..32 {
            for z in 0..32 {
                editor.mark_ground(GroundMark::Lawn, x, z);
            }
        }
        for x in 16..32 {
            for z in 0..32 {
                editor.mark_ground(GroundMark::Wild, x, z);
            }
        }
        assert!(editor.is_lawn(4, 4) && !editor.is_lawn(20, 4) && !editor.is_lawn(40, 4));
    }

    #[test]
    fn gardens_are_lawn_or_the_climate_ground() {
        use crate::climate::Climate;
        let mut lawn = 0;
        for x in 0..200 {
            for z in 0..200 {
                let (top, under) = garden_surface(x * 2, z * 2, Climate::Temperate, false);
                assert!(top == GRASS_BLOCK || top == COARSE_DIRT);
                assert_eq!(under, DIRT);
                lawn += i32::from(top == GRASS_BLOCK);
            }
        }
        assert!(lawn > 36_000, "{lawn} of 40000 lawn");
        // A desert garden is its own dry ground, as the climate lays it.
        let dry = garden_surface(10, 10, Climate::HotDesert, false);
        assert_eq!(
            Some(dry),
            Climate::HotDesert.surface_palette(land_cover::LC_GRASSLAND, 10, 10, false)
        );
    }

    #[test]
    fn forest_floors_lay_litter_by_kind() {
        let share = |kind: ForestFloor| {
            let mut litter = 0;
            for x in 0..300 {
                for z in 0..300 {
                    let (top, under) = forest_floor_surface(x * 3, z * 3, kind);
                    assert_eq!(under, DIRT);
                    litter += i32::from(top != GRASS_BLOCK);
                }
            }
            f64::from(litter) / 90_000.0
        };
        // Needles cover the most ground, broadleaf litter and dry woodland less.
        let (conifer, broadleaf, dry) = (
            share(ForestFloor::Conifer),
            share(ForestFloor::Broadleaf),
            share(ForestFloor::Dry),
        );
        assert!((conifer - 0.42).abs() < 0.06, "{conifer}");
        assert!((broadleaf - 0.25).abs() < 0.06, "{broadleaf}");
        assert!((dry - 0.28).abs() < 0.06, "{dry}");
    }

    #[test]
    fn ground_noise_keeps_shares_and_varies_patch_size() {
        let samples: Vec<f64> = (0..300)
            .flat_map(|x| (0..300).map(move |z| ground_noise(x * 3, z * 3, 9, 0xABCD)))
            .collect();
        for threshold in [0.1, 0.2, 0.5, 0.8] {
            let share =
                samples.iter().filter(|&&v| v < threshold).count() as f64 / samples.len() as f64;
            assert!(
                (share - threshold).abs() < 0.05,
                "{share} below {threshold}"
            );
        }
    }
    use crate::canopy::CanopyData;

    /// Share of trunk slots the verdict fills under a closed 20 m canopy.
    fn filled_share(scale: f64, pack: Option<&crate::trees::region::RegionLibrary>) -> f64 {
        let grid = CanopyData::from_grid(vec![20; 256 * 256], 256, 256);
        let ground = Ground::new_flat_canopy_test(grid, 256, 256);
        let (mut slots, mut trees) = (0u32, 0u32);
        for z in 0..250 {
            for x in 0..250 {
                if (x, z) == crate::trees::schematic::trunk_slot_s(x, z, 5) {
                    slots += 1;
                    trees += u32::from(canopy_verdict(&ground, x, z, 0, 0, 5, pack, scale).1);
                }
            }
        }
        f64::from(trees) / f64::from(slots)
    }

    #[test]
    fn procedural_and_micro_trees_keep_their_flat_rates() {
        // Procedural crowns of 25 columns fill every slot up to the cap, at any scale.
        for scale in [0.2, 1.0] {
            let share = filled_share(scale, None);
            assert!((0.8..0.9).contains(&share), "scale {scale}: {share}");
        }
        // Schematic micro trees assume 52 columns each.
        let src = crate::trees::tree_pack::TreePackSource::embedded("eur");
        let pack = crate::trees::region::RegionLibrary::load(
            &src,
            0.2,
            0,
            0.2,
            crate::trees::tree_library::SizeFilter::default(),
            false,
        )
        .expect("load eur");
        let share = filled_share(0.2, Some(&pack));
        assert!((0.43..0.53).contains(&share), "{share}");
    }
}
