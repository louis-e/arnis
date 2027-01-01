//! World editor module for generating Minecraft worlds.
//!
//! This module provides the `WorldEditor` struct which handles block placement
//! and world saving in both Java Edition (Anvil) and Bedrock Edition (.mcworld) formats.
//!
//! # Module Structure
//!
//! - `common` - Shared data structures for world modification
//! - `java` - Java Edition Anvil format saving
//! - `bedrock` - Bedrock Edition .mcworld format saving

pub(crate) mod blinear;
pub(crate) mod common;
mod hytale;
pub(crate) mod java;
mod luanti;
mod style;

pub use hytale::HYTALE_MAX_Y;

pub mod bedrock;
mod bedrock_entities;
mod flood;

pub(crate) use common::WorldToModify;
#[cfg(test)]
pub(crate) use common::FLOOR_TEST_LOCK;
pub use common::{
    base_chunk_block, base_chunk_y, min_y, set_base_chunk_block, set_base_chunk_y,
    set_terrain_floor_y, set_world_bounds, terrain_floor_y, world_max_y, world_section_range,
    DEFAULT_MAX_Y, DEFAULT_MIN_Y,
};
pub(crate) use common::{
    reset_section_counters, section_counters, BlockStorage, ColumnYs, CoordMap, CoordSet,
    RegionToModify, SectionToModify,
};

pub(crate) use bedrock::{BedrockSaveError, BedrockWriter};
pub(crate) use style::WorldStyle;

use crate::block_definitions::*;
use crate::coordinate_system::cartesian::{XZBBox, XZPoint};
use crate::coordinate_system::geographic::LLBBox;
use crate::element_processing::signage::ShopSign;
use crate::ground::Ground;
use crate::luanti_block_map::LuantiGame;
use crate::progress::emit_gui_progress_update;
use crate::world_editor::common::WorldColumnBitVec;
use colored::Colorize;
use fastnbt::{IntArray, Value};
use fnv::{FnvHashMap, FnvHashSet};
use serde::Serialize;
use std::collections::{hash_map::Entry, HashMap};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

#[cfg(feature = "gui")]
use crate::progress::emit_gui_error;
#[cfg(feature = "gui")]
use crate::telemetry::{send_log, LogLevel};

/// The block each way's rails lie in, by (way, x, z).
pub type RailHeights = Arc<Mutex<FnvHashMap<(u64, i32, i32), i32>>>;

/// Prints a failed save, shows it in the window and returns the message.
fn save_failed(err: &(dyn std::error::Error + Send + Sync), what: &str) -> String {
    let user_msg = if is_disk_full_error(err) {
        "Not enough disk space available.".to_string()
    } else {
        format!("Failed to save {what}: {err}")
    };
    eprintln!("{user_msg}");
    #[cfg(feature = "gui")]
    emit_gui_error(&user_msg);
    user_msg
}

/// Walks the error chain to determine whether a save failure was caused by
/// insufficient disk space.
///
/// Source chain entries (`err.source()` returns `&(dyn Error + 'static)`) are
/// inspected via `io::Error` downcast, checking `ErrorKind::StorageFull` (stable
/// since Rust 1.83) and raw OS error codes (112 = Windows `ERROR_DISK_FULL`,
/// 28 = Unix `ENOSPC`). The top-level error and any entries that cannot be
/// downcast to `io::Error` use Display substring matching as fallback (handles
/// wrappers like `fastanvil::RegionError` that forward the OS message in their
/// Display string but do not expose `io::Error` in the source chain).
fn is_disk_full_error(err: &dyn std::error::Error) -> bool {
    // Fallback string check on the top-level error, which may not be downcastable
    // without a 'static bound on the parameter.
    let s = err.to_string();
    if s.contains("os error 112") || s.contains("os error 28") || s.contains("StorageFull") {
        return true;
    }

    // Walk the source chain. source() yields &(dyn Error + 'static), which
    // allows downcasting to concrete types via the inherent downcast_ref method.
    let mut source = err.source();
    while let Some(e) = source {
        // Primary: downcast to io::Error for structured ErrorKind / OS code checks.
        if let Some(io_err) = e.downcast_ref::<std::io::Error>() {
            if io_err.kind() == std::io::ErrorKind::StorageFull {
                return true;
            }
            if matches!(io_err.raw_os_error(), Some(112) | Some(28)) {
                return true;
            }
        }
        // Fallback: string check for wrappers that don't expose io::Error directly.
        let s = e.to_string();
        if s.contains("os error 112") || s.contains("os error 28") || s.contains("StorageFull") {
            return true;
        }
        source = e.source();
    }

    false
}

/// Ground cover a sign may hang in front of. Matched exactly: `grass_block`, `snow_block`
/// and `flower_pot` are solid despite reading like plants.
fn is_passable_cover(name: &str) -> bool {
    matches!(
        name,
        "grass"
            | "short_grass"
            | "tall_grass"
            | "fern"
            | "large_fern"
            | "dead_bush"
            | "seagrass"
            | "tall_seagrass"
            | "snow"
            | "dandelion"
            | "poppy"
            | "blue_orchid"
            | "azure_bluet"
            | "cornflower"
            | "oxeye_daisy"
            | "allium"
            | "lily_of_the_valley"
            | "sweet_berry_bush"
            | "sunflower"
            | "lilac"
            | "rose_bush"
            | "peony"
            | "brown_mushroom"
            | "red_mushroom"
            | "sugar_cane"
            | "lily_pad"
    ) || name.ends_with("_carpet")
        || name.ends_with("_tulip")
}

/// Quotes `s` as a JSON string literal for a sign text component.
fn json_string(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// One placed item frame, as read back by tests.
#[cfg(test)]
#[derive(Debug)]
pub struct PlacedFrame {
    pub x: i32,
    pub y: i32,
    pub z: i32,
    pub map_id: i32,
}

/// World format to generate
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[allow(dead_code)]
pub enum WorldFormat {
    /// Java Edition Anvil format (.mca region files)
    JavaAnvil,
    /// Bedrock Edition .mcworld format
    BedrockMcWorld,
    /// Luanti/Minetest world (map.sqlite)
    LuantiWorld,
    /// Hytale save folder (experimental)
    HytaleWorld,
}

impl WorldFormat {
    /// Luanti and Hytale: no packs, no block entities, saved whole at the end.
    pub fn is_sandbox(self) -> bool {
        matches!(self, Self::LuantiWorld | Self::HytaleWorld)
    }

    /// The game's name in messages and new world folders.
    pub fn game(self) -> &'static str {
        match self {
            Self::JavaAnvil => "Java",
            Self::BedrockMcWorld => "Bedrock",
            Self::LuantiWorld => "Luanti",
            Self::HytaleWorld => "Hytale",
        }
    }
}

/// Metadata saved with the world
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WorldMetadata {
    pub min_mc_x: i32,
    pub max_mc_x: i32,
    pub min_mc_z: i32,
    pub max_mc_z: i32,

    pub min_geo_lat: f64,
    pub max_geo_lat: f64,
    pub min_geo_lon: f64,
    pub max_geo_lon: f64,

    /// Projection mode used for coordinate mapping ("local" or "web_mercator")
    pub projection: String,
    /// World scale in blocks per meter
    pub scale: f64,
    /// Clockwise degrees the world is turned about its centre against the map; left out unturned.
    #[serde(skip_serializing_if = "is_unturned")]
    pub rotation: f64,
}

fn is_unturned(rotation: &f64) -> bool {
    rotation.abs() < f64::EPSILON
}

/// What the coarse ground marks record, for the ground pass to read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GroundMark {
    /// Mown lawns of parks and greens.
    Lawn,
    /// Woods, scrub and meadows mapped on their own, never mown even inside a park.
    Wild,
    /// Footprints of houses and other low dwellings, whose grounds are gardens.
    Dwelling,
    /// Footprints of buildings over four storeys, near which open ground stays paved.
    Tall,
    /// Footprints of dwellings mapped as houses, whose gardens reach into school and
    /// hospital grounds as well: a caretaker's house, a rectory, a farmhouse.
    House,
    /// Mapped scree, which lies as steep as sand does.
    Scree,
}

impl GroundMark {
    const COUNT: usize = 6;
}

/// What the gardens read besides the marks, built once from the element list before
/// anything is placed and shared with the tile editors.
pub struct GardenLand {
    /// Land whose open ground stays paved whatever stands near it: commercial and retail
    /// land, and the grounds of schools, hospitals and town halls.
    pub grounds: crate::floodfill_cache::CoarseMask,
    /// Residential land, where a plain building of any size counts as a home.
    pub residential: crate::floodfill_cache::CoarseMask,
    /// Streets, pedestrian streets, squares and car parks, which keep a few metres of
    /// paving beside them; footways, paths and driveways keep only a step's width (the
    /// sealed-surface mask).
    pub streets: crate::floodfill_cache::CoordinateBitmap,
}

/// Where a trunk stands, unless something paves over it, over an area and a margin round
/// it: every mapped tree's, and the canopy map's trunk slots that grow a tree outside every
/// mapped tree's crown. `WorldEditor::index_standing_trunks` finds them.
pub struct StandingTrunks {
    bits: crate::floodfill_cache::CoordinateBitmap,
    min: (i32, i32),
    max: (i32, i32),
}

impl StandingTrunks {
    /// Whether a trunk that `stands` says will stand lies within a block of (x, z) along both
    /// axes; `None` where the cells round (x, z) reach past the indexed bounds.
    fn within_a_block(&self, x: i32, z: i32, stands: impl Fn(i32, i32) -> bool) -> Option<bool> {
        let inside = x > self.min.0 && z > self.min.1 && x < self.max.0 && z < self.max.1;
        inside.then(|| {
            (x - 1..=x + 1)
                .any(|tx| (z - 1..=z + 1).any(|tz| self.bits.contains(tx, tz) && stands(tx, tz)))
        })
    }
}

/// A tile's blocks and the signs that need the neighbouring tiles' frame reservations.
pub(crate) struct TileOutput {
    world: WorldToModify,
    shop_signs: Vec<ShopSign>,
}

/// The main world editor struct for placing blocks and saving worlds.
///
/// The lifetime `'a` is tied to the `XZBBox` reference, which defines
/// the world boundaries and must outlive the WorldEditor instance.
pub struct WorldEditor<'a> {
    world_dir: PathBuf,
    world: WorldToModify,
    xzbbox: &'a XZBBox,
    llbbox: LLBBox,
    ground: Option<Arc<Ground>>,
    /// Loaded region tree pack (None = procedural); shared via Arc across main + tile editors.
    tree_pack: Option<Arc<crate::trees::region::RegionLibrary>>,
    /// Columns owned by a man-made ground cover (roads, paths, pitches, courts,
    /// parking); vegetation stays off them. Shared via Arc with the tile editors.
    sealed_surface: Option<Arc<crate::floodfill_cache::SealedSurfaceBitmap>>,
    /// The vehicular part of the roads, where trees keep their trunks out and leave
    /// more headroom than over a footway. Shared via Arc with the tile editors.
    carriageway: Option<Arc<crate::floodfill_cache::CoordinateBitmap>>,
    /// The streets run a block below their sidewalks, if any. Shared with the tile editors.
    sunk_streets: Option<Arc<crate::floodfill_cache::CoordinateBitmap>>,
    /// Whether a street narrows to its core where its sidewalks are mapped inside it; off in
    /// One World pieces, which would each decide from their own part of the way.
    narrow_to_paths: bool,
    /// Road tops the ground pass laid a slab on, by the height they had, still read as road.
    slabbed_road_tops: CoordMap<i32>,
    /// While a building draws: what it sets out in front of its walls keeps the street clear.
    relief_guard: bool,
    /// The cells of squares and pedestrian areas. Shared with the tile editors.
    squares: Option<Arc<CoordSet>>,
    /// Walkway cells, then driveway and alley cells, beside sunk streets, packed and sorted.
    /// Shared with the tile editors.
    walks_by_sunk: Option<Arc<(Vec<u64>, Vec<u64>)>>,
    /// The sidewalks and paths mapped as their own ways, which a road's parking rows and
    /// second lane stop at. Shared via Arc with the tile editors.
    mapped_paths: Option<Arc<crate::floodfill_cache::CoordinateBitmap>>,
    /// Where three or more road arms meet, packed and sorted: nobody parks across their mouths.
    junctions: Option<Arc<Vec<u64>>>,
    /// The strips paved between sidewalks and the roads they run beside, by sidewalk.
    kerb_strips: Option<Arc<crate::element_processing::kerb_strips::KerbStrips>>,
    /// The buildings whose walls come down to the ground, which a road's strip stops at.
    wall_footprints: Option<Arc<crate::floodfill_cache::CoordinateBitmap>>,
    /// Generated decks at mapped helipad and solar array sites.
    pub(crate) mapped_roofs: crate::element_processing::rooftops::MappedRoofs,
    /// Columns of crossings, driveways and alleys, where a kerb drops.
    walk_crossings: CoordSet,
    /// Otherwise unclaimed ground between a pit lane and the garage wall.
    pub(crate) pit_apron: CoordSet,
    /// The water OSM maps as areas, block for block.
    water_areas: Option<Arc<crate::floodfill_cache::CoordinateBitmap>>,
    /// Mapped tree trunks, shared via Arc with the tile editors.
    mapped_trunks: Option<Arc<crate::trees::mapped::MappedTrunks>>,
    /// Where the mapped and the canopy's trunks stand, found once for the area; shared via
    /// Arc with the tile editors.
    standing_trunks: Option<Arc<StandingTrunks>>,
    /// Where `man_made=crane` stands, shared via Arc with the tile editors.
    mapped_cranes: Option<Arc<Vec<(i32, i32)>>>,
    /// What is mapped in playgrounds, shared via Arc with the tile editors.
    playground_clutter: Option<Arc<crate::structures::playground::Clutter>>,
    /// Lift lines and terminals, kept free of trees.
    clear_corridors: Option<Arc<crate::floodfill_cache::CoordinateBitmap>>,
    /// Mown verges of paved motor circuits, shared with the tile editors.
    pub(crate) raceway_runoff: Option<Arc<crate::floodfill_cache::HeldColumns>>,
    /// Ski runs, shared with the tile editors.
    pistes: Option<Arc<crate::element_processing::pistes::PisteIndex>>,
    /// Mapped water the measured trees keep clear of (see `tree_keep_clear`).
    tree_keep_clear: Option<Arc<crate::floodfill_cache::CoordinateBitmap>>,
    /// Columns of the skylights in open ground.
    skylights: Option<Arc<fnv::FnvHashSet<(i32, i32)>>>,
    /// Columns a placed drawing or laid relief holds and the block round them, which trees keep out of.
    drawn: Option<Arc<crate::floodfill_cache::HeldColumns>>,
    /// The bed of track laid at grade, ballast on either side of the rails.
    rail_bed: Option<Arc<crate::floodfill_cache::CoordinateBitmap>>,
    /// Stations laid out for the whole area, shared with the tile editors.
    stations: Option<Arc<crate::element_processing::stations::StationIndex>>,
    /// Every rail block laid here, halo included, for the clearing of the track's gauge.
    laid_rails: Vec<(i32, i32, i32)>,
    /// The cells of ballasted track laid here with the level of their bed.
    ballast: Vec<(i32, i32, i32)>,
    /// The grass of pitches laid here, which the grounds round them leave alone.
    turf: fnv::FnvHashSet<(i32, i32)>,
    /// The columns of pedestrian streets and squares laid here, which footways over them leave alone.
    pedestrian: fnv::FnvHashSet<(i32, i32)>,
    /// Columns of parking rows laid in setts or cobbles beside the lanes.
    sett_rows: fnv::FnvHashSet<(i32, i32)>,
    fuel_index: Option<Arc<crate::element_processing::fuel_stations::FuelIndex>>,
    /// Water carve depths, so a bore can keep its cover under the bed it will get.
    water_field: Option<Arc<crate::water_depth::BigWaterField>>,
    format: WorldFormat,
    /// Per-cell overrides for the effective "ground surface" Y returned by
    /// `get_ground_level` / `get_absolute_y`. Roads that flatten their
    /// cross-section register their chosen Y here so that the later
    /// `ground_generation` pass builds the surface at the road's level —
    /// producing a natural-looking embankment on the low side and a cut on
    /// the high side rather than a floating strip with cliffs at the edges.
    ///
    /// Read per block during placement through `get_ground_level`, so it has to be quick.
    road_surface_overrides: ColumnYs,
    /// Cells the winter style's snow falls through: lift carriers, which travel the rope.
    /// Only the owner's cells, as with the road overrides, so a tile's halo adds none.
    transparent_to_snow: WorldColumnBitVec,
    /// Bridge pier columns and their material, extended to the bed by the water carve.
    support_columns: FnvHashMap<(i32, i32), Block>,
    /// Hedge columns, whose leaves the road cleanup must not take for stray bushes.
    hedge_columns: CoordSet,
    /// Columns a mapped barrier stands on: hedges, fences, walls.
    barrier_columns: CoordSet,
    /// Coarse marks the ground pass reads, one mask per `GroundMark`.
    ground_marks: [Option<crate::floodfill_cache::CoarseMask>; GroundMark::COUNT],
    /// Commercial land and streets for the gardens, shared via Arc with the tile editors.
    garden_land: Option<Arc<GardenLand>>,
    /// Street lamp columns, checked for water once the fill is done.
    lamp_columns: Vec<(i32, i32)>,
    /// Benches and bins as their cells, checked for water once the fill is done.
    furniture: Vec<Vec<(i32, i32, i32)>>,
    /// The block each way's rails lie in, by way and column, shared with the tile editors
    /// so the trains can ride them; None when there are no trains.
    rail_heights: Option<RailHeights>,
    /// Columns the ships and the walkers need read before their region is written out.
    water_probe: Option<Arc<crate::water_probe::WaterProbe>>,
    walk_probe: Option<Arc<crate::water_probe::WalkProbe>>,
    /// `--flood-level`: the water each region fills as it is written.
    flood: Option<Arc<crate::flood::FloodMap>>,
    /// Regions already streamed to disk and evicted; writes to them are dropped
    /// by the set_block guard so eviction can't be resurrected (stream-to-disk).
    flushed_regions: FnvHashSet<(i32, i32)>,
    /// Origin coordinates for ground-level elevation lookups. Defaults to
    /// `xzbbox.min_x()/min_z()`. Tile editors used by the parallel
    /// data-processing path override these to the *main* world's xzbbox
    /// origin so the shared `Ground` elevation grid is indexed correctly
    /// even though each tile has its own (haloed) xzbbox.
    ground_origin_x: i32,
    ground_origin_z: i32,
    /// The whole area's block extent, where a tile editor's own bbox is only its tile.
    geo_extent: Option<[i32; 4]>,
    /// The map projection when it is Web Mercator, for turning blocks back into lat/lon.
    mercator: Option<crate::projection::WebMercatorProjection>,
    /// Projection mode used for this generation ("local" or "web_mercator").
    projection: String,
    /// World scale in blocks per meter.
    scale: f64,
    /// Clockwise degrees the world is turned against the map.
    rotation: f64,
    bedrock_level_name: Option<String>,
    bedrock_spawn_point: Option<(i32, i32)>,
    bedrock_extend_height: bool,
    /// Luanti and Hytale: level name, spawn (x, z) and the ground level its search starts at.
    sandbox_level_name: Option<String>,
    sandbox_spawn_point: Option<(i32, i32)>,
    sandbox_ground_level: i32,
    /// Luanti game pack
    luanti_game: LuantiGame,
    /// Bake per-chunk lighting (Java) for off-disk LOD renderers; off by default.
    bake_lighting: bool,
    /// Java: leave every chunk outside the area unwritten for the void generator,
    /// instead of filling it with the flat ground plane.
    void_world: bool,
    /// Java: `Some(zstd level)` writes B_Linear regions instead of Anvil.
    blinear_level: Option<i32>,
    /// Pre-generated voxy LOD cache, fed as regions are saved/flushed. Java only.
    voxy: Option<Arc<crate::voxy::VoxyWriter>>,
    /// Pre-generated Distant Horizons LOD database, fed the same way. Java only.
    dh: Option<Arc<crate::distant_horizons::DhWriter>>,
    /// The bundled schematic prop families (cars, boats, cranes, ...) to place.
    /// Set from `Args::props`.
    props: crate::structures::PropSet,
    /// Map preview accumulator, fed as regions are saved/flushed.
    preview: Option<Arc<crate::map_renderer::PreviewAccumulator>>,
    game_mode: crate::args::GameMode,
    world_time: i64,
    /// Bedrock only: Java writes it with the rest of its level.dat settings.
    mob_spawning: crate::args::MobSpawning,
    /// Bedrock only: give the player a starting map that reveals the world as they explore.
    start_with_map: bool,
    /// Bedrock only: the id of the arnismc.com map in the frame at spawn, whose image the save adds.
    branding_map_id: Option<i32>,
    /// Bedrock only: the packs that run the moving vehicles.
    bedrock_addon: Option<crate::bedrock_addon::Addon>,
    /// Bedrock only: what the run adds to the world's size, which sizes its staging folder.
    size_options: crate::world_utils::WorldSizeOptions,
    /// Enable Java display entities for facade and street imagery.
    map_decals: bool,
    rides: Option<Arc<crate::datapack::RideMap>>,
    /// Signage context (decal registry, styles, intersections); shared with tile editors.
    signage: Option<Arc<crate::element_processing::signage::SignageContext>>,
    /// Signal heads to build as cycling display entities instead of the banner heads.
    traffic_signals: Option<Arc<crate::element_processing::traffic_lights::SignalIndex>>,
    /// Level crossings to build masts and booms at, which the data pack closes for trains.
    crossings: Option<Arc<crate::element_processing::level_crossings::CrossingPlan>>,
    /// Lanes and cars, placed as their roads are built.
    car_network: Option<Arc<crate::element_processing::cars::CarNetwork>>,
    /// Strict (non-halo) bounds of a tile editor: min_x, min_z, max_x, max_z inclusive.
    /// None for the main editor, which owns everything.
    strict_bounds: Option<(i32, i32, i32, i32)>,
    /// In tile mode, the merge thread hangs whole shop names in tile order.
    shop_signs: Vec<ShopSign>,
    /// Trunk slots a schematic tree already stands in.
    tree_slots: FnvHashSet<(i32, i32)>,
    /// Cells before a door, which a tree planted after the building keeps its trunk off.
    door_ways: FnvHashSet<(i32, i32)>,
    /// Masonry stairs tied to a doorway. Later kerb grading must not
    /// detach the landing from the house or shift individual treads.
    fixed_steps: FnvHashSet<(i32, i32)>,
    /// Columns of levelled fountain basins. Their water and bed are built together.
    fountains: FnvHashSet<(i32, i32)>,
    /// Door nodes handled by their building, including walls stepped in under the eave.
    building_doors: FnvHashSet<(i32, i32)>,
    /// Door nodes on buildings a landmark replaces, which set no door.
    replaced_doors: Option<Arc<FnvHashSet<u64>>>,
    /// Set while a building a landmark replaces leaves its ground marks and builds nothing.
    ground_marks_only: bool,
    /// Set for a One World run: merge into the world's existing regions.
    merge_into_existing: Option<crate::world_utils::WorldLayout>,
    /// A piece of a job builds past its own area and writes only inside these block bounds.
    write_bounds: Option<XZBBox>,
    metadata_extent: Option<(XZBBox, LLBBox)>,
}

impl<'a> WorldEditor<'a> {
    /// Creates a new WorldEditor with Java Anvil format (default).
    ///
    /// This is the default constructor used by CLI mode.
    #[allow(dead_code)]
    pub fn new(world_dir: PathBuf, xzbbox: &'a XZBBox, llbbox: LLBBox) -> Self {
        Self {
            world_dir,
            world: WorldToModify::default(),
            xzbbox,
            llbbox,
            ground: None,
            tree_pack: None,
            sealed_surface: None,
            carriageway: None,
            sunk_streets: None,
            narrow_to_paths: true,
            slabbed_road_tops: CoordMap::default(),
            relief_guard: false,
            squares: None,
            walks_by_sunk: None,
            mapped_paths: None,
            junctions: None,
            kerb_strips: None,
            wall_footprints: None,
            mapped_roofs: Default::default(),
            walk_crossings: CoordSet::default(),
            pit_apron: CoordSet::default(),
            water_areas: None,
            mapped_trunks: None,
            standing_trunks: None,
            mapped_cranes: None,
            playground_clutter: None,
            clear_corridors: None,
            raceway_runoff: None,
            pistes: None,
            tree_keep_clear: None,
            skylights: None,
            drawn: None,
            rail_bed: None,
            stations: None,
            laid_rails: Vec::new(),
            ballast: Vec::new(),
            turf: Default::default(),
            pedestrian: Default::default(),
            sett_rows: Default::default(),
            fuel_index: None,
            water_field: None,
            format: WorldFormat::JavaAnvil,
            road_surface_overrides: ColumnYs::default(),
            transparent_to_snow: WorldColumnBitVec::default(),
            support_columns: FnvHashMap::default(),
            hedge_columns: CoordSet::default(),
            barrier_columns: CoordSet::default(),
            ground_marks: Default::default(),
            garden_land: None,
            lamp_columns: Vec::new(),
            furniture: Vec::new(),
            rail_heights: None,
            water_probe: None,
            flood: None,
            walk_probe: None,
            flushed_regions: FnvHashSet::default(),
            ground_origin_x: xzbbox.min_x(),
            ground_origin_z: xzbbox.min_z(),
            geo_extent: None,
            mercator: None,
            projection: "local".to_string(),
            scale: 1.0,
            rotation: 0.0,
            bedrock_level_name: None,
            bedrock_spawn_point: None,
            bedrock_extend_height: false,
            sandbox_level_name: None,
            sandbox_spawn_point: None,
            sandbox_ground_level: -62,
            luanti_game: LuantiGame::Mineclonia,
            bake_lighting: false,
            void_world: false,
            blinear_level: None,
            props: crate::structures::PropSet::ALL,
            preview: None,
            voxy: None,
            dh: None,
            game_mode: crate::args::GameMode::Creative,
            world_time: 6000,
            mob_spawning: crate::args::MobSpawning::Off,
            start_with_map: false,
            branding_map_id: None,
            bedrock_addon: None,
            size_options: Default::default(),
            map_decals: false,
            rides: None,
            signage: None,
            traffic_signals: None,
            crossings: None,
            car_network: None,
            strict_bounds: None,
            shop_signs: Vec::new(),
            tree_slots: FnvHashSet::default(),
            door_ways: FnvHashSet::default(),
            fixed_steps: FnvHashSet::default(),
            fountains: FnvHashSet::default(),
            building_doors: FnvHashSet::default(),
            replaced_doors: None,
            ground_marks_only: false,
            merge_into_existing: None,
            write_bounds: None,
            metadata_extent: None,
        }
    }

    /// Creates a new WorldEditor with a specific format and optional level name.
    #[allow(dead_code)]
    pub fn new_with_format_and_name(
        world_dir: PathBuf,
        xzbbox: &'a XZBBox,
        llbbox: LLBBox,
        format: WorldFormat,
        bedrock_level_name: Option<String>,
        bedrock_spawn_point: Option<(i32, i32)>,
        bedrock_extend_height: bool,
    ) -> Self {
        Self {
            world_dir,
            world: WorldToModify::default(),
            xzbbox,
            llbbox,
            ground: None,
            tree_pack: None,
            sealed_surface: None,
            carriageway: None,
            sunk_streets: None,
            narrow_to_paths: true,
            slabbed_road_tops: CoordMap::default(),
            relief_guard: false,
            squares: None,
            walks_by_sunk: None,
            mapped_paths: None,
            junctions: None,
            kerb_strips: None,
            wall_footprints: None,
            mapped_roofs: Default::default(),
            walk_crossings: CoordSet::default(),
            pit_apron: CoordSet::default(),
            water_areas: None,
            mapped_trunks: None,
            standing_trunks: None,
            mapped_cranes: None,
            playground_clutter: None,
            clear_corridors: None,
            raceway_runoff: None,
            pistes: None,
            tree_keep_clear: None,
            skylights: None,
            drawn: None,
            rail_bed: None,
            stations: None,
            laid_rails: Vec::new(),
            ballast: Vec::new(),
            turf: Default::default(),
            pedestrian: Default::default(),
            sett_rows: Default::default(),
            fuel_index: None,
            water_field: None,
            format,
            road_surface_overrides: ColumnYs::default(),
            transparent_to_snow: WorldColumnBitVec::default(),
            support_columns: FnvHashMap::default(),
            hedge_columns: CoordSet::default(),
            barrier_columns: CoordSet::default(),
            ground_marks: Default::default(),
            garden_land: None,
            lamp_columns: Vec::new(),
            furniture: Vec::new(),
            rail_heights: None,
            water_probe: None,
            flood: None,
            walk_probe: None,
            flushed_regions: FnvHashSet::default(),
            ground_origin_x: xzbbox.min_x(),
            ground_origin_z: xzbbox.min_z(),
            geo_extent: None,
            mercator: None,
            projection: "local".to_string(),
            scale: 1.0,
            rotation: 0.0,
            bedrock_level_name,
            bedrock_spawn_point,
            bedrock_extend_height,
            sandbox_level_name: None,
            sandbox_spawn_point: None,
            sandbox_ground_level: -62,
            luanti_game: LuantiGame::Mineclonia,
            bake_lighting: false,
            void_world: false,
            blinear_level: None,
            props: crate::structures::PropSet::ALL,
            preview: None,
            voxy: None,
            dh: None,
            game_mode: crate::args::GameMode::Creative,
            world_time: 6000,
            mob_spawning: crate::args::MobSpawning::Off,
            start_with_map: false,
            branding_map_id: None,
            bedrock_addon: None,
            size_options: Default::default(),
            map_decals: false,
            rides: None,
            signage: None,
            traffic_signals: None,
            crossings: None,
            car_network: None,
            strict_bounds: None,
            shop_signs: Vec::new(),
            tree_slots: FnvHashSet::default(),
            door_ways: FnvHashSet::default(),
            fixed_steps: FnvHashSet::default(),
            fountains: FnvHashSet::default(),
            building_doors: FnvHashSet::default(),
            replaced_doors: None,
            ground_marks_only: false,
            merge_into_existing: None,
            write_bounds: None,
            metadata_extent: None,
        }
    }

    /// Creates a new WorldEditor configured for Luanti output.
    #[allow(dead_code)]
    pub fn new_luanti(
        world_dir: PathBuf,
        xzbbox: &'a XZBBox,
        llbbox: LLBBox,
        game: LuantiGame,
        level_name: Option<String>,
        spawn_point: Option<(i32, i32)>,
        ground_level: i32,
    ) -> Self {
        Self {
            world_dir,
            world: WorldToModify::default(),
            xzbbox,
            llbbox,
            ground: None,
            tree_pack: None,
            sealed_surface: None,
            carriageway: None,
            sunk_streets: None,
            narrow_to_paths: true,
            slabbed_road_tops: CoordMap::default(),
            relief_guard: false,
            squares: None,
            walks_by_sunk: None,
            mapped_paths: None,
            junctions: None,
            kerb_strips: None,
            wall_footprints: None,
            mapped_roofs: Default::default(),
            walk_crossings: CoordSet::default(),
            pit_apron: CoordSet::default(),
            water_areas: None,
            mapped_trunks: None,
            standing_trunks: None,
            mapped_cranes: None,
            playground_clutter: None,
            clear_corridors: None,
            raceway_runoff: None,
            pistes: None,
            tree_keep_clear: None,
            skylights: None,
            drawn: None,
            rail_bed: None,
            stations: None,
            laid_rails: Vec::new(),
            ballast: Vec::new(),
            turf: Default::default(),
            pedestrian: Default::default(),
            sett_rows: Default::default(),
            fuel_index: None,
            water_field: None,
            format: WorldFormat::LuantiWorld,
            road_surface_overrides: ColumnYs::default(),
            transparent_to_snow: WorldColumnBitVec::default(),
            support_columns: FnvHashMap::default(),
            hedge_columns: CoordSet::default(),
            barrier_columns: CoordSet::default(),
            ground_marks: Default::default(),
            garden_land: None,
            lamp_columns: Vec::new(),
            furniture: Vec::new(),
            rail_heights: None,
            water_probe: None,
            flood: None,
            walk_probe: None,
            flushed_regions: FnvHashSet::default(),
            ground_origin_x: xzbbox.min_x(),
            ground_origin_z: xzbbox.min_z(),
            geo_extent: None,
            mercator: None,
            projection: "local".to_string(),
            scale: 1.0,
            rotation: 0.0,
            bedrock_level_name: None,
            bedrock_spawn_point: None,
            bedrock_extend_height: false,
            sandbox_level_name: level_name,
            sandbox_spawn_point: spawn_point,
            sandbox_ground_level: ground_level,
            luanti_game: game,
            bake_lighting: false,
            void_world: false,
            blinear_level: None,
            props: crate::structures::PropSet::ALL,
            preview: None,
            voxy: None,
            dh: None,
            game_mode: crate::args::GameMode::Creative,
            world_time: 6000,
            mob_spawning: crate::args::MobSpawning::Off,
            start_with_map: false,
            branding_map_id: None,
            bedrock_addon: None,
            size_options: Default::default(),
            map_decals: false,
            rides: None,
            signage: None,
            traffic_signals: None,
            crossings: None,
            car_network: None,
            strict_bounds: None,
            shop_signs: Vec::new(),
            tree_slots: FnvHashSet::default(),
            door_ways: FnvHashSet::default(),
            fixed_steps: FnvHashSet::default(),
            fountains: FnvHashSet::default(),
            building_doors: FnvHashSet::default(),
            replaced_doors: None,
            ground_marks_only: false,
            merge_into_existing: None,
            write_bounds: None,
            metadata_extent: None,
        }
    }

    /// Creates a new WorldEditor configured for Hytale output; `world_dir` is the save folder.
    pub fn new_hytale(
        world_dir: PathBuf,
        xzbbox: &'a XZBBox,
        llbbox: LLBBox,
        level_name: Option<String>,
        spawn_point: Option<(i32, i32)>,
        ground_level: i32,
    ) -> Self {
        Self {
            format: WorldFormat::HytaleWorld,
            ..Self::new_luanti(
                world_dir,
                xzbbox,
                llbbox,
                LuantiGame::Mineclonia,
                level_name,
                spawn_point,
                ground_level,
            )
        }
    }

    pub fn set_merge_into_existing(&mut self, layout: crate::world_utils::WorldLayout) {
        self.merge_into_existing = Some(layout);
    }

    pub fn set_write_bounds(&mut self, bounds: XZBBox) {
        self.write_bounds = Some(bounds);
    }

    /// The block bounds whose chunks this editor writes.
    pub(crate) fn write_bounds(&self) -> &XZBBox {
        self.write_bounds.as_ref().unwrap_or(self.xzbbox)
    }

    pub fn set_metadata_extent(&mut self, xzbbox: XZBBox, llbbox: LLBBox) {
        self.metadata_extent = Some((xzbbox, llbbox));
    }

    pub(crate) fn region_write_mode(&self) -> java::RegionWriteMode {
        match self.merge_into_existing {
            Some(layout) => java::RegionWriteMode::Merge {
                min_x: self.write_bounds().min_x(),
                min_z: self.write_bounds().min_z(),
                max_x: self.write_bounds().max_x(),
                max_z: self.write_bounds().max_z(),
                layout,
            },
            None => java::RegionWriteMode::Fresh,
        }
    }

    /// Set the projection and scale metadata for this world.
    pub fn set_projection_info(&mut self, projection: &str, scale: f64) {
        self.projection = projection.to_string();
        self.scale = scale;
    }

    pub fn set_rotation(&mut self, rotation: f64) {
        self.rotation = rotation;
    }

    /// World scale in blocks per meter.
    pub fn scale(&self) -> f64 {
        self.scale
    }

    /// Override the ground lookup origin for tile editors.
    ///
    /// By default, ground lookups subtract `xzbbox.min_x/z()`. Tile editors
    /// must call this with the *main* world's xzbbox origin so the shared
    /// elevation grid is indexed correctly.
    pub fn set_ground_origin(&mut self, origin_x: i32, origin_z: i32) {
        self.ground_origin_x = origin_x;
        self.ground_origin_z = origin_z;
    }

    /// Sets the ground reference for elevation-based block placement
    pub fn set_ground(&mut self, ground: Arc<Ground>) {
        self.ground = Some(ground);
    }

    /// Sets the loaded region tree pack (shared across the main and tile editors).
    pub fn set_tree_pack(&mut self, pack: Arc<crate::trees::region::RegionLibrary>) {
        self.tree_pack = Some(pack);
    }

    /// The loaded region tree pack, if any (a cheap Arc clone so the editor borrow is freed).
    pub fn tree_pack(&self) -> Option<Arc<crate::trees::region::RegionLibrary>> {
        self.tree_pack.clone()
    }

    /// Sets the sealed-surface mask (shared across the main and tile editors).
    pub fn set_sealed_surface(&mut self, mask: Arc<crate::floodfill_cache::SealedSurfaceBitmap>) {
        self.sealed_surface = Some(mask);
    }

    /// The sealed-surface mask, while vegetation is placed.
    pub fn sealed_surface(&self) -> Option<&crate::floodfill_cache::SealedSurfaceBitmap> {
        self.sealed_surface.as_deref()
    }

    /// Sets the carriageway mask (shared across the main and tile editors).
    pub fn set_carriageway(&mut self, mask: Arc<crate::floodfill_cache::CoordinateBitmap>) {
        self.carriageway = Some(mask);
    }

    /// Sets the mask of streets run a block below their sidewalks.
    pub fn set_sunk_streets(&mut self, mask: Arc<crate::floodfill_cache::CoordinateBitmap>) {
        self.sunk_streets = Some(mask);
    }

    pub fn set_narrow_to_paths(&mut self, narrow: bool) {
        self.narrow_to_paths = narrow;
    }

    pub fn narrows_to_paths(&self) -> bool {
        self.narrow_to_paths
    }

    pub fn mark_slabbed_road_top(&mut self, x: i32, y: i32, z: i32) {
        self.slabbed_road_tops.insert((x, z), y);
    }

    pub fn was_road_top(&self, x: i32, y: i32, z: i32) -> bool {
        self.slabbed_road_tops.get(&(x, z)) == Some(&y)
    }

    /// True on a street run a block below its sidewalks.
    #[inline]
    pub fn on_sunk_street(&self, x: i32, z: i32) -> bool {
        self.sunk_streets.as_ref().is_some_and(|m| m.contains(x, z))
    }

    pub(crate) fn set_squares(&mut self, squares: Arc<CoordSet>) {
        self.squares = (!squares.is_empty()).then_some(squares);
    }

    /// Whether (x, z) lies in a square or pedestrian area.
    pub fn in_square(&self, x: i32, z: i32) -> bool {
        self.squares.as_ref().is_some_and(|s| s.contains(&(x, z)))
    }

    pub fn set_walks_by_sunk(&mut self, cells: Arc<(Vec<u64>, Vec<u64>)>) {
        self.walks_by_sunk = (!cells.0.is_empty() || !cells.1.is_empty()).then_some(cells);
    }

    /// Whether a footway, path or cycleway runs at (x, z) beside a sunk street.
    pub fn walks_by_sunk(&self, x: i32, z: i32) -> bool {
        let key = crate::element_processing::highways::pack_xz(x, z);
        self.walks_by_sunk
            .as_ref()
            .is_some_and(|c| c.0.binary_search(&key).is_ok())
    }

    /// Whether a service way runs at (x, z) within a cell of a sunk street, diagonals too.
    pub fn drives_by_sunk(&self, x: i32, z: i32) -> bool {
        let key = crate::element_processing::highways::pack_xz(x, z);
        self.walks_by_sunk
            .as_ref()
            .is_some_and(|c| c.1.binary_search(&key).is_ok())
    }

    pub fn set_relief_guard(&mut self, on: bool) {
        self.relief_guard = on;
    }

    /// Whether a building's relief at (x, y, z) would stand in a street: on the lanes up to a
    /// ground floor's height, or at body height on the only row of sidewalk beside them.
    pub(crate) fn in_street_clearance(&self, x: i32, y: i32, z: i32) -> bool {
        if self.carriageway.is_none() || self.on_wall_footprint(x, z) {
            return false;
        }
        let h = y - self.get_ground_level(x, z);
        if self.on_carriageway(x, z) {
            return (1..=4).contains(&h);
        }
        (1..=2).contains(&h)
            && [(1, 0), (-1, 0), (0, 1), (0, -1)]
                .iter()
                .any(|&(dx, dz)| self.on_carriageway(x + dx, z + dz))
    }

    /// Whether town streets are lowered in this world.
    pub fn lowers_streets(&self) -> bool {
        self.sunk_streets.is_some()
    }

    /// Sets the mapped sidewalk and path mask (shared across the main and tile editors).
    pub fn set_mapped_paths(&mut self, mask: Arc<crate::floodfill_cache::CoordinateBitmap>) {
        self.mapped_paths = Some(mask);
    }

    /// Sets the road junctions, packed and sorted (shared across the main and tile editors).
    /// Sets the water OSM maps as areas (shared with the tile editors).
    pub fn set_water_areas(&mut self, water: Arc<crate::floodfill_cache::CoordinateBitmap>) {
        self.water_areas = Some(water);
    }

    /// Whether water is at (x, z): the land cover's, or an area OSM maps, block for block.
    pub fn water_at(&self, x: i32, z: i32) -> bool {
        self.in_water_polygon(x, z) || self.is_mapped_water(x, z)
    }

    /// The actual mapped polygons, without coarser land cover pixels.
    pub(crate) fn in_water_polygon(&self, x: i32, z: i32) -> bool {
        self.water_areas
            .as_ref()
            .is_some_and(|water| water.contains(x, z))
    }

    pub(crate) fn mark_fountain(&mut self, x: i32, z: i32) {
        self.fountains.insert((x, z));
    }

    pub(crate) fn in_fountain(&self, x: i32, z: i32) -> bool {
        !self.fountains.is_empty() && self.fountains.contains(&(x, z))
    }

    pub(crate) fn fix_step(&mut self, x: i32, z: i32) {
        self.keep_door_way(x, z);
        self.fixed_steps.insert((x, z));
    }

    pub(crate) fn fixed_step(&self, x: i32, z: i32) -> bool {
        !self.fixed_steps.is_empty() && self.fixed_steps.contains(&(x, z))
    }

    /// Sets the buildings whose walls reach the ground (shared with the tile editors).
    pub fn set_wall_footprints(&mut self, walls: Arc<crate::floodfill_cache::CoordinateBitmap>) {
        self.wall_footprints = Some(walls);
    }

    /// The buildings whose walls reach the ground, where they are known.
    pub fn wall_footprints(&self) -> Option<Arc<crate::floodfill_cache::CoordinateBitmap>> {
        self.wall_footprints.clone()
    }

    /// Records a column where the kerb drops: a crossing, driveway or alley.
    pub fn mark_crossing(&mut self, x: i32, z: i32) {
        self.walk_crossings.insert((x, z));
    }

    /// True if a kerb drop is recorded within two columns of (x, z).
    pub fn near_crossing(&self, x: i32, z: i32) -> bool {
        !self.walk_crossings.is_empty()
            && (-2..=2).any(|dx| (-2..=2).any(|dz| self.walk_crossings.contains(&(x + dx, z + dz))))
    }

    /// True if a building whose walls reach the ground stands on this column.
    #[inline]
    pub fn on_wall_footprint(&self, x: i32, z: i32) -> bool {
        self.wall_footprints
            .as_ref()
            .is_some_and(|w| w.contains(x, z))
    }

    /// Sets the strips paved between sidewalks and roads (shared with the tile editors).
    pub fn set_kerb_strips(
        &mut self,
        fills: Arc<crate::element_processing::kerb_strips::KerbStrips>,
    ) {
        self.kerb_strips = Some(fills);
    }

    /// The strips paved between sidewalks and the roads they run beside.
    pub fn kerb_strips(&self) -> Option<Arc<crate::element_processing::kerb_strips::KerbStrips>> {
        self.kerb_strips.clone()
    }

    pub fn set_junctions(&mut self, junctions: Arc<Vec<u64>>) {
        self.junctions = Some(junctions);
    }

    /// True if three or more road arms meet at (x, z).
    pub fn is_junction(&self, x: i32, z: i32) -> bool {
        let packed = (u64::from(x as u32) << 32) | u64::from(z as u32);
        self.junctions
            .as_ref()
            .is_some_and(|j| j.binary_search(&packed).is_ok())
    }

    /// Drops the sealed-surface, carriageway and path masks and the mapped trunks once
    /// every vegetation pass is done, so none is carried into the save phase.
    pub fn release_sealed_surface(&mut self) {
        self.sealed_surface = None;
        self.carriageway = None;
        self.mapped_paths = None;
        self.mapped_trunks = None;
        self.standing_trunks = None;
    }

    /// Sets where mapped cranes stand (shared across the main and tile editors).
    pub fn set_mapped_cranes(&mut self, cranes: Arc<Vec<(i32, i32)>>) {
        self.mapped_cranes = Some(cranes);
    }

    /// Where mapped cranes stand, whatever order the elements render in.
    pub fn mapped_cranes(&self) -> &[(i32, i32)] {
        self.mapped_cranes.as_deref().map_or(&[], Vec::as_slice)
    }

    /// Sets what is mapped in playgrounds (shared across the main and tile editors).
    pub fn set_playground_clutter(&mut self, clutter: Arc<crate::structures::playground::Clutter>) {
        self.playground_clutter = Some(clutter);
    }

    /// What is mapped in playgrounds, where known.
    pub fn playground_clutter(&self) -> Option<&crate::structures::playground::Clutter> {
        self.playground_clutter.as_deref()
    }

    /// Sets the petrol station index (shared across the main and tile editors).
    pub fn set_fuel_index(
        &mut self,
        index: Arc<crate::element_processing::fuel_stations::FuelIndex>,
    ) {
        self.fuel_index = Some(index);
    }

    pub fn fuel_index(&self) -> Option<Arc<crate::element_processing::fuel_stations::FuelIndex>> {
        self.fuel_index.clone()
    }

    /// Sets the water carve depths (shared across the main and tile editors).
    pub fn set_water_field(&mut self, field: Arc<crate::water_depth::BigWaterField>) {
        self.water_field = Some(field);
    }

    /// Top block of a mapped wood at (x, z): its forest floor, or None to keep the grass.
    pub fn forest_floor_at(&self, x: i32, z: i32) -> Option<Block> {
        let ground = self.ground.as_deref()?;
        let lat = (self.llbbox.min().lat() + self.llbbox.max().lat()) / 2.0;
        crate::ground_generation::mapped_forest_floor(ground, self.ground_point(x, z), x, z, lat)
    }

    /// Drops the water carve depths once every bore is laid out.
    pub fn release_water_field(&mut self) {
        self.water_field = None;
    }

    /// Y of the bed the water carve lays at (x, z), or None where it lays none. Read off
    /// the raw terrain, so every tile that lays out a bore gets the same answer.
    pub fn carved_bed(&self, x: i32, z: i32) -> Option<i32> {
        let field = self.water_field.as_deref()?;
        let ground = self.ground.as_deref()?;
        let coord = self.ground_point(x, z);
        crate::water_depth::lc_carved_bed(ground, field, coord, x, z, ground.level(coord))
    }

    /// Lowest water the opt-in beds can put next to (x, z), or None.
    pub fn lowest_water_beside(&self, x: i32, z: i32) -> Option<i32> {
        self.water_field.as_deref()?.lowest_water_beside(
            self.ground.as_deref()?,
            (self.ground_origin_x, self.ground_origin_z),
            x,
            z,
        )
    }

    /// True where water surfaced at `water_y` stands two blocks or more over a neighbour.
    pub fn water_stands_over_neighbour(&self, x: i32, z: i32, water_y: i32) -> bool {
        self.ground.as_deref().is_some_and(|ground| {
            [(1, 0), (-1, 0), (0, 1), (0, -1)]
                .into_iter()
                .any(|(dx, dz)| {
                    ground.water_level(self.ground_point(x + dx, z + dz)) <= water_y - 2
                })
        })
    }

    /// The lowest `carved_bed` within `r` of (x, z): the bed a bore that wide has to clear.
    pub fn lowest_carved_bed(&self, x: i32, z: i32, r: i32) -> Option<i32> {
        // Most of a tunnel runs nowhere near the water.
        if !self.water_field.as_ref()?.reaches(x, z, r) {
            return None;
        }
        (-r..=r)
            .flat_map(|dx| (-r..=r).filter_map(move |dz| self.carved_bed(x + dx, z + dz)))
            .min()
    }

    /// Sets the lift corridors (shared across the main and tile editors).
    pub fn set_clear_corridors(&mut self, map: Arc<crate::floodfill_cache::CoordinateBitmap>) {
        self.clear_corridors = Some(map);
    }

    /// Sets the mapped water measured trees keep clear of (shared across the main
    /// and tile editors); only a run with measured trees sets it.
    pub fn set_tree_keep_clear(&mut self, map: Arc<crate::floodfill_cache::CoordinateBitmap>) {
        self.tree_keep_clear = Some(map);
    }

    /// Sets the columns of the skylights in open ground (shared across the main and tile editors).
    pub fn set_skylights(&mut self, cells: Arc<fnv::FnvHashSet<(i32, i32)>>) {
        self.skylights = Some(cells);
    }

    pub fn skylights(&self) -> Option<Arc<fnv::FnvHashSet<(i32, i32)>>> {
        self.skylights.clone()
    }

    /// Whether a trunk at (x, z) would stand on a skylight or against it.
    pub fn at_skylight(&self, x: i32, z: i32) -> bool {
        self.skylights
            .as_ref()
            .is_some_and(|s| (-1..=1).any(|dx| (-1..=1).any(|dz| s.contains(&(x + dx, z + dz)))))
    }

    /// Sets the columns drawings and reliefs hold (shared across the main and tile editors).
    pub fn set_drawn(&mut self, map: Arc<crate::floodfill_cache::HeldColumns>) {
        self.drawn = Some(map);
    }

    /// Whether a drawing or relief, or the block round it, holds column (x, z).
    pub fn in_drawn(&self, x: i32, z: i32) -> bool {
        self.drawn.as_ref().is_some_and(|d| d.contains(x, z))
    }

    /// Sets the bed of track laid at grade (shared across the main and tile
    /// editors); only a run with laser data sets it.
    pub fn set_rail_bed(&mut self, map: Arc<crate::floodfill_cache::CoordinateBitmap>) {
        self.rail_bed = Some(map);
    }

    /// True on the ballast of track laid at grade, rails included.
    #[inline]
    pub fn on_rail_bed(&self, x: i32, z: i32) -> bool {
        self.rail_bed.as_ref().is_some_and(|m| m.contains(x, z))
    }

    /// Mapped water and the block around it, where a measured tree may neither
    /// stand nor reach with its crown; `None` in a run without measured trees.
    pub fn tree_keep_clear(&self) -> Option<&crate::floodfill_cache::CoordinateBitmap> {
        self.tree_keep_clear.as_deref()
    }

    /// True where a lift line or terminal, a track or a platform keeps trees off.
    pub fn in_clear_corridor(&self, x: i32, z: i32) -> bool {
        self.clear_corridors
            .as_ref()
            .is_some_and(|m| !m.is_empty() && m.contains(x, z))
            || self
                .stations
                .as_ref()
                .is_some_and(|s| s.keeps_trees_off(x, z))
    }

    /// A track and its clear verge. This keeps vegetation away without marking grass as paving.
    #[inline]
    pub(crate) fn in_raceway_runoff(&self, x: i32, z: i32) -> bool {
        self.raceway_runoff
            .as_ref()
            .is_some_and(|m| m.contains(x, z))
    }

    /// Sets the ski runs (shared across the main and tile editors).
    pub fn set_pistes(&mut self, pistes: Arc<crate::element_processing::pistes::PisteIndex>) {
        self.pistes = (!pistes.is_empty()).then_some(pistes);
    }

    /// True where a ski run or its cleared edge keeps generated trees off.
    #[inline]
    pub fn in_piste_aisle(&self, x: i32, z: i32) -> bool {
        self.pistes.as_ref().is_some_and(|p| p.in_aisle(x, z))
    }

    /// The snow a ski run lays at (x, z), if one runs there.
    #[inline]
    pub fn piste_ground(
        &self,
        x: i32,
        z: i32,
    ) -> Option<crate::element_processing::pistes::PisteGround> {
        self.pistes.as_ref()?.ground(x, z)
    }

    /// Sets the stations (shared across the main and tile editors).
    pub fn set_stations(
        &mut self,
        stations: Arc<crate::element_processing::stations::StationIndex>,
    ) {
        self.stations = Some(stations);
    }

    pub fn stations(&self) -> Option<Arc<crate::element_processing::stations::StationIndex>> {
        self.stations.clone()
    }

    /// Every rail block laid so far, clearing the record.
    pub fn take_laid_rails(&mut self) -> Vec<(i32, i32, i32)> {
        std::mem::take(&mut self.laid_rails)
    }

    /// Records the grass of a pitch.
    pub fn register_turf(&mut self, x: i32, z: i32) {
        if self.in_bounds(x, z) {
            self.turf.insert((x, z));
        }
    }

    pub fn is_turf(&self, x: i32, z: i32) -> bool {
        self.turf.contains(&(x, z))
    }

    /// Records a column of a pedestrian street or square.
    pub fn register_pedestrian(&mut self, x: i32, z: i32) {
        if self.in_bounds(x, z) {
            self.pedestrian.insert((x, z));
        }
    }

    pub fn on_pedestrian_street(&self, x: i32, z: i32) -> bool {
        self.pedestrian.contains(&(x, z))
    }

    /// Records a column of a street's parking row laid in setts or cobbles.
    pub fn register_sett_row(&mut self, x: i32, z: i32) {
        if self.in_bounds(x, z) {
            self.sett_rows.insert((x, z));
        }
    }

    /// Whether setts on this column are a street's: its lanes or a parking row beside them.
    pub fn on_sett_street(&self, x: i32, z: i32) -> bool {
        self.on_carriageway(x, z) || self.sett_rows.contains(&(x, z))
    }

    /// Records a cell of ballasted track whose bed lies at `y`.
    pub fn register_ballast(&mut self, x: i32, z: i32, y: i32) {
        self.ballast.push((x, z, y));
    }

    /// Every cell of ballasted track so far, clearing the record.
    pub fn take_ballast(&mut self) -> Vec<(i32, i32, i32)> {
        std::mem::take(&mut self.ballast)
    }

    /// Sets the mapped tree trunks (shared across the main and tile editors).
    pub fn set_mapped_trunks(&mut self, trunks: Arc<crate::trees::mapped::MappedTrunks>) {
        self.mapped_trunks = Some(trunks);
    }

    pub(crate) fn mapped_trunk_at(&self, x: i32, z: i32) -> bool {
        self.mapped_trunks
            .as_ref()
            .is_some_and(|t| t.trunk_within(x, z, 0, |_, _| true))
    }

    /// Small planting beds in paved areas. Only a mapped trunk earns a
    /// bed: a measured crown can overhang the paving from outside. Below
    /// three quarters scale keep just the trunk cell.
    pub(crate) fn mapped_tree_bed(&self, x: i32, z: i32) -> Option<Block> {
        let trees = self.mapped_trunks.as_ref()?;
        // Reject most paving with the shared trunk bitmap. A positive
        // may come from the canopy map, so still verify the mapped trunk.
        if self
            .standing_trunks
            .as_ref()
            .and_then(|t| t.within_a_block(x, z, |_, _| true))
            == Some(false)
        {
            return None;
        }
        let reach = i32::from(self.scale() >= 0.75);
        let occupied = |a, b| {
            self.on_carriageway(a, b)
                || self.on_mapped_path(a, b)
                || self.on_wall_footprint(a, b)
                || self.in_drawn(a, b)
                || self.is_mapped_water(a, b)
                || self.in_clear_corridor(a, b)
                || self.at_skylight(a, b)
        };
        if !trees.trunk_within(x, z, reach, |tx, tz| !occupied(tx, tz)) || occupied(x, z) {
            return None;
        }
        Some(if self.mapped_trunk_at(x, z) {
            COARSE_DIRT
        } else {
            GRASS_BLOCK
        })
    }

    /// Finds, once for the area and a margin round it, where the mapped trees stand their
    /// trunks and which of the canopy's trunk slots grow a tree outside every mapped tree's
    /// crown, so `keeps_its_ground` reads them rather than working each out again for every
    /// cell it is asked about. Runs after the ground, the tree pack and the mapped trunks
    /// are set.
    pub fn index_standing_trunks(&mut self) {
        use rayon::prelude::*;
        let (min_x, min_z) = (self.xzbbox.min_x() - 2, self.xzbbox.min_z() - 2);
        let (max_x, max_z) = (self.xzbbox.max_x() + 2, self.xzbbox.max_z() + 2);
        let Ok(bounds) = XZBBox::rect_from_min_max(min_x, min_z, max_x, max_z) else {
            return;
        };
        let mut bits = crate::floodfill_cache::CoordinateBitmap::new(&bounds);
        for (x, z) in self.mapped_trunks.iter().flat_map(|t| t.positions()) {
            bits.set(x, z);
        }
        let spacing = self.tree_slot_spacing();
        let s = spacing.max(1);
        let editor = &*self;
        // Each lattice cell holds one slot, inside the cell; a row's cells start a shift
        // along it, as `trunk_slot_s` lays them out. Without canopy and land cover data no
        // canopy trunk keeps a verge.
        let canopy = self
            .ground
            .as_deref()
            .filter(|g| g.has_canopy() && g.has_land_cover());
        let slots: Vec<(i32, i32)> = canopy.map_or_else(Vec::new, |ground| {
            (min_z.div_euclid(s)..=max_z.div_euclid(s))
                .into_par_iter()
                .flat_map_iter(|cz| {
                    let (x0, z0) = crate::trees::schematic::slot_cell(0, cz * s, s);
                    let shift = x0.rem_euclid(s);
                    let cells = (min_x - shift).div_euclid(s)..=(max_x - shift).div_euclid(s);
                    cells.filter_map(move |k| {
                        let slot = crate::trees::schematic::trunk_slot_s(k * s + shift, z0, s);
                        let stands = (min_x..=max_x).contains(&slot.0)
                            && (min_z..=max_z).contains(&slot.1)
                            && !editor.under_mapped_crown(slot.0, slot.1)
                            && crate::ground_generation::canopy_verdict(
                                ground,
                                slot.0,
                                slot.1,
                                editor.ground_origin_x,
                                editor.ground_origin_z,
                                spacing,
                                editor.tree_pack.as_deref(),
                                editor.scale,
                            )
                            .1;
                        stands.then_some(slot)
                    })
                })
                .collect()
        });
        for (x, z) in slots {
            bits.set(x, z);
        }
        self.standing_trunks = Some(Arc::new(StandingTrunks {
            bits,
            min: (min_x, min_z),
            max: (max_x, max_z),
        }));
    }

    /// Whether a trunk, mapped or one the canopy map grows, stands within a block of (x, z).
    pub fn trunk_near(&self, x: i32, z: i32) -> bool {
        self.standing_trunks
            .as_ref()
            .and_then(|t| t.within_a_block(x, z, |_, _| true))
            .unwrap_or_else(|| self.keeps_a_pit(x, z, |_, _| false))
    }

    /// Whether land cover keeps (x, z) green: scrub, grass, crops, wetland, moss. Not tree
    /// cover, which takes in the streets its crowns line; the trees themselves are known.
    pub fn green_at(&self, x: i32, z: i32) -> bool {
        use crate::land_cover::{
            LC_CROPLAND, LC_GRASSLAND, LC_MANGROVES, LC_MOSS, LC_SHRUBLAND, LC_WETLAND,
        };
        self.ground.as_ref().is_some_and(|ground| {
            matches!(
                ground.cover_class(self.ground_point(x, z)),
                LC_SHRUBLAND | LC_GRASSLAND | LC_CROPLAND | LC_WETLAND | LC_MANGROVES | LC_MOSS
            )
        })
    }

    /// The trunks `index_standing_trunks` found, to share with the tile editors.
    pub fn standing_trunks(&self) -> Option<Arc<StandingTrunks>> {
        self.standing_trunks.clone()
    }

    /// Sets the trunks found for the area (shared across the main and tile editors).
    pub fn set_standing_trunks(&mut self, trunks: Arc<StandingTrunks>) {
        self.standing_trunks = Some(trunks);
    }

    /// True under the crown of a tree OSM maps.
    #[inline]
    pub fn under_mapped_crown(&self, x: i32, z: i32) -> bool {
        self.mapped_trunks
            .as_ref()
            .is_some_and(|t| t.under_crown(x, z))
    }

    /// On a paving area's own columns: true where a planted area mapped inside it
    /// owns the column.
    #[inline]
    pub fn nested_area_owns(&self, x: i32, z: i32) -> bool {
        self.sealed_surface
            .as_ref()
            .is_some_and(|m| !m.contains(x, z))
    }

    /// Whether the man-made surfaces are known, as `surface_is_sealed` reads them.
    pub fn knows_sealed_surface(&self) -> bool {
        self.sealed_surface.is_some()
    }

    /// True if a man-made surface owns this column, so scattered vegetation
    /// would land on a road, a pitch or a parking lot.
    #[inline]
    pub fn surface_is_sealed(&self, x: i32, z: i32) -> bool {
        self.sealed_surface
            .as_ref()
            .is_some_and(|m| m.contains(x, z))
    }

    /// True if the lanes of a road for vehicles run over this column (footways, paths and
    /// tracks are not counted, nor the parking rows along a kerb).
    #[inline]
    pub fn on_carriageway(&self, x: i32, z: i32) -> bool {
        self.carriageway.as_ref().is_some_and(|m| m.contains(x, z))
    }

    /// True if a sidewalk or path mapped as its own way runs over this column, not a
    /// crossing.
    #[inline]
    pub fn on_mapped_path(&self, x: i32, z: i32) -> bool {
        self.mapped_paths.as_ref().is_some_and(|m| m.contains(x, z))
    }

    /// The carriageway mask, while vegetation and signs are placed.
    pub fn carriageway(&self) -> Option<&crate::floodfill_cache::CoordinateBitmap> {
        self.carriageway.as_deref()
    }

    /// ESA land-cover class at (x, z), or 0 where there is no land cover.
    #[inline]
    pub fn cover_class(&self, x: i32, z: i32) -> u8 {
        self.ground
            .as_ref()
            .map_or(0, |g| g.cover_class(self.ground_point(x, z)))
    }

    /// Whether beach land cover lies within `reach` blocks of (x, z).
    #[inline]
    pub fn near_beach(&self, x: i32, z: i32, reach: f64) -> bool {
        self.ground
            .as_ref()
            .is_some_and(|g| g.beach_within(self.ground_point(x, z), reach))
    }

    /// RESOLVE ecoregion at (x, z), if the area has one there.
    #[inline]
    pub fn ecoregion(&self, x: i32, z: i32) -> Option<crate::ecoregion::Ecoregion> {
        self.ground.as_ref()?.ecoregion(self.ground_point(x, z))
    }

    /// True where the land cover keeps (x, z) as land too steep to hold water, like a gorge wall.
    pub fn is_steep_land(&self, x: i32, z: i32) -> bool {
        self.ground.as_ref().is_some_and(|g| {
            let p = self.ground_point(x, z);
            let cover = g.cover_class(p);
            cover != 0 && cover != crate::land_cover::LC_WATER && g.slope(p) > 4
        })
    }

    /// True if (x, z) is an ESA land-cover water cell (predicts water carved after trees).
    pub fn is_lc_water(&self, x: i32, z: i32) -> bool {
        self.ground.as_ref().is_some_and(|g| {
            g.cover_class(crate::coordinate_system::cartesian::XZPoint::new(
                x - self.ground_origin_x,
                z - self.ground_origin_z,
            )) == crate::land_cover::LC_WATER
        })
    }

    /// Land-cover water, or a lake, river or canal OSM maps where the land cover missed it.
    pub fn is_mapped_water(&self, x: i32, z: i32) -> bool {
        self.is_lc_water(x, z)
            || self
                .ground
                .as_ref()
                .is_some_and(|g| g.inland_water_mapped(self.ground_point(x, z)))
    }

    /// Whether land cover backs a speculative tree at (x, z), one no tag claims.
    /// Tags that do assert trees, like `landuse=forest`, are authoritative and
    /// must not consult this. True without land cover, so those worlds are unchanged.
    pub fn land_cover_backs_trees(&self, x: i32, z: i32) -> bool {
        let Some(ground) = self.ground.as_ref() else {
            return true;
        };
        let coord = self.ground_point(x, z);
        // A measured crown settles it. The tree-cover class is roughly twice as
        // wide as reality, so it only answers where nothing was measured.
        if ground.has_canopy() {
            if let Some(h) = ground.canopy_height_m(coord) {
                return h >= crate::canopy::CANOPY_MIN_M;
            }
        }
        if !ground.has_land_cover() {
            return true;
        }
        matches!(
            ground.cover_class(coord),
            crate::land_cover::LC_TREE_COVER | crate::land_cover::LC_SHRUBLAND
        )
    }

    /// Whether what a road gains past its lanes leaves (x, z) to the ground: land cover keeps
    /// it green, or a mapped tree or one the canopy map grows has its trunk within a block of
    /// it. Parking rows and the second lane of a street pave over neither, so verges keep
    /// their grass and street trees their pits, as the plain road beside them did. A trunk
    /// counts only where it will stand: not on what `paved` says is paved whatever the verge
    /// does, as the road's own lanes, and a canopy one not under a mapped tree's crown,
    /// which the canopy leaves to that tree.
    pub fn keeps_its_ground(&self, x: i32, z: i32, paved: impl Fn(i32, i32) -> bool) -> bool {
        self.ground_kept(x, z, paved, true)
    }

    /// Whether a tree that will stand, mapped or one the canopy map grows, has its trunk
    /// within a block of (x, z): the pit a street tree keeps in a row of parked cars, where
    /// the grass round it does not.
    pub fn keeps_a_pit(&self, x: i32, z: i32, paved: impl Fn(i32, i32) -> bool) -> bool {
        self.ground_kept(x, z, paved, false)
    }

    fn ground_kept(&self, x: i32, z: i32, paved: impl Fn(i32, i32) -> bool, green: bool) -> bool {
        let green_at = |x: i32, z: i32| green && self.green_at(x, z);
        // A canopy tree before a door is refused and would leave its pit empty; a mapped tree
        // stands where it is mapped.
        let at_door = |tx: i32, tz: i32| self.in_door_way(tx, tz) && !self.mapped_trunk_at(tx, tz);
        // Every canopy slot lies in its own lattice cell, so the trunks within a block of
        // (x, z) are the indexed ones among the cells round it.
        if let Some(near) = self
            .standing_trunks
            .as_ref()
            .and_then(|t| t.within_a_block(x, z, |tx, tz| !paved(tx, tz) && !at_door(tx, tz)))
        {
            return near || green_at(x, z);
        }
        if self
            .mapped_trunks
            .as_ref()
            .is_some_and(|t| t.trunk_within(x, z, 1, |tx, tz| !paved(tx, tz)))
        {
            return true;
        }
        let Some(ground) = self.ground.as_ref() else {
            return false;
        };
        if green_at(x, z) {
            return true;
        }
        if !ground.has_canopy() || !ground.has_land_cover() {
            return false;
        }
        let spacing = self.tree_slot_spacing();
        // The trunk slots of the lattice cells around (x, z) that stand within a block of it.
        let mut seen: [(i32, i32); 9] = [(i32::MIN, i32::MIN); 9];
        for (k, (dx, dz)) in (-1..=1)
            .flat_map(|dx| (-1..=1).map(move |dz| (dx, dz)))
            .enumerate()
        {
            let slot = crate::trees::schematic::trunk_slot_s(x + dx, z + dz, spacing);
            if (slot.0 - x).abs() > 1 || (slot.1 - z).abs() > 1 || seen[..k].contains(&slot) {
                continue;
            }
            seen[k] = slot;
            if paved(slot.0, slot.1)
                || self.under_mapped_crown(slot.0, slot.1)
                || at_door(slot.0, slot.1)
            {
                continue;
            }
            let (_, tree) = crate::ground_generation::canopy_verdict(
                ground,
                slot.0,
                slot.1,
                self.ground_origin_x,
                self.ground_origin_z,
                spacing,
                self.tree_pack.as_deref(),
                self.scale,
            );
            if tree {
                return true;
            }
        }
        false
    }

    /// World (x, z) as a point on the shared `Ground` grid.
    #[inline(always)]
    fn ground_point(&self, x: i32, z: i32) -> crate::coordinate_system::cartesian::XZPoint {
        crate::coordinate_system::cartesian::XZPoint::new(
            x - self.ground_origin_x,
            z - self.ground_origin_z,
        )
    }

    /// Side of the lattice cell that holds at most one canopy-decided trunk.
    #[inline(always)]
    pub fn tree_slot_spacing(&self) -> i32 {
        self.tree_pack.as_ref().map_or(5, |p| p.slot_spacing(true))
    }

    /// Tallest crown the canopy map measured within `r` of (x, z): `None` where
    /// nothing there was measured, `Some(None)` where it was measured bare.
    pub fn canopy_top_m(&self, x: i32, z: i32, r: i32) -> Option<Option<u8>> {
        let ground = self.ground.as_ref()?;
        if !ground.has_canopy() {
            return None;
        }
        let mut measured = false;
        let mut top: Option<u8> = None;
        for dz in -r..=r {
            for dx in -r..=r {
                if let Some(h) = ground.canopy_height_m(self.ground_point(x + dx, z + dz)) {
                    measured = true;
                    if h >= crate::canopy::CANOPY_MIN_M {
                        top = top.max(Some(h));
                    }
                }
            }
        }
        measured.then_some(top)
    }

    /// Typical height in metres of the mapped trees the canopy map sees.
    pub fn typical_mapped_height_m(&self) -> Option<f64> {
        self.mapped_trunks
            .as_ref()
            .and_then(|t| t.typical_height_m())
    }

    /// ESA distance-to-shore (BFS capped at 15): 0 = non-water or open water past the
    /// cap, 1 = shore, 2..=15 = inward. So `is_lc_water && distance == 0` is the deep
    /// interior of a large body, never a narrow river.
    pub fn water_distance(&self, x: i32, z: i32) -> u8 {
        self.ground.as_ref().map_or(0, |g| {
            g.water_distance(crate::coordinate_system::cartesian::XZPoint::new(
                x - self.ground_origin_x,
                z - self.ground_origin_z,
            ))
        })
    }

    /// Enables baking per-chunk lighting into Java chunks.
    pub fn set_bake_lighting(&mut self, enabled: bool) {
        self.bake_lighting = enabled;
    }

    /// Java: write `r.X.Z.b_linear` at this zstd level instead of Anvil `.mca`.
    pub fn set_blinear_level(&mut self, level: Option<i32>) {
        self.blinear_level = level;
    }

    /// Java: write only the chunks the area touches and leave the rest to a void generator.
    pub fn set_void_world(&mut self, enabled: bool) {
        self.void_world = enabled;
    }

    pub fn set_game_settings(
        &mut self,
        mode: crate::args::GameMode,
        world_time: i64,
        mob_spawning: crate::args::MobSpawning,
    ) {
        self.game_mode = mode;
        self.world_time = world_time;
        self.mob_spawning = mob_spawning;
    }

    /// Bedrock only: enable the starting map that reveals the world as the player explores.
    pub fn set_start_with_map(&mut self, enabled: bool) {
        self.start_with_map = enabled;
    }

    /// Bedrock only: the packs that run the moving vehicles, written into the world on save.
    pub fn set_bedrock_addon(&mut self, addon: crate::bedrock_addon::Addon) {
        self.bedrock_addon = Some(addon);
    }

    /// Bedrock only: the options the staging folder is sized for.
    pub fn set_size_options(&mut self, options: crate::world_utils::WorldSizeOptions) {
        self.size_options = options;
    }

    pub(crate) fn set_rides(&mut self, rides: Arc<crate::datapack::RideMap>) {
        self.rides = Some(rides);
    }

    pub(crate) fn rides_enabled(&self) -> bool {
        self.rides.is_some()
    }

    /// Check the full selection, including its outline, not the current tile's halo.
    pub(crate) fn ride_in_bounds(&self, x: i32, z: i32) -> bool {
        self.rides
            .as_ref()
            .is_some_and(|map| map.area.contains(&XZPoint::new(x, z)))
    }

    pub(crate) fn add_ride(&self, kind: u8, id: u64, ride: crate::datapack::rides::Ride) {
        if let Some(map) = &self.rides {
            map.insert(kind, id, ride);
        }
    }

    /// Enable Java display entities (independent of the Signage setting).
    pub fn set_map_decals(&mut self, enabled: bool) {
        self.map_decals = enabled;
    }

    /// Attach the signage context (decal registry, styles, intersections).
    pub fn set_signage(&mut self, ctx: Arc<crate::element_processing::signage::SignageContext>) {
        self.signage = Some(ctx);
    }

    /// Whether a tree already stands in the slot at (x, z).
    pub fn tree_slot_taken(&self, x: i32, z: i32) -> bool {
        self.tree_slots.contains(&(x, z))
    }

    /// Claims the trunk slot (x, z); false when a tree already stands in it.
    pub fn claim_tree_slot(&mut self, x: i32, z: i32) -> bool {
        self.tree_slots.insert((x, z))
    }

    /// Keeps the cell (x, z) before a door clear of tree trunks.
    pub fn keep_door_way(&mut self, x: i32, z: i32) {
        self.door_ways.insert((x, z));
    }

    /// Whether (x, z) lies before a door.
    pub fn in_door_way(&self, x: i32, z: i32) -> bool {
        self.door_ways.contains(&(x, z))
    }

    /// Keeps the cells within two of a door node clear, its outside unknown.
    pub fn keep_door_way_around(&mut self, x: i32, z: i32) {
        for d in 1..=2 {
            for (a, b) in [(d, 0), (-d, 0), (0, d), (0, -d)] {
                self.keep_door_way(x + a, z + b);
            }
        }
        for (a, b) in [(1, 1), (1, -1), (-1, 1), (-1, -1)] {
            self.keep_door_way(x + a, z + b);
        }
    }

    /// Leave this entrance to the building that planned its doorway.
    pub fn claim_building_door(&mut self, x: i32, z: i32) {
        self.building_doors.insert((x, z));
    }

    /// Whether a building already handled the door at this outline node.
    pub fn building_owns_door(&self, x: i32, z: i32) -> bool {
        self.building_doors.contains(&(x, z))
    }

    pub fn set_replaced_doors(&mut self, doors: Arc<FnvHashSet<u64>>) {
        self.replaced_doors = Some(doors);
    }

    /// Whether door node `id` lies on a building a landmark replaces.
    pub fn door_replaced(&self, id: u64) -> bool {
        self.replaced_doors
            .as_ref()
            .is_some_and(|d| d.contains(&id))
    }

    pub fn set_ground_marks_only(&mut self, on: bool) {
        self.ground_marks_only = on;
    }

    pub fn ground_marks_only(&self) -> bool {
        self.ground_marks_only
    }

    /// Strict bounds of a tile editor (inclusive), used by placements that must run in
    /// exactly one tile even though the element is processed by every tile it overlaps.
    pub fn set_strict_bounds(&mut self, min_x: i32, min_z: i32, max_x: i32, max_z: i32) {
        self.strict_bounds = Some((min_x, min_z, max_x, max_z));
    }

    /// The columns this editor covers: min x, min z, max x, max z.
    pub fn bounds(&self) -> (i32, i32, i32, i32) {
        (
            self.xzbbox.min_x(),
            self.xzbbox.min_z(),
            self.xzbbox.max_x(),
            self.xzbbox.max_z(),
        )
    }

    /// Whether a column lies inside this editor, where its writes land.
    #[inline]
    pub fn in_bounds(&self, x: i32, z: i32) -> bool {
        self.xzbbox.contains(&XZPoint::new(x, z))
    }

    /// True if this editor is the single owner of (x, z): always for the main editor, and
    /// inside the strict tile bounds for a tile editor.
    #[inline]
    pub fn owns(&self, x: i32, z: i32) -> bool {
        match self.strict_bounds {
            None => true,
            Some((min_x, min_z, max_x, max_z)) => {
                x >= min_x && x <= max_x && z >= min_z && z <= max_z
            }
        }
    }

    pub fn set_traffic_signals(
        &mut self,
        index: Arc<crate::element_processing::traffic_lights::SignalIndex>,
    ) {
        self.traffic_signals = Some(index);
    }

    pub fn traffic_signals(
        &self,
    ) -> Option<Arc<crate::element_processing::traffic_lights::SignalIndex>> {
        self.traffic_signals.clone()
    }

    pub fn set_crossings(
        &mut self,
        plan: Arc<crate::element_processing::level_crossings::CrossingPlan>,
    ) {
        self.crossings = Some(plan);
    }

    pub fn crossings(
        &self,
    ) -> Option<Arc<crate::element_processing::level_crossings::CrossingPlan>> {
        self.crossings.clone()
    }

    pub fn set_car_network(&mut self, net: Arc<crate::element_processing::cars::CarNetwork>) {
        self.car_network = Some(net);
    }

    pub fn car_network(&self) -> Option<Arc<crate::element_processing::cars::CarNetwork>> {
        self.car_network.clone()
    }

    /// Detaches the signage context, so the caller can hold the only handle.
    pub fn take_signage(
        &mut self,
    ) -> Option<Arc<crate::element_processing::signage::SignageContext>> {
        self.signage.take()
    }

    /// Only Minecraft exports with signage enabled receive a registry.
    pub fn signage(&self) -> Option<Arc<crate::element_processing::signage::SignageContext>> {
        self.signage.clone()
    }

    /// Skip placement altogether when the pre-pass was disabled.
    #[inline]
    pub fn signage_enabled(&self) -> bool {
        self.signage.is_some()
    }

    /// Cell the frame occupies for a decal on the given face of block (bx, abs_y, bz).
    /// facing: 0=down, 1=up, 2=north, 3=south, 4=west, 5=east.
    fn decal_frame_cell(bx: i32, abs_y: i32, bz: i32, facing: i8) -> (i32, i32, i32) {
        match facing {
            0 => (bx, abs_y - 1, bz),
            1 => (bx, abs_y + 1, bz),
            3 => (bx, abs_y, bz + 1),
            4 => (bx - 1, abs_y, bz),
            5 => (bx + 1, abs_y, bz),
            _ => (bx, abs_y, bz - 1),
        }
    }

    /// True if the cell holds nothing a sign could not sit in front of (air, plants, snow).
    pub fn cell_open_at(&self, x: i32, abs_y: i32, z: i32) -> bool {
        self.cell_is_open(x, abs_y, z)
    }

    pub(crate) fn place_shop_sign(&mut self, sign: ShopSign) {
        if self.strict_bounds.is_some() && sign.near_tile_edge(self) {
            self.shop_signs.push(sign);
        } else {
            sign.place(self);
        }
    }

    fn frame_faces(&self, x: i32, y: i32, z: i32) -> u8 {
        self.world
            .get_region(x >> 9, z >> 9)
            .and_then(|r| r.frame_cells.get(&(x, y, z)))
            .copied()
            .unwrap_or(0)
    }

    /// True if a decal frame already hangs here.
    pub fn cell_has_frame(&self, x: i32, abs_y: i32, z: i32) -> bool {
        self.frame_faces(x, abs_y, z) != 0
    }

    /// Two Java frames can meet in the same cell on different faces. On
    /// Bedrock a frame occupies a whole block, regardless of its facing.
    fn frame_slot_free(&self, x: i32, y: i32, z: i32, facing: i8) -> bool {
        let faces = self.frame_faces(x, y, z);
        (0..=5).contains(&facing)
            && (faces == 0
                || (self.format != WorldFormat::BedrockMcWorld && faces & (1 << facing) == 0))
    }

    /// Whether Java entities (item frame decals, facade panels) are written.
    #[inline]
    pub fn map_decals_enabled(&self) -> bool {
        self.map_decals
    }

    /// True if the cell holds nothing a sign could not sit in front of (air, plants, snow).
    fn cell_is_open(&self, x: i32, abs_y: i32, z: i32) -> bool {
        match self.world.get_block(x, abs_y, z) {
            None => true,
            Some(b) if b == AIR => true,
            Some(b) => is_passable_cover(b.name()),
        }
    }

    /// One map decal. facing 0..=5 (down, up, N, S, W, E), rotation in eighth turns.
    /// False when the frame cell is inside terrain, or a block if `require_air`.
    #[allow(clippy::too_many_arguments)]
    pub fn place_map_decal_ex(
        &mut self,
        bx: i32,
        abs_y: i32,
        bz: i32,
        facing: i8,
        map_id: i32,
        rotation: i8,
        glow: bool,
        require_air: bool,
    ) -> bool {
        let (fx, fy, fz) = Self::decal_frame_cell(bx, abs_y, bz, facing);
        if !self.xzbbox.contains(&XZPoint::new(fx, fz)) || self.is_region_flushed(fx, fz) {
            return false;
        }

        // Skip a face whose cell sits in the terrain; that frame would be culled on load.
        let rel_y = fy - self.get_absolute_y(fx, 0, fz);
        if rel_y < 1 {
            return false;
        }
        if !self.frame_slot_free(fx, fy, fz, facing) {
            return false;
        }
        if require_air && !self.cell_is_open(fx, fy, fz) {
            return false;
        }

        let mut components = HashMap::new();
        components.insert("minecraft:map_id".to_string(), Value::Int(map_id));
        let mut item = HashMap::new();
        item.insert(
            "id".to_string(),
            Value::String("minecraft:filled_map".to_string()),
        );
        item.insert("count".to_string(), Value::Int(1));
        item.insert("components".to_string(), Value::Compound(components));

        let mut extra = HashMap::new();
        extra.insert("Facing".to_string(), Value::Byte(facing));
        extra.insert(
            "ItemRotation".to_string(),
            Value::Byte(rotation.rem_euclid(8)),
        );
        extra.insert("Item".to_string(), Value::Compound(item));
        extra.insert("ItemDropChance".to_string(), Value::Float(0.0));
        extra.insert("Fixed".to_string(), Value::Byte(1));
        extra.insert("Invisible".to_string(), Value::Byte(1));
        extra.insert("TileX".to_string(), Value::Int(fx));
        extra.insert("TileY".to_string(), Value::Int(fy));
        extra.insert("TileZ".to_string(), Value::Int(fz));
        extra.insert(
            "block_pos".to_string(),
            Value::List(vec![Value::Int(fx), Value::Int(fy), Value::Int(fz)]),
        );

        let id = if glow {
            "minecraft:glow_item_frame"
        } else {
            "minecraft:item_frame"
        };
        self.add_entity(id, fx, rel_y, fz, Some(extra));
        let region = self.world.get_or_create_region(fx >> 9, fz >> 9);
        *region.frame_cells.entry((fx, fy, fz)).or_default() |= 1 << facing;
        true
    }

    /// One item display entity at an exact position, for the facade photo
    /// panels. Not a hanging entity: it sits wherever `Pos` puts it, which is
    /// a sub-block point off the wall plane, so the caller owns the whole
    /// placement and this only writes it.
    ///
    /// `seed` separates two displays whose `Pos` falls in the same block, which
    /// is all the UUID is built from; two panels meeting at a corner would
    /// otherwise get the same UUID and the game would keep one of them.
    /// `extra` carries the display's own tags. False outside the editor's area
    /// or in a region already flushed to disk.
    pub fn add_item_display(
        &mut self,
        x: f64,
        abs_y: f64,
        z: f64,
        seed: i64,
        extra: HashMap<String, Value>,
    ) -> bool {
        self.add_entity_exact("minecraft:item_display", x, abs_y, z, seed, extra)
    }

    /// `add_item_display` for a block display, which draws a scaled block model.
    pub fn add_block_display(
        &mut self,
        x: f64,
        abs_y: f64,
        z: f64,
        seed: i64,
        extra: HashMap<String, Value>,
    ) -> bool {
        self.add_entity_exact("minecraft:block_display", x, abs_y, z, seed, extra)
    }

    /// An entity of any kind at an exact position, with `extra` as its own tags.
    pub fn add_entity_exact(
        &mut self,
        id: &str,
        x: f64,
        abs_y: f64,
        z: f64,
        seed: i64,
        mut extra: HashMap<String, Value>,
    ) -> bool {
        let (bx, bz) = (x.floor() as i32, z.floor() as i32);
        if !self.xzbbox.contains(&XZPoint::new(bx, bz)) || self.is_region_flushed(bx, bz) {
            return false;
        }
        // add_entity_seeded works in ground-relative Y and would centre Pos on
        // the block; the exact position goes in as an override.
        let rel_y = abs_y.floor() as i32 - self.get_absolute_y(bx, 0, bz);
        extra.insert(
            "Pos".to_string(),
            Value::List(vec![
                Value::Double(x),
                Value::Double(abs_y),
                Value::Double(z),
            ]),
        );
        self.add_entity_seeded(id, bx, rel_y, bz, seed, Some(extra));
        true
    }

    /// Every item display currently in the world, as its raw NBT compound.
    #[cfg(test)]
    pub fn item_displays(&self) -> Vec<HashMap<String, Value>> {
        self.entities_of("minecraft:item_display")
    }

    /// Every entity of one kind currently in the world, as its raw NBT compound.
    #[cfg(test)]
    pub fn entities_of(&self, kind: &str) -> Vec<HashMap<String, Value>> {
        let mut out = Vec::new();
        for region in self.world.regions.values() {
            for chunk in region.chunks.values() {
                for e in chunk.decoded_entities().expect("entities read back") {
                    if matches!(e.get("id"), Some(Value::String(id)) if id == kind) {
                        out.push(e);
                    }
                }
            }
        }
        out
    }

    /// Places a registered decal on one face of a block. Multi-tile keys are laid out with
    /// this block behind the viewer's top-left tile; see `place_decal_panel`.
    pub fn place_decal(
        &mut self,
        bx: i32,
        abs_y: i32,
        bz: i32,
        facing: i8,
        key: &crate::decals::DecalKey,
    ) -> bool {
        self.place_decal_panel(bx, abs_y, bz, facing, key, false, false)
    }

    /// A multi-tile decal anchored at the viewer's top-left tile, running right and down.
    /// Nothing is placed unless every tile has an open frame cell.
    #[allow(clippy::too_many_arguments)]
    pub fn place_decal_panel(
        &mut self,
        bx: i32,
        abs_y: i32,
        bz: i32,
        facing: i8,
        key: &crate::decals::DecalKey,
        glow: bool,
        require_hosts: bool,
    ) -> bool {
        let Some(entry) = self.signage().and_then(|s| s.registry.get(key)) else {
            return false;
        };
        let (rx, rz, down_dy, floor_rz) = Self::panel_axes(facing);
        // Every tile must be placeable before any is written.
        if !self.decal_panel_fits_hosts(bx, abs_y, bz, facing, key, require_hosts) {
            return false;
        }
        for r in 0..entry.rows as i32 {
            for c in 0..entry.cols as i32 {
                let (hx, hy, hz) = if facing <= 1 {
                    (bx + rx * c, abs_y, bz + floor_rz * r)
                } else {
                    (bx + rx * c, abs_y + down_dy * r, bz + rz * c)
                };
                self.place_map_decal_ex(
                    hx,
                    hy,
                    hz,
                    facing,
                    entry.tile_id(c as u32, r as u32),
                    0,
                    glow,
                    false,
                );
            }
        }
        true
    }

    /// Whether `place_decal_panel` would hang the panel, its hosts not built yet: for a
    /// caller to check before it builds them.
    pub fn decal_panel_fits(
        &self,
        bx: i32,
        abs_y: i32,
        bz: i32,
        facing: i8,
        key: &crate::decals::DecalKey,
    ) -> bool {
        self.decal_panel_fits_hosts(bx, abs_y, bz, facing, key, false)
    }

    fn decal_panel_fits_hosts(
        &self,
        bx: i32,
        abs_y: i32,
        bz: i32,
        facing: i8,
        key: &crate::decals::DecalKey,
        require_hosts: bool,
    ) -> bool {
        let Some(entry) = self.signage().and_then(|s| s.registry.get(key)) else {
            return false;
        };
        let (rx, rz, down_dy, floor_rz) = Self::panel_axes(facing);
        for r in 0..entry.rows as i32 {
            for c in 0..entry.cols as i32 {
                let (hx, hy, hz) = if facing <= 1 {
                    (bx + rx * c, abs_y, bz + floor_rz * r)
                } else {
                    (bx + rx * c, abs_y + down_dy * r, bz + rz * c)
                };
                let (fx, fy, fz) = Self::decal_frame_cell(hx, hy, hz, facing);
                if !self.xzbbox.contains(&XZPoint::new(fx, fz)) || self.is_region_flushed(fx, fz) {
                    return false;
                }
                if fy - self.get_absolute_y(fx, 0, fz) < 1 || !self.cell_is_open(fx, fy, fz) {
                    return false;
                }
                if !self.frame_slot_free(fx, fy, fz, facing) {
                    return false;
                }
                if require_hosts && self.cell_is_open(hx, hy, hz) {
                    return false;
                }
            }
        }
        true
    }

    /// The faces a block shows a viewer looking along a diagonal, left and right, where
    /// `right` is the step to the block on the viewer's right.
    pub fn folded_facings(right: (i32, i32)) -> [i8; 2] {
        // The viewer looks along (right.1, -right.0) and sees the faces against that.
        let along_x = Self::facing_for_normal(-right.1, 0);
        let along_z = Self::facing_for_normal(0, right.0);
        if right.0 * right.1 < 0 {
            [along_z, along_x]
        } else {
            [along_x, along_z]
        }
    }

    /// The host block and face of tile (c, r) of a folded panel whose top-left block is given.
    fn folded_tile(
        (bx, abs_y, bz): (i32, i32, i32),
        right: (i32, i32),
        c: i32,
        r: i32,
    ) -> (i32, i32, i32, i8) {
        let k = c / 2;
        let facing = Self::folded_facings(right)[(c % 2) as usize];
        (bx + right.0 * k, abs_y - r, bz + right.1 * k, facing)
    }

    /// Whether `place_folded_panel` would hang the panel, its hosts not built yet.
    pub fn folded_panel_fits(
        &self,
        top_left: (i32, i32, i32),
        right: (i32, i32),
        key: &crate::decals::DecalKey,
    ) -> bool {
        let Some(entry) = self.signage().and_then(|s| s.registry.get(key)) else {
            return false;
        };
        // The inner corners of a folded display share frame cells.
        if self.format == WorldFormat::BedrockMcWorld {
            return false;
        }
        (0..entry.rows as i32).all(|r| {
            (0..entry.cols as i32).all(|c| {
                let (hx, hy, hz, facing) = Self::folded_tile(top_left, right, c, r);
                let (fx, fy, fz) = Self::decal_frame_cell(hx, hy, hz, facing);
                self.xzbbox.contains(&XZPoint::new(fx, fz))
                    && !self.is_region_flushed(fx, fz)
                    && fy - self.get_absolute_y(fx, 0, fz) >= 1
                    && self.cell_is_open(fx, fy, fz)
                    && self.frame_slot_free(fx, fy, fz, facing)
            })
        })
    }

    /// Hangs a folded guide panel on blocks set corner to corner, two tiles to a block. All
    /// or nothing, like `place_decal_panel`.
    pub fn place_folded_panel(
        &mut self,
        top_left: (i32, i32, i32),
        right: (i32, i32),
        key: &crate::decals::DecalKey,
    ) -> bool {
        let Some(entry) = self.signage().and_then(|s| s.registry.get(key)) else {
            return false;
        };
        if !self.folded_panel_fits(top_left, right, key) {
            return false;
        }
        for r in 0..entry.rows as i32 {
            for c in 0..entry.cols as i32 {
                let (hx, hy, hz, facing) = Self::folded_tile(top_left, right, c, r);
                let id = entry.tile_id(c as u32, r as u32);
                self.place_map_decal_ex(hx, hy, hz, facing, id, 0, false, false);
            }
        }
        true
    }

    /// Viewer's right, the Y row step for walls, and the Z row step for floors.
    fn panel_axes(facing: i8) -> (i32, i32, i32, i32) {
        match facing {
            0 | 1 => (1, 0, 0, 1),
            2 => (-1, 0, -1, 0),
            3 => (1, 0, -1, 0),
            4 => (0, 1, -1, 0),
            _ => (0, -1, -1, 0),
        }
    }

    /// Host block behind the viewer's-left tile of a `cols`-wide wall panel centred on
    /// (cx, cz), for a frame `facing` the viewer. Even widths lean toward the viewer's left.
    pub fn panel_left_anchor(cx: i32, cz: i32, facing: i8, cols: i32) -> (i32, i32) {
        let (rx, rz, _, _) = Self::panel_axes(facing);
        let half = (cols - 1) / 2;
        (cx - rx * half, cz - rz * half)
    }

    /// Item frame facing byte for an outward normal snapped to an axis.
    pub fn facing_for_normal(nx: i32, nz: i32) -> i8 {
        if nx.abs() >= nz.abs() {
            if nx >= 0 {
                5
            } else {
                4
            }
        } else if nz >= 0 {
            3
        } else {
            2
        }
    }

    /// Every item frame currently in the world, for tests that check decal placement.
    #[cfg(test)]
    pub fn item_frames(&self) -> Vec<PlacedFrame> {
        let mut out = Vec::new();
        for region in self.world.regions.values() {
            for chunk in region.chunks.values() {
                for e in chunk.decoded_entities().expect("entities read back") {
                    let is_frame = matches!(e.get("id"), Some(Value::String(id))
                        if id == "minecraft:item_frame" || id == "minecraft:glow_item_frame");
                    if !is_frame {
                        continue;
                    }
                    let int = |k: &str| match e.get(k) {
                        Some(Value::Int(v)) => Some(*v),
                        _ => None,
                    };
                    let map_id = match e.get("Item") {
                        Some(Value::Compound(item)) => match item.get("components") {
                            Some(Value::Compound(c)) => match c.get("minecraft:map_id") {
                                Some(Value::Int(v)) => Some(*v),
                                _ => None,
                            },
                            _ => None,
                        },
                        _ => None,
                    };
                    if let (Some(x), Some(y), Some(z), Some(map_id)) =
                        (int("TileX"), int("TileY"), int("TileZ"), map_id)
                    {
                        out.push(PlacedFrame { x, y, z, map_id });
                    }
                }
            }
        }
        out
    }

    /// Choose which bundled schematic props (cars, boats, cranes, ...) are placed.
    pub fn set_props(&mut self, props: crate::structures::PropSet) {
        self.props = props;
    }

    /// True if this family of bundled schematic props should be placed.
    pub fn place_prop(&self, prop: crate::structures::Prop) -> bool {
        self.props.has(prop)
    }

    /// Returns the current world format
    #[allow(dead_code)]
    pub fn format(&self) -> WorldFormat {
        self.format
    }

    pub(crate) fn into_tile(self) -> TileOutput {
        TileOutput {
            world: self.world,
            shop_signs: self.shop_signs,
        }
    }

    #[cfg(test)]
    pub(crate) fn into_world(self) -> WorldToModify {
        self.world
    }

    /// Deterministic content hash of the world (see `WorldToModify::content_hash`).
    pub fn content_hash(&self) -> u64 {
        self.world.content_hash()
    }

    /// Deterministic hash of one region (see `WorldToModify::region_content_hash`).
    pub fn region_content_hash(&self, rx: i32, rz: i32) -> u64 {
        self.world.region_content_hash(rx, rz)
    }

    /// Region keys currently resident in memory (not yet flushed to disk).
    pub(crate) fn resident_region_keys(&self) -> Vec<(i32, i32)> {
        self.world.regions.keys().copied().collect()
    }

    /// Attach a map preview accumulator, fed as regions are saved/flushed.
    pub fn set_preview(&mut self, preview: Arc<crate::map_renderer::PreviewAccumulator>) {
        self.preview = Some(preview);
    }

    /// Attach a voxy LOD writer, fed alongside the region files and finalized
    /// once every region has been written.
    pub fn set_voxy(&mut self, voxy: Arc<crate::voxy::VoxyWriter>) {
        self.voxy = Some(voxy);
    }

    /// Attach a Distant Horizons LOD writer, fed and finalized like voxy's.
    pub fn set_dh(&mut self, dh: Arc<crate::distant_horizons::DhWriter>) {
        self.dh = Some(dh);
    }

    /// Owned, `Send` context for writing regions off the merge thread.
    pub(crate) fn region_write_ctx(&self) -> java::RegionWriteCtx {
        java::RegionWriteCtx::new(
            self.world_dir.clone(),
            self.llbbox,
            self.ground.clone(),
            self.bake_lighting,
            self.void_world,
            self.preview.clone(),
            self.voxy.clone(),
            self.dh.clone(),
            self.region_write_mode(),
            (self.ground_origin_x, self.ground_origin_z),
        )
        .with_blinear(self.blinear_level)
    }

    /// Evict one region (stream-to-disk): hand it to the background `worker` for
    /// compaction + serialization, then record it so any later stray write is
    /// dropped by the guard. Only marks the region flushed once the worker has
    /// accepted it; if the handoff fails the region is restored to RAM and the
    /// worker's real write error is surfaced. Java-only; `Ok(true)` if evicted.
    pub(crate) fn flush_region_via(
        &mut self,
        worker: &FlushWorker,
        rx: i32,
        rz: i32,
    ) -> Result<bool, String> {
        if self.format != WorldFormat::JavaAnvil {
            return Ok(false);
        }
        if self.world.regions.contains_key(&(rx, rz)) {
            self.flood_region(rx, rz);
            self.probe_region(rx, rz);
        }
        let Some(region) = self.world.regions.remove(&(rx, rz)) else {
            return Ok(false);
        };
        match worker.send(rx, rz, region) {
            Ok(()) => {
                self.flushed_regions.insert((rx, rz));
                self.world.cleared.remove(&(rx, rz));
                Ok(true)
            }
            Err((region, err)) => {
                self.world.regions.insert((rx, rz), region);
                Err(err)
            }
        }
    }

    /// Merge another WorldToModify into this editor's world with authoritative bounds.
    /// Blocks within the authoritative region always overwrite; blocks outside only
    /// write if the target position is currently AIR (empty).
    pub(crate) fn merge_tile(
        &mut self,
        tile: TileOutput,
        auth_min_x: i32,
        auth_min_z: i32,
        auth_max_x: i32,
        auth_max_z: i32,
    ) {
        self.world
            .merge(tile.world, auth_min_x, auth_min_z, auth_max_x, auth_max_z);
        // Workers cannot see each other's frames. Check each whole panel
        // against the merged reservations before this region can be flushed.
        for sign in tile.shop_signs {
            sign.place(self);
        }
    }

    pub fn set_geo_extent(&mut self, area: &XZBBox) {
        self.geo_extent = Some([area.min_x(), area.min_z(), area.max_x(), area.max_z()]);
    }

    pub fn set_mercator(&mut self, mercator: Option<crate::projection::WebMercatorProjection>) {
        self.mercator = mercator;
    }

    /// Latitude/longitude under a block: turned back onto the map in a turned world, then
    /// through the Mercator inverse, or laid on the area's bbox in the local projection.
    pub fn geo_at(&self, x: i32, z: i32) -> (f64, f64) {
        let ((fx, fz), [x0, z0, x1, z1]) = self
            .ground
            .as_ref()
            .and_then(|g| g.unturned(x, z))
            .unwrap_or_else(|| {
                let b = self.xzbbox;
                (
                    (f64::from(x), f64::from(z)),
                    self.geo_extent
                        .unwrap_or([b.min_x(), b.min_z(), b.max_x(), b.max_z()]),
                )
            });
        if let Some(p) = self.mercator {
            return (p.lat_for_z(fz + 0.5), p.lon_for_x(fx + 0.5));
        }
        let share = |v: f64, lo: i32, hi: i32| {
            ((v - f64::from(lo) + 0.5) / f64::from(hi - lo + 1)).clamp(0.0, 1.0)
        };
        let (lo, hi) = (self.llbbox.min(), self.llbbox.max());
        (
            hi.lat() - share(fz, z0, z1) * (hi.lat() - lo.lat()),
            lo.lng() + share(fx, x0, x1) * (hi.lng() - lo.lng()),
        )
    }

    /// Calculate the absolute Y position from a ground-relative offset
    #[inline(always)]
    pub fn get_absolute_y(&self, x: i32, y_offset: i32, z: i32) -> i32 {
        self.get_ground_level(x, z) + y_offset
    }

    /// The area's bbox, or in a piece of a job the whole job's.
    fn anchor_bbox(&self) -> &LLBBox {
        self.ground
            .as_ref()
            .and_then(|g| g.anchor())
            .unwrap_or(&self.llbbox)
    }

    /// Latitude/longitude the area's regional styles are taken at: the bbox centre.
    pub fn geo_anchor(&self) -> (f64, f64) {
        let b = self.anchor_bbox();
        (
            (b.min().lat() + b.max().lat()) / 2.0,
            (b.min().lng() + b.max().lng()) / 2.0,
        )
    }

    /// Climate under a block when `--climate-mode per-position` reads it per block.
    pub fn local_climate(&self, x: i32, z: i32) -> Option<crate::climate::Climate> {
        self.ground.as_ref()?.local_climate(self.ground_point(x, z))
    }

    /// Köppen climate class of the generated area, taken at the bbox centre.
    pub fn climate(&self) -> crate::climate::Climate {
        crate::climate::Climate::classify(self.anchor_bbox())
    }

    /// Blocks per real metre of terrain height, `None` without elevation or with a bent top.
    pub fn elevation_blocks_per_meter(&self) -> Option<f64> {
        let affine = self.ground.as_ref()?.elevation_affine()?;
        affine.soft_top.is_none().then_some(affine.blocks_per_meter)
    }

    /// Get the effective ground level at a world coordinate.
    ///
    /// Checks the road-surface override map first so that a later
    /// `ground_generation` pass will build terrain matching the road's
    /// flattened cross-section. Falls back to `Ground::level` otherwise.
    ///
    /// The `is_empty` guard matters: this function is called per-block
    /// during element processing, so every element placed before highways
    /// run (most elements in small bboxes, all non-road elements before
    /// priority-ordering kicks highways to the front) would otherwise pay
    /// a hash + bucket-probe per call even though the map is empty.
    #[inline(always)]
    pub fn get_ground_level(&self, x: i32, z: i32) -> i32 {
        if !self.road_surface_overrides.is_empty() {
            if let Some(y) = self.road_surface_overrides.get(x, z) {
                return y;
            }
        }
        let terrain = if let Some(ground) = &self.ground {
            ground.level(XZPoint::new(
                x - self.ground_origin_x,
                z - self.ground_origin_z,
            ))
        } else {
            0 // Default ground level if no terrain data
        };
        // A sunk street without a recorded level lies a block below the terrain.
        terrain - i32::from(self.on_sunk_street(x, z))
    }

    /// True if no orthogonal neighbour sits lower, so a surface water source here stays boxed in and can't flow downhill.
    pub fn water_source_is_enclosed(&self, x: i32, z: i32) -> bool {
        let base = self.get_ground_level(x, z);
        self.get_ground_level(x + 1, z) >= base
            && self.get_ground_level(x - 1, z) >= base
            && self.get_ground_level(x, z + 1) >= base
            && self.get_ground_level(x, z - 1) >= base
    }

    /// Raw terrain elevation at world (x, z) via the ground origin (correct in tile editors, unlike get_min_coords); None without elevation data.
    pub fn terrain_level(&self, x: i32, z: i32) -> Option<i32> {
        self.ground.as_ref().map(|g| {
            g.level(XZPoint::new(
                x - self.ground_origin_x,
                z - self.ground_origin_z,
            ))
        })
    }

    /// Terrain slope at world (x, z) in `Ground::slope` units; None without elevation data.
    pub fn terrain_slope(&self, x: i32, z: i32) -> Option<i32> {
        self.ground
            .as_ref()
            .map(|g| g.slope(self.ground_point(x, z)))
    }

    /// The rise across the column along x and along z, in blocks.
    pub fn terrain_gradient(&self, x: i32, z: i32) -> (f64, f64) {
        self.ground.as_ref().map_or((0.0, 0.0), |g| {
            g.slope_and_gradient(self.ground_point(x, z)).1
        })
    }

    /// `Ground::convexity` at world (x, z); None without elevation data.
    pub fn terrain_convexity(&self, x: i32, z: i32) -> Option<f64> {
        self.ground
            .as_ref()
            .map(|g| g.convexity(self.ground_point(x, z)))
    }

    /// `terrain_level` before rounding to a whole block.
    pub fn terrain_level_exact(&self, x: i32, z: i32) -> Option<f64> {
        self.ground.as_ref().map(|g| {
            g.level_exact(XZPoint::new(
                x - self.ground_origin_x,
                z - self.ground_origin_z,
            ))
        })
    }

    /// Register a flattened ground Y for a road cell. See
    /// `road_surface_overrides` for the full rationale; in short: wide roads
    /// choose a single Y per cross-section so all lateral blocks sit flat,
    /// and the override lets the later ground pass fill below / cut above to
    /// match, yielding natural embankments/cuts instead of floating strips.
    ///
    /// Last writer wins — acceptable because road placements for the same
    /// cell come from overlapping stamps of adjacent centerline points whose
    /// target Ys differ by at most ~1 block.
    #[inline]
    pub fn register_road_surface_y(&mut self, x: i32, z: i32, y: i32) {
        self.road_surface_overrides.insert(x, z, y);
    }

    /// The ground Y a road, track or cut has set for this cell, if any.
    #[inline]
    pub fn surface_override(&self, x: i32, z: i32) -> Option<i32> {
        if self.road_surface_overrides.is_empty() {
            return None;
        }
        self.road_surface_overrides.get(x, z)
    }

    /// Record a bridge pier or pylon column standing on the terrain at (x, z).
    #[inline]
    pub fn register_support_column(&mut self, x: i32, z: i32, block: Block) {
        self.support_columns.insert((x, z), block);
    }

    /// Record a hedge standing at (x, z).
    #[inline]
    pub fn register_hedge(&mut self, x: i32, z: i32) {
        self.hedge_columns.insert((x, z));
    }

    /// Record a mapped barrier (a hedge, fence or wall) standing at (x, z).
    #[inline]
    pub fn register_barrier(&mut self, x: i32, z: i32) {
        self.barrier_columns.insert((x, z));
    }

    /// Whether a mapped barrier stands at (x, z).
    #[inline]
    pub fn is_barrier(&self, x: i32, z: i32) -> bool {
        !self.barrier_columns.is_empty() && self.barrier_columns.contains(&(x, z))
    }

    /// Mark column (x, z) as `kind`, to the nearest few blocks.
    pub fn mark_ground(&mut self, kind: GroundMark, x: i32, z: i32) {
        let bbox = self.xzbbox;
        self.ground_marks[kind as usize]
            .get_or_insert_with(|| crate::floodfill_cache::CoarseMask::new(bbox))
            .set(x, z);
    }

    /// The marks of `kind` made so far, if any.
    #[inline]
    pub fn ground_marks(&self, kind: GroundMark) -> Option<&crate::floodfill_cache::CoarseMask> {
        self.ground_marks[kind as usize].as_ref()
    }

    /// Whether (x, z) lies on a mown lawn: a park's, outside any wild area mapped in it.
    #[inline]
    pub fn is_lawn(&self, x: i32, z: i32) -> bool {
        let marked = |kind| self.ground_marks(kind).is_some_and(|m| m.contains(x, z));
        marked(GroundMark::Lawn) && !marked(GroundMark::Wild)
    }

    /// Shares the commercial land and streets the gardens read.
    pub fn set_garden_land(&mut self, land: Arc<GardenLand>) {
        self.garden_land = Some(land);
    }

    /// The commercial land and streets the gardens read, if set.
    #[inline]
    pub fn garden_land(&self) -> Option<&GardenLand> {
        self.garden_land.as_deref()
    }

    /// Drops this editor's share of the garden land once the ground is laid.
    pub fn release_garden_land(&mut self) {
        self.garden_land = None;
    }

    /// The land cover class under (x, z), when the run has land cover.
    pub fn land_cover_class(&self, x: i32, z: i32) -> Option<u8> {
        let ground = self.ground.as_ref().filter(|g| g.has_land_cover())?;
        Some(ground.cover_class(self.ground_point(x, z)))
    }

    /// Shares the record of where rails were laid (across the main and tile editors).
    pub fn set_rail_heights(&mut self, heights: RailHeights) {
        self.rail_heights = Some(heights);
    }

    /// Has the columns the ships need read as each region is finished.
    pub fn set_water_probe(&mut self, probe: Arc<crate::water_probe::WaterProbe>) {
        self.water_probe = Some(probe);
    }

    /// Floods each region as it is written, from `map`.
    pub fn set_flood(&mut self, map: Arc<crate::flood::FloodMap>) {
        self.flood = Some(map);
    }

    /// Has the columns the walkers need read as each region is finished.
    pub fn set_walk_probe(&mut self, probe: Arc<crate::water_probe::WalkProbe>) {
        self.walk_probe = Some(probe);
    }

    /// Reads the probes' columns in region (rx, rz) while it is still in memory.
    fn probe_region(&self, rx: i32, rz: i32) {
        use crate::water_probe::{footing, walk_spot, water_column, water_span, Sample, Spot};
        if let Some(probe) = &self.water_probe {
            probe.read_region(rx, rz, |x, z, _| {
                let spot = |y: i32| match self.world.get_block(x, y, z) {
                    None => Spot::Open,
                    Some(b) if b == WATER => Spot::Water,
                    Some(b) if b == AIR || b == LILY_PAD => Spot::Open,
                    Some(_) => Spot::Solid,
                };
                // Nothing but air over the highest block, so the search starts there.
                let level = self.get_water_level(x, z);
                let (low, high) = water_span(level);
                self.world
                    .highest_block_between(x, z, low, high)
                    .map_or(Sample::default(), |top| water_column(spot, level, top))
            });
        }
        if let Some(probe) = &self.walk_probe {
            // Round a post too, for the walkers who step round it.
            probe.read_region_round(
                rx,
                rz,
                |x, z, level| {
                    let spot = |y: i32| match self.world.get_block(x, y, z) {
                        None => Spot::Open,
                        Some(b) if b == WATER => Spot::Water,
                        Some(b) => b.try_name().map_or(Spot::Open, |name| {
                            // A slab is a bottom one unless its state says otherwise.
                            let upper = |v: &Value| match v {
                                Value::Compound(m) => {
                                    matches!(m.get("type"), Some(Value::String(t)) if t != "bottom")
                                }
                                _ => false,
                            };
                            walk_spot(name, || match self.world.get_properties(x, y, z) {
                                Some(p) => !upper(&p),
                                None => !b.properties().is_some_and(|p| upper(&p)),
                            })
                        }),
                    };
                    footing(spot, level)
                },
                |f| f.post(),
            );
        }
    }

    /// Reads the probes' columns in every region still in memory, the ones never streamed out.
    pub fn probe_resident(&self) {
        let regions: Vec<(i32, i32)> = self
            .water_probe
            .iter()
            .flat_map(|p| p.regions().collect::<Vec<_>>())
            .chain(
                self.walk_probe
                    .iter()
                    .flat_map(|p| p.regions().collect::<Vec<_>>()),
            )
            .collect();
        for (rx, rz) in regions {
            if self.world.regions.contains_key(&(rx, rz)) {
                self.probe_region(rx, rz);
            }
        }
    }

    /// Records that `way` laid a rail in the block at `y` of column (x, z).
    pub fn register_rail(&mut self, way: u64, x: i32, z: i32, y: i32) {
        if self.in_bounds(x, z) {
            self.laid_rails.push((x, z, y));
        }
        self.register_buried_rail(way, x, z, y);
    }

    /// `register_rail` for a rail in a bore, whose gauge has nothing to clear.
    pub fn register_buried_rail(&self, way: u64, x: i32, z: i32, y: i32) {
        // Only the owner's rail survives the merge; other tiles see other roads there.
        if !self.owns(x, z) {
            return;
        }
        if let Some(heights) = &self.rail_heights {
            if let Ok(mut map) = heights.lock() {
                map.insert((way, x, z), y);
            }
        }
    }

    /// Record a street lamp standing at (x, z).
    pub fn register_lamp(&mut self, x: i32, z: i32) {
        self.lamp_columns.push((x, z));
    }

    /// Every street lamp recorded so far, clearing the record.
    pub fn take_lamps(&mut self) -> Vec<(i32, i32)> {
        std::mem::take(&mut self.lamp_columns)
    }

    /// Record a bench or bin by its cells.
    pub fn register_furniture(&mut self, cells: Vec<(i32, i32, i32)>) {
        if !cells.is_empty() {
            self.furniture.push(cells);
        }
    }

    /// Every bench and bin recorded so far, clearing the record.
    pub fn take_furniture(&mut self) -> Vec<Vec<(i32, i32, i32)>> {
        std::mem::take(&mut self.furniture)
    }

    /// Whether a hedge stands at (x, z).
    #[inline]
    pub fn is_hedge(&self, x: i32, z: i32) -> bool {
        !self.hedge_columns.is_empty() && self.hedge_columns.contains(&(x, z))
    }

    /// Material of the support column standing at (x, z), if any.
    #[inline]
    pub fn support_column(&self, x: i32, z: i32) -> Option<Block> {
        if self.support_columns.is_empty() {
            return None;
        }
        self.support_columns.get(&(x, z)).copied()
    }

    /// Every support column standing in this editor, with its material.
    pub fn support_columns(&self) -> Vec<((i32, i32), Block)> {
        self.support_columns
            .iter()
            .map(|(&xz, &b)| (xz, b))
            .collect()
    }

    /// Take this editor's road-surface overrides (tile editors hand theirs to the main editor).
    pub(crate) fn take_road_surface_overrides(&mut self) -> ColumnYs {
        std::mem::take(&mut self.road_surface_overrides)
    }

    /// Merge a tile's road-surface overrides so post-merge passes stay road-aware. Inside the
    /// world only the cells in `owned` are taken: a road is redone in every tile it crosses,
    /// with heights that depend on what that tile laid first, and the owner's are the ones its
    /// ground was built to. That also makes each value final once its owner has merged, which
    /// placements made during the merge rely on. `regions`, under stream-to-disk, keeps only
    /// the cells deferred placements can read.
    pub(crate) fn merge_road_surface_overrides(
        &mut self,
        overrides: ColumnYs,
        (min_x, min_z, max_x, max_z): (i32, i32, i32, i32),
        regions: Option<&std::collections::HashSet<(i32, i32)>>,
    ) {
        let world = self.xzbbox;
        self.road_surface_overrides.merge(overrides, |x, z| {
            let owned = x >= min_x && x <= max_x && z >= min_z && z <= max_z;
            (owned || !world.contains(&XZPoint::new(x, z)))
                && regions.is_none_or(|r| r.contains(&(x >> 9, z >> 9)))
        });
    }

    /// Drops one region's road-surface overrides once it is written and nothing reads them.
    pub(crate) fn release_road_surface_overrides(&mut self, rx: i32, rz: i32) {
        self.road_surface_overrides.clear_region(rx, rz);
    }

    /// Lets the winter style's snow fall through the cell. A tile marks only the cells it
    /// owns: its halo's blocks land only where the owner left air.
    pub(crate) fn mark_transparent_to_snow(&mut self, x: i32, y: i32, z: i32) {
        if self.owns(x, z) {
            self.transparent_to_snow.set((x, y, z), true);
        }
    }

    /// Take this editor's snow-transparent cells (tile editors hand theirs to the main editor).
    pub(crate) fn take_transparent_to_snow(&mut self) -> WorldColumnBitVec {
        std::mem::take(&mut self.transparent_to_snow)
    }

    /// Merge a tile's snow-transparent cells, which are all in the tile's own bounds.
    pub(crate) fn merge_transparent_to_snow(&mut self, cells: WorldColumnBitVec) {
        self.transparent_to_snow.merge(cells);
    }

    /// Drops one region's snow-transparent cells once it is styled and written.
    pub(crate) fn release_transparent_to_snow(&mut self, rx: i32, rz: i32) {
        self.transparent_to_snow.clear_region(rx, rz);
    }

    /// Get the water-appropriate Y level at a world coordinate.
    /// On steep terrain, snaps to the local minimum to compensate for
    /// spatial misalignment between water data and the elevation DEM.
    #[inline(always)]
    pub fn get_water_level(&self, x: i32, z: i32) -> i32 {
        if let Some(ground) = &self.ground {
            ground.water_level(XZPoint::new(
                x - self.ground_origin_x,
                z - self.ground_origin_z,
            ))
        } else {
            0
        }
    }

    /// Returns the minimum world coordinates
    pub fn get_min_coords(&self) -> (i32, i32) {
        (self.xzbbox.min_x(), self.xzbbox.min_z())
    }

    /// Returns the maximum world coordinates
    pub fn get_max_coords(&self) -> (i32, i32) {
        (self.xzbbox.max_x(), self.xzbbox.max_z())
    }

    /// Checks if there's a block at the given coordinates
    #[allow(unused)]
    #[inline]
    pub fn block_at(&self, x: i32, y: i32, z: i32) -> bool {
        let absolute_y = self.get_absolute_y(x, y, z);
        self.world.get_block(x, absolute_y, z).is_some()
    }

    #[inline]
    pub fn get_block_absolute(&self, x: i32, absolute_y: i32, z: i32) -> Option<Block> {
        self.world.get_block(x, absolute_y, z)
    }

    /// Stored properties of the block at an absolute position, if any.
    pub fn block_properties_absolute(&self, x: i32, absolute_y: i32, z: i32) -> Option<Value> {
        self.shared_block_properties_absolute(x, absolute_y, z)
            .map(|p| p.as_ref().clone())
    }

    /// Read a stored state without copying its property map.
    pub(crate) fn shared_block_properties_absolute(
        &self,
        x: i32,
        absolute_y: i32,
        z: i32,
    ) -> Option<Arc<Value>> {
        self.world.get_properties(x, absolute_y, z)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn place_wall_banner(
        &mut self,
        block: Block,
        x: i32,
        y: i32,
        z: i32,
        facing: &str,              // "north" / "south" / "east" / "west"
        base_color: &str,          // "light_gray" etc.
        patterns: &[(&str, &str)], // [("red", "minecraft:triangle_top"), ...]
    ) {
        // Apply Block rotation
        self.set_block_with_properties_absolute(
            crate::block_definitions::BlockWithProperties::new(
                block,
                Some(fastnbt::nbt!({ "facing": facing })),
            ),
            x,
            y,
            z,
            None,
            None,
        );
        match self.format() {
            crate::world_editor::WorldFormat::JavaAnvil => {
                self.set_banner_block_entity_absolute(x, y, z, patterns);
            }
            crate::world_editor::WorldFormat::BedrockMcWorld => {
                self.set_bedrock_banner_block_entity_absolute(x, y, z, base_color, patterns);
            }
            crate::world_editor::WorldFormat::LuantiWorld
            | crate::world_editor::WorldFormat::HytaleWorld => {}
        }
    }

    fn insert_block_entity(&mut self, x: i32, z: i32, be: HashMap<String, Value>) {
        if !self.xzbbox.contains(&XZPoint::new(x, z)) {
            return;
        }
        if self.is_region_flushed(x, z) {
            return;
        }
        let chunk_x = x >> 4;
        let chunk_z = z >> 4;
        let region_x = chunk_x >> 5;
        let region_z = chunk_z >> 5;

        let region = self.world.get_or_create_region(region_x, region_z);
        let chunk = region.get_or_create_chunk(chunk_x & 31, chunk_z & 31);

        const BLOCK_ENTITIES_KEY: &str = "block_entities";

        match chunk.other.entry(BLOCK_ENTITIES_KEY.to_string()) {
            Entry::Occupied(mut entry) => {
                if let Value::List(list) = entry.get_mut() {
                    list.push(Value::Compound(be));
                }
            }
            Entry::Vacant(entry) => {
                entry.insert(Value::List(vec![Value::Compound(be)]));
            }
        }
    }

    /// Schedules a fluid tick so a worldgen-placed water or lava source flows on first chunk
    /// load. Without one the source sits frozen until some unrelated neighbour update pokes it.
    /// Java only: Bedrock and Luanti have no such list.
    pub fn schedule_fluid_tick(&mut self, fluid: Block, x: i32, y: i32, z: i32) {
        if self.format != WorldFormat::JavaAnvil {
            return;
        }
        if !self.xzbbox.contains(&XZPoint::new(x, z)) || self.is_region_flushed(x, z) {
            return;
        }
        let id = if fluid == LAVA {
            "minecraft:lava"
        } else {
            "minecraft:water"
        };
        let chunk_x = x >> 4;
        let chunk_z = z >> 4;
        let region = self.world.get_or_create_region(chunk_x >> 5, chunk_z >> 5);
        let chunk = region.get_or_create_chunk(chunk_x & 31, chunk_z & 31);
        // `t` is the delay in ticks and `p` the priority; 0 fires on the first tick.
        let tick = HashMap::from([
            ("i".to_string(), Value::String(id.to_string())),
            ("x".to_string(), Value::Int(x)),
            ("y".to_string(), Value::Int(y)),
            ("z".to_string(), Value::Int(z)),
            ("t".to_string(), Value::Int(0)),
            ("p".to_string(), Value::Int(0)),
        ]);
        match chunk.other.entry("fluid_ticks".to_string()) {
            Entry::Occupied(mut entry) => {
                if let Value::List(list) = entry.get_mut() {
                    list.push(Value::Compound(tick));
                }
            }
            Entry::Vacant(entry) => {
                entry.insert(Value::List(vec![Value::Compound(tick)]));
            }
        }
    }

    /// Writes a minecraft:bed block entity; beds have no baked model and render only when present.
    pub fn set_bed_block_entity_absolute(&mut self, x: i32, absolute_y: i32, z: i32) {
        let mut be = HashMap::new();
        be.insert("id".to_string(), Value::String("minecraft:bed".to_string()));
        be.insert("x".to_string(), Value::Int(x));
        be.insert("y".to_string(), Value::Int(absolute_y));
        be.insert("z".to_string(), Value::Int(z));
        be.insert("keepPacked".to_string(), Value::Byte(0));
        self.insert_block_entity(x, z, be);
    }

    /// Preview map in a frame at spawn, with the arnismc.com map one block below.
    pub fn place_map_item_frame(
        &mut self,
        spawn_x: i32,
        spawn_z: i32,
        map_id: i32,
        branding_map_id: i32,
    ) {
        // Player spawns facing south (+Z), so the display sits a couple blocks that way.
        let ground = self.get_absolute_y(spawn_x, 0, spawn_z);
        let lower_y = ground + 1;
        let eye_y = ground + 2;
        let frame_z = spawn_z + 2;
        let post_z = spawn_z + 3;

        // Solid block behind the lower map; chest behind the upper one.
        self.set_block_absolute(SMOOTH_STONE, spawn_x, lower_y, post_z, None, Some(&[]));

        self.set_block_absolute(AIR, spawn_x, eye_y, frame_z, None, Some(&[]));
        self.set_block_absolute(AIR, spawn_x, lower_y, frame_z, None, Some(&[]));

        // Preview on top, branding one block below.
        self.add_filled_map_frame(spawn_x, eye_y, frame_z, map_id);
        self.add_filled_map_frame(spawn_x, lower_y, frame_z, branding_map_id);

        // Chest holds a takeable copy of the preview map.
        let mut chest_components = HashMap::new();
        chest_components.insert("minecraft:map_id".to_string(), Value::Int(map_id));
        let mut chest_map = HashMap::new();
        chest_map.insert("Slot".to_string(), Value::Byte(13));
        chest_map.insert(
            "id".to_string(),
            Value::String("minecraft:filled_map".to_string()),
        );
        chest_map.insert("count".to_string(), Value::Int(1));
        chest_map.insert("components".to_string(), Value::Compound(chest_components));
        self.set_chest_with_items_absolute(spawn_x, eye_y, post_z, vec![chest_map]);
    }

    /// arnismc.com map at spawn on a floating block, used when the preview map is off.
    pub fn place_branding_map_only(&mut self, spawn_x: i32, spawn_z: i32, branding_map_id: i32) {
        let display_y = self.get_absolute_y(spawn_x, 0, spawn_z) + 2;
        let frame_z = spawn_z + 2;
        let post_z = spawn_z + 3;

        // Floating block with the map on its front.
        self.set_block_absolute(SMOOTH_STONE, spawn_x, display_y, post_z, None, Some(&[]));
        self.set_block_absolute(AIR, spawn_x, display_y, frame_z, None, Some(&[]));
        self.add_filled_map_frame(spawn_x, display_y, frame_z, branding_map_id);
        self.branding_map_id = Some(branding_map_id);
    }

    /// Places an item frame holding a locked filled map, facing the player at spawn.
    /// Left breakable (Fixed:0) on purpose; the chest below holds a takeable copy.
    fn add_filled_map_frame(&mut self, x: i32, absolute_y: i32, frame_z: i32, map_id: i32) {
        let mut components = HashMap::new();
        components.insert("minecraft:map_id".to_string(), Value::Int(map_id));
        let mut item = HashMap::new();
        item.insert(
            "id".to_string(),
            Value::String("minecraft:filled_map".to_string()),
        );
        item.insert("count".to_string(), Value::Int(1));
        item.insert("components".to_string(), Value::Compound(components));

        let mut extra = HashMap::new();
        extra.insert("Facing".to_string(), Value::Byte(2)); // faces north, toward the player
        extra.insert("ItemRotation".to_string(), Value::Byte(0));
        extra.insert("Item".to_string(), Value::Compound(item));
        extra.insert("ItemDropChance".to_string(), Value::Float(1.0));
        extra.insert("Fixed".to_string(), Value::Byte(0));
        extra.insert("TileX".to_string(), Value::Int(x));
        extra.insert("TileY".to_string(), Value::Int(absolute_y));
        extra.insert("TileZ".to_string(), Value::Int(frame_z));
        extra.insert(
            "block_pos".to_string(),
            Value::List(vec![
                Value::Int(x),
                Value::Int(absolute_y),
                Value::Int(frame_z),
            ]),
        );

        let rel_y = absolute_y - self.get_absolute_y(x, 0, frame_z);
        self.add_entity("minecraft:item_frame", x, rel_y, frame_z, Some(extra));
    }

    /// Places a banner block entity at the given coordinates (absolute Y).
    /// This writes the pattern data into the chunk's block_entities list,
    /// which is required for the banner patterns to appear in-game.
    fn set_banner_block_entity_absolute(
        &mut self,
        x: i32,
        absolute_y: i32,
        z: i32,
        patterns_list: &[(&str, &str)],
    ) {
        let mut be = HashMap::new();
        be.insert(
            "id".to_string(),
            Value::String("minecraft:banner".to_string()),
        );
        be.insert("x".to_string(), Value::Int(x));
        be.insert("y".to_string(), Value::Int(absolute_y));
        be.insert("z".to_string(), Value::Int(z));
        be.insert("keepPacked".to_string(), Value::Byte(0));
        let patterns: Vec<Value> = patterns_list
            .iter()
            .map(|(color, pattern)| {
                let mut entry = HashMap::new();

                entry.insert("color".to_string(), Value::String(color.to_string()));
                entry.insert("pattern".to_string(), Value::String(pattern.to_string()));
                Value::Compound(entry)
            })
            .collect();
        be.insert("patterns".to_string(), Value::List(patterns));
        be.insert("components".to_string(), Value::Compound(HashMap::new()));
        self.insert_block_entity(x, z, be);
    }

    /// Places a Bedrock-format banner block entity at the given coordinates (absolute Y).
    ///
    /// Bedrock banners use a completely different block entity schema from Java:
    ///   - `Base`:     Int  — base color index (0=black … 15=white; light_gray=7)
    ///   - `Patterns`: List — each entry has `Color` (Int) and `Pattern` (String, short code)
    ///   - `Type`:     Int  — 0 = normal banner
    ///
    /// Java color names and pattern resource-path IDs are converted here to their
    /// Bedrock integer color indices and short pattern codes.
    fn set_bedrock_banner_block_entity_absolute(
        &mut self,
        x: i32,
        absolute_y: i32,
        z: i32,
        base_color: &str,
        patterns: &[(&str, &str)], // &[(java_color_name, java_pattern_id)]
    ) {
        /// Maps a Java color name to the Bedrock integer color index used in banner
        /// block entities.  The ordering is the standard Minecraft dye index.
        fn java_color_to_bedrock_int(color: &str) -> i32 {
            match color {
                "black" => 0,
                "red" => 1,
                "green" => 2,
                "brown" => 3,
                "blue" => 4,
                "purple" => 5,
                "cyan" => 6,
                "light_gray" => 7,
                "gray" => 8,
                "pink" => 9,
                "lime" => 10,
                "yellow" => 11,
                "light_blue" => 12,
                "magenta" => 13,
                "orange" => 14,
                "white" => 15,
                _ => 0,
            }
        }

        /// Maps a Java banner pattern resource-path ID (e.g. "minecraft:triangle_top")
        /// to the Bedrock short pattern code (e.g. "tts").
        fn java_pattern_to_bedrock_code(pattern: &str) -> &'static str {
            // Strip the optional "minecraft:" namespace prefix
            let key = pattern.strip_prefix("minecraft:").unwrap_or(pattern);
            match key {
                "base" => "b",
                "square_bottom_left" => "bl",
                "square_bottom_right" => "br",
                "square_top_left" => "tl",
                "square_top_right" => "tr",
                "stripe_bottom" => "bs",
                "stripe_top" => "ts",
                "stripe_left" => "ls",
                "stripe_right" => "rs",
                "stripe_center" => "cs",
                "stripe_middle" => "ms",
                "stripe_downright" => "drs",
                "stripe_downleft" => "dls",
                "stripe_small" => "ss",
                "cross" => "cr",
                "straight_cross" => "sc",
                "triangle_bottom" => "bt",
                "triangle_top" => "tt",
                "triangles_bottom" => "bts",
                "triangles_top" => "tts",
                "diagonal_left" => "ld",
                "diagonal_right" => "rd",
                "diagonal_up_left" => "lud",
                "diagonal_up_right" => "rud",
                "circle" => "mc",
                "rhombus" => "mr",
                "half_vertical" => "vh",
                "half_vertical_right" => "vhr",
                "half_horizontal" => "hh",
                "half_horizontal_bottom" => "hhb",
                "border" => "bo",
                "curly_border" => "cbo",
                "gradient" => "gra",
                "gradient_up" => "gru",
                "bricks" => "bri",
                "globe" => "glb",
                "creeper" => "cre",
                "skull" => "sku",
                "flower" => "flo",
                "mojang" => "moj",
                "piglin" => "pig",
                "flow" => "flw",
                "guster" => "gus",
                _ => "b", // fallback: solid base
            }
        }

        let bedrock_patterns: Vec<Value> = patterns
            .iter()
            .map(|(color, pattern)| {
                let mut entry = HashMap::new();
                entry.insert(
                    "Color".to_string(),
                    Value::Int(java_color_to_bedrock_int(color)),
                );
                entry.insert(
                    "Pattern".to_string(),
                    Value::String(java_pattern_to_bedrock_code(pattern).to_string()),
                );
                Value::Compound(entry)
            })
            .collect();

        let mut be = HashMap::new();
        be.insert("id".to_string(), Value::String("Banner".to_string()));
        be.insert("x".to_string(), Value::Int(x));
        be.insert("y".to_string(), Value::Int(absolute_y));
        be.insert("z".to_string(), Value::Int(z));
        be.insert(
            "Base".to_string(),
            Value::Int(java_color_to_bedrock_int(base_color)),
        );
        be.insert("Patterns".to_string(), Value::List(bedrock_patterns));
        be.insert("Type".to_string(), Value::Int(0));

        self.insert_block_entity(x, z, be);
    }

    /// Sign block entity with up to four front lines (JSON text components).
    fn sign_block_entity(
        x: i32,
        absolute_y: i32,
        z: i32,
        lines: &[&str],
        color: &str,
        glow: bool,
    ) -> HashMap<String, Value> {
        let messages: Vec<Value> = (0..4)
            .map(|i| Value::String(json_string(lines.get(i).copied().unwrap_or(""))))
            .collect();
        let mut text_data = HashMap::new();
        text_data.insert("messages".to_string(), Value::List(messages));
        text_data.insert("color".to_string(), Value::String(color.to_string()));
        text_data.insert("has_glowing_text".to_string(), Value::Byte(glow as i8));

        let mut be = HashMap::new();
        be.insert("front_text".to_string(), Value::Compound(text_data));
        be.insert(
            "id".to_string(),
            Value::String("minecraft:sign".to_string()),
        );
        be.insert("is_waxed".to_string(), Value::Byte(1));
        be.insert("keepPacked".to_string(), Value::Byte(0));
        be.insert("x".to_string(), Value::Int(x));
        be.insert("y".to_string(), Value::Int(absolute_y));
        be.insert("z".to_string(), Value::Int(z));
        be
    }

    /// Standing sign with four text lines at ground-relative `y`; `rotation` is 0..=15
    /// (0 = facing south, clockwise). Java only.
    #[allow(clippy::too_many_arguments, dead_code)]
    pub fn set_sign(
        &mut self,
        line1: String,
        line2: String,
        line3: String,
        line4: String,
        x: i32,
        y: i32,
        z: i32,
        rotation: i8,
    ) {
        if self.format != WorldFormat::JavaAnvil {
            return;
        }
        if !self.xzbbox.contains(&XZPoint::new(x, z)) || self.is_region_flushed(x, z) {
            return;
        }
        let absolute_y = self.get_absolute_y(x, y, z);
        let be = Self::sign_block_entity(
            x,
            absolute_y,
            z,
            &[&line1, &line2, &line3, &line4],
            "black",
            false,
        );
        self.insert_block_entity(x, z, be);
        let props = fastnbt::nbt!({ "rotation": rotation.rem_euclid(16).to_string(), "waterlogged": "false" });
        self.set_block_with_properties_absolute(
            BlockWithProperties::new(SIGN, Some(props)),
            x,
            absolute_y,
            z,
            None,
            None,
        );
    }

    /// One exposed face. Street posts check all their faces before building the shaft.
    pub(crate) fn sign_face_fits(&self, bx: i32, y: i32, bz: i32, facing: i8) -> bool {
        let (x, y, z) = Self::decal_frame_cell(bx, y, bz, facing);
        self.xzbbox.contains(&XZPoint::new(x, z))
            && !self.is_region_flushed(x, z)
            && y > self.get_absolute_y(x, 0, z)
            && self.cell_is_open(x, y, z)
            && !self.cell_has_frame(x, y, z)
    }

    /// Use the game's own lettering when the bundled font lacks the glyphs.
    pub fn place_wall_sign(
        &mut self,
        bx: i32,
        abs_y: i32,
        bz: i32,
        facing: i8,
        lines: &[&str],
    ) -> bool {
        if !self.signage_enabled()
            || self.format.is_sandbox()
            || !(2..=5).contains(&facing)
            || !self.sign_face_fits(bx, abs_y, bz, facing)
        {
            return false;
        }
        let (fx, fy, fz) = Self::decal_frame_cell(bx, abs_y, bz, facing);
        let facing_name = match facing {
            3 => "south",
            4 => "west",
            5 => "east",
            _ => "north",
        };
        if !self.try_set_block_with_properties_absolute(
            BlockWithProperties::new(
                SPRUCE_WALL_SIGN,
                Some(fastnbt::nbt!({ "facing": facing_name, "waterlogged": "false" })),
            ),
            fx,
            fy,
            fz,
            None,
            Some(&[]),
        ) {
            return false;
        }
        let be = if self.format == WorldFormat::BedrockMcWorld {
            bedrock_entities::wall_sign(fx, fy, fz, lines)
        } else {
            Self::sign_block_entity(fx, fy, fz, lines, "white", false)
        };
        self.insert_block_entity(fx, fz, be);
        true
    }

    /// Adds an entity at the given coordinates (Y is ground-relative).
    #[allow(dead_code)]
    pub fn add_entity(
        &mut self,
        id: &str,
        x: i32,
        y: i32,
        z: i32,
        extra_data: Option<HashMap<String, Value>>,
    ) {
        // Two hanging entities can share a cell on opposite faces, so the face belongs in
        // the UUID seed; without it they collide and the game keeps only one.
        let face = match extra_data.as_ref().and_then(|e| e.get("Facing")) {
            Some(Value::Byte(f)) => *f as i64,
            _ => -1,
        };
        self.add_entity_seeded(id, x, y, z, face, extra_data);
    }

    /// `add_entity` with the UUID's extra seed given outright, for entities
    /// that share a block cell without carrying a face byte. Entries in
    /// `extra_data` are written last, so they can also override a base tag
    /// (the item displays replace `Pos` with their exact sub-block position).
    fn add_entity_seeded(
        &mut self,
        id: &str,
        x: i32,
        y: i32,
        z: i32,
        seed: i64,
        extra_data: Option<HashMap<String, Value>>,
    ) {
        if !self.xzbbox.contains(&XZPoint::new(x, z)) {
            return;
        }
        // Entities must respect eviction too, or they resurrect a flushed region.
        if self.is_region_flushed(x, z) {
            return;
        }

        let absolute_y = self.get_absolute_y(x, y, z);
        let face = seed;
        let mut entity = HashMap::new();
        entity.insert("id".to_string(), Value::String(id.to_string()));
        entity.insert(
            "Pos".to_string(),
            Value::List(vec![
                Value::Double(x as f64 + 0.5),
                Value::Double(absolute_y as f64),
                Value::Double(z as f64 + 0.5),
            ]),
        );
        entity.insert(
            "Motion".to_string(),
            Value::List(vec![
                Value::Double(0.0),
                Value::Double(0.0),
                Value::Double(0.0),
            ]),
        );
        entity.insert(
            "Rotation".to_string(),
            Value::List(vec![Value::Float(0.0), Value::Float(0.0)]),
        );
        entity.insert("OnGround".to_string(), Value::Byte(1));
        entity.insert("FallDistance".to_string(), Value::Float(0.0));
        entity.insert("Fire".to_string(), Value::Short(-20));
        entity.insert("Air".to_string(), Value::Short(300));
        entity.insert("PortalCooldown".to_string(), Value::Int(0));
        entity.insert(
            "UUID".to_string(),
            Value::IntArray(build_deterministic_uuid(id, x, absolute_y, z, face)),
        );

        if let Some(extra) = extra_data {
            for (key, value) in extra {
                entity.insert(key, value);
            }
        }

        let chunk_x: i32 = x >> 4;
        let chunk_z: i32 = z >> 4;
        let region_x: i32 = chunk_x >> 5;
        let region_z: i32 = chunk_z >> 5;

        let region = self.world.get_or_create_region(region_x, region_z);
        let chunk = region.get_or_create_chunk(chunk_x & 31, chunk_z & 31);
        chunk.entities.push(common::PackedEntity::new(entity));
    }

    /// Places a chest with the provided items at the given coordinates (ground-relative Y).
    #[allow(dead_code)]
    pub fn set_chest_with_items(
        &mut self,
        x: i32,
        y: i32,
        z: i32,
        items: Vec<HashMap<String, Value>>,
    ) {
        let absolute_y = self.get_absolute_y(x, y, z);
        self.set_chest_with_items_absolute(x, absolute_y, z, items);
    }

    /// Places a chest with the provided items at the given coordinates (absolute Y).
    #[allow(dead_code)]
    pub fn set_chest_with_items_absolute(
        &mut self,
        x: i32,
        absolute_y: i32,
        z: i32,
        items: Vec<HashMap<String, Value>>,
    ) {
        if !self.xzbbox.contains(&XZPoint::new(x, z)) {
            return;
        }
        if self.is_region_flushed(x, z) {
            return;
        }

        let chunk_x: i32 = x >> 4;
        let chunk_z: i32 = z >> 4;
        let region_x: i32 = chunk_x >> 5;
        let region_z: i32 = chunk_z >> 5;

        let mut chest_data = HashMap::new();
        chest_data.insert(
            "id".to_string(),
            Value::String("minecraft:chest".to_string()),
        );
        chest_data.insert("x".to_string(), Value::Int(x));
        chest_data.insert("y".to_string(), Value::Int(absolute_y));
        chest_data.insert("z".to_string(), Value::Int(z));
        chest_data.insert(
            "Items".to_string(),
            Value::List(items.into_iter().map(Value::Compound).collect()),
        );
        chest_data.insert("keepPacked".to_string(), Value::Byte(0));

        let region = self.world.get_or_create_region(region_x, region_z);
        let chunk = region.get_or_create_chunk(chunk_x & 31, chunk_z & 31);

        match chunk.other.entry("block_entities".to_string()) {
            Entry::Occupied(mut entry) => {
                if let Value::List(list) = entry.get_mut() {
                    list.push(Value::Compound(chest_data));
                }
            }
            Entry::Vacant(entry) => {
                entry.insert(Value::List(vec![Value::Compound(chest_data)]));
            }
        }

        self.set_block_absolute(CHEST, x, absolute_y, z, None, None);
    }

    /// Places a block entity with items at the given coordinates (ground-relative Y).
    #[allow(dead_code)]
    pub fn set_block_entity_with_items(
        &mut self,
        block_with_props: BlockWithProperties,
        x: i32,
        y: i32,
        z: i32,
        block_entity_id: &str,
        items: Vec<HashMap<String, Value>>,
    ) {
        let absolute_y = self.get_absolute_y(x, y, z);
        self.set_block_entity_with_items_absolute(
            block_with_props,
            x,
            absolute_y,
            z,
            block_entity_id,
            items,
        );
    }

    /// Places a block entity with items at the given coordinates (absolute Y).
    #[allow(dead_code)]
    pub fn set_block_entity_with_items_absolute(
        &mut self,
        block_with_props: BlockWithProperties,
        x: i32,
        absolute_y: i32,
        z: i32,
        block_entity_id: &str,
        items: Vec<HashMap<String, Value>>,
    ) {
        if !self.xzbbox.contains(&XZPoint::new(x, z)) {
            return;
        }
        if self.is_region_flushed(x, z) {
            return;
        }

        let chunk_x: i32 = x >> 4;
        let chunk_z: i32 = z >> 4;
        let region_x: i32 = chunk_x >> 5;
        let region_z: i32 = chunk_z >> 5;

        let mut block_entity = HashMap::new();
        block_entity.insert("id".to_string(), Value::String(block_entity_id.to_string()));
        block_entity.insert("x".to_string(), Value::Int(x));
        block_entity.insert("y".to_string(), Value::Int(absolute_y));
        block_entity.insert("z".to_string(), Value::Int(z));
        block_entity.insert(
            "Items".to_string(),
            Value::List(items.into_iter().map(Value::Compound).collect()),
        );
        block_entity.insert("keepPacked".to_string(), Value::Byte(0));

        let region = self.world.get_or_create_region(region_x, region_z);
        let chunk = region.get_or_create_chunk(chunk_x & 31, chunk_z & 31);

        match chunk.other.entry("block_entities".to_string()) {
            Entry::Occupied(mut entry) => {
                if let Value::List(list) = entry.get_mut() {
                    list.push(Value::Compound(block_entity));
                }
            }
            Entry::Vacant(entry) => {
                entry.insert(Value::List(vec![Value::Compound(block_entity)]));
            }
        }

        self.set_block_with_properties_absolute(block_with_props, x, absolute_y, z, None, None);
    }

    /// Sets a block of the specified type at the given coordinates.
    ///
    /// Y value is interpreted as an offset from ground level.
    #[inline]
    pub fn set_block(
        &mut self,
        block: Block,
        x: i32,
        y: i32,
        z: i32,
        override_whitelist: Option<&[Block]>,
        override_blacklist: Option<&[Block]>,
    ) {
        // Short-circuit for out-of-bbox writes before we pay for a
        // ground-level lookup (bilinear interpolation of the elevation
        // grid). The downstream `set_block_with_properties_absolute`
        // does the same check, but only *after* we would have done the
        // elevation work.
        if !self.xzbbox.contains(&XZPoint::new(x, z)) {
            return;
        }
        self.set_block_absolute(
            block,
            x,
            self.get_absolute_y(x, y, z),
            z,
            override_whitelist,
            override_blacklist,
        );
    }

    /// Empties a cell on purpose. Unlike a plain AIR write, a neighbouring tile's halo does not
    /// fill it again when the tiles are merged.
    pub fn clear_block_absolute(&mut self, x: i32, y: i32, z: i32) {
        self.set_block_absolute(AIR, x, y, z, None, Some(&[]));
        self.world
            .cleared
            .entry((x >> 9, z >> 9))
            .or_default()
            .push((x, y, z));
    }

    /// Sets a block of the specified type at the given coordinates with absolute Y value.
    #[inline]
    pub fn set_block_absolute(
        &mut self,
        block: Block,
        x: i32,
        absolute_y: i32,
        z: i32,
        override_whitelist: Option<&[Block]>,
        override_blacklist: Option<&[Block]>,
    ) {
        self.set_block_with_properties_absolute(
            BlockWithProperties {
                block,
                properties: None,
            },
            x,
            absolute_y,
            z,
            override_whitelist,
            override_blacklist,
        )
    }

    /// True if the region at these block coords was already streamed to disk and evicted.
    /// Writers must drop such writes, or they resurrect the region and the final save
    /// truncates the real on-disk data. Short-circuits when nothing has been evicted.
    #[inline]
    fn is_region_flushed(&self, x: i32, z: i32) -> bool {
        !self.flushed_regions.is_empty() && self.flushed_regions.contains(&(x >> 9, z >> 9))
    }

    /// Sets a block with properties at the given coordinates with absolute Y value.
    #[inline]
    pub fn set_block_with_properties_absolute(
        &mut self,
        block_with_props: BlockWithProperties,
        x: i32,
        absolute_y: i32,
        z: i32,
        override_whitelist: Option<&[Block]>,
        override_blacklist: Option<&[Block]>,
    ) {
        self.try_set_block_with_properties_absolute(
            block_with_props,
            x,
            absolute_y,
            z,
            override_whitelist,
            override_blacklist,
        );
    }

    /// [`Self::set_block_with_properties_absolute`], returning whether the block was written.
    #[inline]
    pub fn try_set_block_with_properties_absolute(
        &mut self,
        block_with_props: BlockWithProperties,
        x: i32,
        absolute_y: i32,
        z: i32,
        override_whitelist: Option<&[Block]>,
        override_blacklist: Option<&[Block]>,
    ) -> bool {
        // Check if coordinates are within bounds
        if !self.xzbbox.contains(&XZPoint::new(x, z)) {
            return false;
        }
        // Drop writes to regions already flushed to disk (stream-to-disk eviction).
        if self.is_region_flushed(x, z) {
            return false;
        }
        // A building's relief goes only into empty cells, and never into the street.
        if self.relief_guard
            && override_whitelist.is_some_and(|w| w.contains(&AIR))
            && self.in_street_clearance(x, absolute_y, z)
        {
            return false;
        }
        // A tile's halo repeats what the owning tile draws there, and the merge lets
        // it in wherever the owner left air: on its water, under its trunks. The owner
        // draws its own undergrowth, so the halo keeps none.
        if !self.owns(x, z) && crate::ground_decoration::is_undergrowth(block_with_props.block) {
            return false;
        }

        // None/None is the dominant pattern; skip the redundant get_block() read.
        if override_whitelist.is_none() && override_blacklist.is_none() {
            return self
                .world
                .set_with_props_if_absent(x, absolute_y, z, block_with_props);
        }

        // An empty cell is always written; an occupied one per the whitelist or blacklist.
        let replace = |existing_block: Block| {
            if let Some(whitelist) = override_whitelist {
                whitelist
                    .iter()
                    .any(|whitelisted_block: &Block| whitelisted_block.id() == existing_block.id())
            } else if let Some(blacklist) = override_blacklist {
                !blacklist
                    .iter()
                    .any(|blacklisted_block: &Block| blacklisted_block.id() == existing_block.id())
            } else {
                false
            }
        };
        self.world
            .set_block_with_properties_if(x, absolute_y, z, block_with_props, replace)
    }

    /// Writes `block` into an empty cell, or over one whose block `replace` accepts, with
    /// one read of the cell; whether it was written.
    #[inline]
    pub fn try_set_block_absolute_if(
        &mut self,
        block: Block,
        x: i32,
        absolute_y: i32,
        z: i32,
        replace: impl Fn(Block) -> bool,
    ) -> bool {
        if !self.xzbbox.contains(&XZPoint::new(x, z)) || self.is_region_flushed(x, z) {
            return false;
        }
        if !self.owns(x, z) && crate::ground_decoration::is_undergrowth(block) {
            return false;
        }
        let with_props = BlockWithProperties {
            block,
            properties: None,
        };
        self.world
            .set_block_with_properties_if(x, absolute_y, z, with_props, replace)
    }

    /// Fill a rectangular volume with a block using absolute Y coordinates.
    #[inline]
    #[allow(clippy::too_many_arguments)]
    pub fn fill_blocks_absolute(
        &mut self,
        block: Block,
        x1: i32,
        y1: i32,
        z1: i32,
        x2: i32,
        y2: i32,
        z2: i32,
        override_whitelist: Option<&[Block]>,
        override_blacklist: Option<&[Block]>,
    ) {
        let (min_x, max_x) = if x1 < x2 { (x1, x2) } else { (x2, x1) };
        let (min_y, max_y) = if y1 < y2 { (y1, y2) } else { (y2, y1) };
        let (min_z, max_z) = if z1 < z2 { (z1, z2) } else { (z2, z1) };

        for x in min_x..=max_x {
            for abs_y in min_y..=max_y {
                for z in min_z..=max_z {
                    self.set_block_absolute(
                        block,
                        x,
                        abs_y,
                        z,
                        override_whitelist,
                        override_blacklist,
                    );
                }
            }
        }
    }

    /// Checks for a block at the given coordinates.
    #[inline]
    pub fn check_for_block(&self, x: i32, y: i32, z: i32, whitelist: Option<&[Block]>) -> bool {
        let absolute_y = self.get_absolute_y(x, y, z);

        // Retrieve the chunk modification map
        if let Some(existing_block) = self.world.get_block(x, absolute_y, z) {
            if let Some(whitelist) = whitelist {
                if whitelist
                    .iter()
                    .any(|whitelisted_block: &Block| whitelisted_block.id() == existing_block.id())
                {
                    return true; // Block is in the list
                }
            }
        }
        false
    }

    /// Checks for a block at the given coordinates with absolute Y value.
    #[allow(unused)]
    pub fn check_for_block_absolute(
        &self,
        x: i32,
        absolute_y: i32,
        z: i32,
        whitelist: Option<&[Block]>,
        blacklist: Option<&[Block]>,
    ) -> bool {
        // Retrieve the chunk modification map
        if let Some(existing_block) = self.world.get_block(x, absolute_y, z) {
            // Check against whitelist and blacklist
            if let Some(whitelist) = whitelist {
                if whitelist
                    .iter()
                    .any(|whitelisted_block: &Block| whitelisted_block.id() == existing_block.id())
                {
                    return true; // Block is in whitelist
                }
                return false;
            }
            if let Some(blacklist) = blacklist {
                if blacklist
                    .iter()
                    .any(|blacklisted_block: &Block| blacklisted_block.id() == existing_block.id())
                {
                    return true; // Block is in blacklist
                }
            }
            return whitelist.is_none() && blacklist.is_none();
        }

        false
    }

    /// Whether the column at (x, z) holds `block` anywhere from `min_y` to `max_y`.
    #[inline]
    pub fn column_holds(&self, block: Block, x: i32, z: i32, min_y: i32, max_y: i32) -> bool {
        self.world.column_holds(block, x, z, min_y, max_y)
    }

    /// Sets a block only if no modification has been recorded yet at this
    /// position (i.e. the in-memory overlay still holds AIR).
    ///
    /// This is faster than `set_block_absolute` with `None` whitelists/blacklists
    /// because it avoids the double HashMap traversal.
    #[inline]
    pub fn set_block_if_absent_absolute(
        &mut self,
        block: Block,
        x: i32,
        absolute_y: i32,
        z: i32,
    ) -> bool {
        if !self.xzbbox.contains(&XZPoint::new(x, z)) || self.is_region_flushed(x, z) {
            return false;
        }
        self.world.set_block_if_absent(x, absolute_y, z, block)
    }

    /// A flat world's filler plane in a column the drawn outline leaves out of the rectangle.
    pub fn set_filler_outside_outline(&mut self, x: i32, z: i32) {
        let p = XZPoint::new(x, z);
        if !self.xzbbox.bounding_rect().contains(&p)
            || self.xzbbox.contains(&p)
            || self.is_region_flushed(x, z)
        {
            return;
        }
        self.world
            .set_block_if_absent(x, common::base_chunk_y(), z, common::base_chunk_block());
    }

    /// Returns true if a non-AIR block exists at the given absolute coordinates.
    #[inline]
    pub fn block_exists_absolute(&self, x: i32, absolute_y: i32, z: i32) -> bool {
        self.world.get_block(x, absolute_y, z).is_some()
    }

    /// Drops a region from memory as streaming does once it is written.
    #[cfg(test)]
    pub(crate) fn evict_region(&mut self, rx: i32, rz: i32) {
        self.world.regions.remove(&(rx, rz));
        self.world.cleared.remove(&(rx, rz));
        self.flushed_regions.insert((rx, rz));
    }

    /// The chunk at chunk coordinates (cx, cz), if anything was written to it.
    #[inline]
    pub(crate) fn chunk(&self, cx: i32, cz: i32) -> Option<&common::ChunkToModify> {
        self.world
            .get_region(cx >> 5, cz >> 5)?
            .get_chunk(cx & 31, cz & 31)
    }

    /// Highest non-AIR block in `min_y..=max_y` at (x, z), or None when the column is clear.
    #[inline]
    pub fn highest_block_between(&self, x: i32, z: i32, min_y: i32, max_y: i32) -> Option<i32> {
        self.world.highest_block_between(x, z, min_y, max_y)
    }

    /// Fills an entire column from y_min to y_max with one block type.
    ///
    /// Resolves region/chunk once instead of per-Y-level, making underground
    /// fill (`--fillground`) dramatically faster.
    #[inline]
    pub fn fill_column_absolute(
        &mut self,
        block: Block,
        x: i32,
        z: i32,
        y_min: i32,
        y_max: i32,
        skip_existing: bool,
    ) {
        if !self.xzbbox.contains(&XZPoint::new(x, z)) {
            return;
        }
        if self.is_region_flushed(x, z) {
            return;
        }
        self.world
            .fill_column(x, z, y_min, y_max, block, skip_existing);
    }

    /// See [`WorldToModify::set_chunk_layer`]. The marked columns must lie in the world.
    pub fn set_chunk_layer_absolute(
        &mut self,
        block: Block,
        chunk_x: i32,
        chunk_z: i32,
        absolute_y: i32,
        columns: &[u16; 16],
    ) {
        if !self.is_region_flushed(chunk_x << 4, chunk_z << 4) {
            self.world
                .set_chunk_layer(chunk_x, chunk_z, absolute_y, columns, block);
        }
    }

    /// See [`WorldToModify::fill_column_with`].
    pub fn fill_column_with_absolute(
        &mut self,
        x: i32,
        z: i32,
        y_min: i32,
        y_max: i32,
        block_at: impl FnMut(i32) -> Block,
    ) {
        if !self.xzbbox.contains(&XZPoint::new(x, z)) || self.is_region_flushed(x, z) {
            return;
        }
        self.world.fill_column_with(x, z, y_min, y_max, block_at);
    }

    /// See [`WorldToModify::bulk_fill_chunk_sections_below`].
    pub fn bulk_fill_chunk_sections_below(
        &mut self,
        chunk_x: i32,
        chunk_z: i32,
        section_y_min: i8,
        section_y_max: i8,
        block: Block,
    ) -> bool {
        // chunk coords -> block coords for the region check (chunk << 4).
        if self.is_region_flushed(chunk_x << 4, chunk_z << 4) {
            return false;
        }
        self.world.bulk_fill_chunk_sections_below(
            chunk_x,
            chunk_z,
            section_y_min,
            section_y_max,
            block,
        )
    }

    /// Saves all changes made to the world by writing to the appropriate format, and returns
    /// where it went: the path asked for, or a Bedrock archive saved beside it.
    ///
    /// Returns `Err` on I/O failure so callers can abort the generation pipeline
    /// cleanly. A user-facing error message is also emitted via `emit_gui_error`
    /// before returning so the GUI is notified regardless of how the caller handles
    /// the `Result`.
    pub fn save(&mut self) -> Result<PathBuf, Box<dyn std::error::Error + Send + Sync>> {
        println!(
            "Generating world for: {}",
            match self.format {
                WorldFormat::JavaAnvil => "Java Edition (Anvil)",
                WorldFormat::BedrockMcWorld => "Bedrock Edition (.mcworld)",
                WorldFormat::LuantiWorld => "Luanti/Minetest",
                WorldFormat::HytaleWorld => "Hytale (experimental)",
            }
        );

        self.flood_resident();
        self.probe_resident();
        // Compact sections before saving: collapses uniform mixed sections back to
        // Uniform and repacks any overflowed direct sections that fit a palette again.
        self.world.compact_sections();

        // Non-Java formats have no per-region write hook, so feed the preview here.
        if self.format != WorldFormat::JavaAnvil {
            if let Some(preview) = &self.preview {
                use rayon::prelude::*;
                self.world
                    .regions
                    .par_iter()
                    .for_each(|(&(rx, rz), region)| preview.ingest_region(rx, rz, region));
            }
        }

        match self.format {
            WorldFormat::JavaAnvil => {
                if let Err(e) = self.save_java() {
                    return Err(save_failed(e.as_ref(), "world").into());
                }
                self.finish_voxy();
                self.finish_dh();
            }
            WorldFormat::BedrockMcWorld => return self.save_bedrock(),
            WorldFormat::LuantiWorld => {
                if let Err(e) = luanti::save_luanti_world(
                    &self.world,
                    &self.world_dir,
                    self.xzbbox,
                    &self.llbbox,
                    self.luanti_game,
                    self.sandbox_level_name.as_deref(),
                    self.sandbox_spawn_point,
                    self.sandbox_ground_level,
                    self.game_mode,
                    self.world_time,
                ) {
                    return Err(save_failed(e.as_ref(), "Luanti world").into());
                }
            }
            WorldFormat::HytaleWorld => {
                if let Err(e) = hytale::save_hytale_world(
                    &self.world,
                    &self.world_dir,
                    self.xzbbox,
                    &self.llbbox,
                    self.ground.as_deref(),
                    (self.ground_origin_x, self.ground_origin_z),
                    self.sandbox_level_name.as_deref(),
                    self.sandbox_spawn_point,
                    self.sandbox_ground_level,
                    self.game_mode,
                    self.world_time,
                ) {
                    return Err(save_failed(e.as_ref(), "Hytale world").into());
                }
            }
        }

        Ok(self.world_dir.clone())
    }

    /// Seal the voxy LOD database. A failure here costs the user nothing but
    /// distant terrain, so it is reported and swallowed rather than failing a
    /// world that is already written.
    fn finish_voxy(&mut self) {
        let Some(voxy) = self.voxy.take() else {
            return;
        };
        match voxy.finish() {
            Ok((sections, bytes)) => println!(
                "  Voxy LOD: {} sections, {:.1} MB",
                sections,
                bytes as f64 / (1024.0 * 1024.0)
            ),
            Err(e) => {
                let msg = format!("Failed to write the Voxy LOD cache: {e}");
                eprintln!("{msg}");
                #[cfg(feature = "gui")]
                send_log(LogLevel::Warning, &msg);
            }
        }
    }

    /// Seal the Distant Horizons database; a failure is reported like voxy's.
    fn finish_dh(&mut self) {
        let Some(dh) = self.dh.take() else {
            return;
        };
        let around = if self.void_world {
            crate::distant_horizons::Surroundings::Void
        } else {
            // The superflat template's top layer, which the generator lifts to the base.
            crate::distant_horizons::Surroundings::Plane {
                y: common::base_chunk_y(),
                block: crate::block_definitions::GRASS_BLOCK,
            }
        };
        match dh.finish(around) {
            Ok(summary) => {
                println!(
                    "  Distant Horizons LOD: {} sections, {:.1} MB",
                    summary.sections,
                    summary.bytes as f64 / (1024.0 * 1024.0)
                );
                if let Some(e) = summary.dimensions_error {
                    let msg = format!(
                        "The Distant Horizons LOD cache was not placed for Minecraft 26.1+: {e}"
                    );
                    eprintln!("{msg}");
                    #[cfg(feature = "gui")]
                    send_log(LogLevel::Warning, &msg);
                }
            }
            Err(e) => {
                let msg = format!("Failed to write the Distant Horizons LOD cache: {e}");
                eprintln!("{msg}");
                #[cfg(feature = "gui")]
                send_log(LogLevel::Warning, &msg);
            }
        }
    }

    /// Returns the archive written: beside the one asked for when that could not be replaced.
    fn save_bedrock(&mut self) -> Result<PathBuf, Box<dyn std::error::Error + Send + Sync>> {
        println!("{} Saving Bedrock world...", "[7/7]".bold());
        emit_gui_progress_update(90.0, "Saving Bedrock world...");

        match self.save_bedrock_internal() {
            Ok(archive) => {
                if archive != self.world_dir {
                    let msg = format!(
                        "'{}' could not be replaced, so the world was saved as '{}'.",
                        self.world_dir.display(),
                        archive.display()
                    );
                    eprintln!("Warning: {msg}");
                    #[cfg(feature = "gui")]
                    send_log(LogLevel::Warning, &msg);
                }
                Ok(archive)
            }
            Err(error) => {
                // The GUI shows this again and cuts it at 35 characters, so the cause leads.
                let user_msg = format!("Bedrock save: {} ({error})", error.reason());
                eprintln!("{user_msg}");
                #[cfg(feature = "gui")]
                emit_gui_error(&user_msg);
                Err(user_msg.into())
            }
        }
    }

    fn save_bedrock_internal(&mut self) -> Result<PathBuf, BedrockSaveError> {
        // Use the stored level name if available, otherwise extract from path
        let level_name = self.bedrock_level_name.clone().unwrap_or_else(|| {
            self.world_dir
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("Arnis World")
                .to_string()
        });

        BedrockWriter::new(
            self.world_dir.clone(),
            level_name,
            self.bedrock_spawn_point,
            self.ground.clone(),
            self.bedrock_extend_height,
            self.projection.clone(),
            self.scale,
            self.game_mode,
            self.world_time,
            self.start_with_map,
        )
        .with_ground_origin((self.ground_origin_x, self.ground_origin_z))
        .with_size_options(self.size_options)
        .with_mob_spawning(self.mob_spawning)
        .with_addon(self.bedrock_addon.take())
        .with_branding_map(self.branding_map_id)
        .with_signage(self.signage.clone(), self.preview.clone())
        .with_rotation(self.rotation)
        .write_world(&self.world, self.xzbbox, &self.llbbox)
    }

    /// Saves world metadata to a JSON file
    pub(crate) fn save_metadata(&mut self) -> Result<(), Box<dyn std::error::Error>> {
        let metadata_path = self.world_dir.join("metadata.json");

        let (xzbbox, llbbox) = match &self.metadata_extent {
            Some((xz, ll)) => (xz.clone(), *ll),
            None => (self.xzbbox.clone(), self.llbbox),
        };
        let metadata = WorldMetadata {
            min_mc_x: xzbbox.min_x(),
            max_mc_x: xzbbox.max_x(),
            min_mc_z: xzbbox.min_z(),
            max_mc_z: xzbbox.max_z(),

            min_geo_lat: llbbox.min().lat(),
            max_geo_lat: llbbox.max().lat(),
            min_geo_lon: llbbox.min().lng(),
            max_geo_lon: llbbox.max().lng(),

            projection: self.projection.clone(),
            scale: self.scale,
            rotation: self.rotation,
        };

        let contents = serde_json::to_string(&metadata)
            .map_err(|e| format!("Failed to serialize metadata to JSON: {}", e))?;

        // Atomic, since the pieces of a job write it side by side.
        crate::world_utils::replace_file_atomically(&metadata_path, contents.as_bytes())
            .map_err(|e| format!("Failed to write metadata to file: {e}"))?;

        Ok(())
    }
}

#[allow(dead_code)]
fn build_deterministic_uuid(id: &str, x: i32, y: i32, z: i32, face: i64) -> IntArray {
    let mut hash: i64 = 17;
    for byte in id.bytes() {
        hash = hash.wrapping_mul(31).wrapping_add(byte as i64);
    }
    hash = hash.wrapping_mul(31).wrapping_add(face);

    let seed_a = hash ^ (x as i64).wrapping_shl(32) ^ (y as i64).wrapping_mul(17);
    let seed_b = hash.rotate_left(7) ^ (z as i64).wrapping_mul(31) ^ (x as i64).wrapping_mul(13);

    IntArray::new(vec![
        (seed_a >> 32) as i32,
        seed_a as i32,
        (seed_b >> 32) as i32,
        seed_b as i32,
    ])
}

// Compile-time assertions that WorldEditor is thread-safe for shared reads.
// Needed for rayon-based parallel tile processing; the build fails here
// if anyone adds a non-Send/Sync field to WorldEditor.
#[allow(dead_code)]
const _: () = {
    fn assert_sync<T: Sync>() {}
    fn assert_send<T: Send>() {}
    fn check() {
        assert_sync::<WorldEditor<'_>>();
        assert_send::<WorldEditor<'_>>();
    }
};

/// Estimated resident MB of one queued region.
///
/// The flat figure is calibrated on a dense full-feature vanilla run (terrain + land cover +
/// Overture + 3D). `--fillground` is the one mode whose column follows the dimension rather
/// than the surface, so there it scales with the span the fill actually covers; a vanilla
/// span reproduces the flat figure exactly.
pub(crate) fn per_region_estimate_mb(fillground: bool) -> u64 {
    const BASE_MB: u64 = 26;
    const VANILLA_SPAN: i32 = DEFAULT_MAX_Y - DEFAULT_MIN_Y;
    if !fillground {
        return BASE_MB;
    }
    // The fill stops under the terrain, so a ceiling raised for a tower costs it nothing.
    let span = (common::terrain_top_y() - terrain_floor_y()).max(VANILLA_SPAN) as u64;
    BASE_MB * span / VANILLA_SPAN as u64
}

/// Thread count and queue depth for the flush pool. `threads` is throughput,
/// `capacity` is RAM. One region is evicted per merged tile, so covering a whole
/// batch without backpressure would need `capacity + threads >= tile_batch`. That is
/// the target, not a guarantee: both are clamped and capped by the RAM budget below,
/// so a wide batch still stalls the producer some. `flush_stall_ms` measures it.
pub(crate) fn flush_pool_params(
    tile_batch: usize,
    available_mb: u64,
    fillground: bool,
) -> (usize, usize) {
    let cores = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4);
    // `capacity + threads + 1` regions are alive at once, so budget the total rather
    // than each knob. Shared with should_stream_to_disk; measured is ~7 on a vanilla run.
    let per_region_mb = per_region_estimate_mb(fillground);
    let budget = if available_mb > 0 {
        // A tenth of free RAM, floored so the pool always beats the old single writer.
        ((available_mb / 10 / per_region_mb) as usize).clamp(5, 15)
    } else {
        15
    };

    let mut threads = cores.div_ceil(4).clamp(2, 6);
    threads = threads.min(budget.saturating_sub(2).max(1));
    if let Some(n) = std::env::var("ARNIS_FLUSH_THREADS")
        .ok()
        .and_then(|v| v.parse::<usize>().ok())
    {
        threads = n.clamp(1, 32);
    }

    // Evictions arrive one per merged tile, so a batch lands as a burst of that size.
    let mut capacity = tile_batch.saturating_sub(threads).clamp(3, 8);
    capacity = capacity.min(budget.saturating_sub(threads + 1).max(1));
    if let Some(q) = std::env::var("ARNIS_FLUSH_QUEUE")
        .ok()
        .and_then(|v| v.parse::<usize>().ok())
    {
        capacity = q.clamp(1, 64);
    }
    (threads, capacity)
}

/// Resident block-storage bytes of a region, as queued (before `compact()`).
fn region_storage_bytes(region: &common::RegionToModify) -> u64 {
    let mut bytes = 0u64;
    for chunk in region.chunks.values() {
        for section in chunk.sections.values() {
            bytes += section.storage.resident_bytes();
        }
    }
    bytes
}

/// The message a panic carried.
fn panic_text(payload: &(dyn std::any::Any + Send)) -> String {
    payload
        .downcast_ref::<&str>()
        .map(|s| s.to_string())
        .or_else(|| payload.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "panicked".to_string())
}

/// Background writer pool for stream-to-disk eviction. Regions taken off the merge
/// thread are compacted, serialized and written here, overlapping I/O with the next
/// batch's compute. At most `capacity + threads + 1` regions are alive at once; the
/// `+1` is the one the producer holds across `send`.
pub(crate) struct FlushWorker {
    tx: Option<std::sync::mpsc::SyncSender<(i32, i32, common::RegionToModify)>>,
    handles: Vec<std::thread::JoinHandle<Result<(), String>>>,
    // Real write error from the worker, so a failed handoff surfaces the cause
    // (disk full, permissions, ...) instead of a generic "terminated early".
    error: Arc<Mutex<Option<String>>>,
    // With a shared receiver the channel only closes when the LAST worker exits,
    // so a dead worker has to be advertised explicitly or errors go unnoticed.
    failed: Arc<std::sync::atomic::AtomicBool>,
    stall_ns: std::sync::atomic::AtomicU64,
    write_ns: Arc<std::sync::atomic::AtomicU64>,
    regions: Arc<std::sync::atomic::AtomicUsize>,
    bytes: std::sync::atomic::AtomicU64,
    bench: bool,
}

impl FlushWorker {
    pub(crate) fn spawn(
        ctx: java::RegionWriteCtx,
        capacity: usize,
        threads: usize,
        bench: bool,
    ) -> Self {
        use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize};
        let threads = threads.max(1);
        let (tx, rx) =
            std::sync::mpsc::sync_channel::<(i32, i32, common::RegionToModify)>(capacity.max(1));
        let rx = Arc::new(Mutex::new(rx));
        let ctx = Arc::new(ctx);
        let error = Arc::new(Mutex::new(None));
        let failed = Arc::new(AtomicBool::new(false));
        let write_ns = Arc::new(AtomicU64::new(0));
        let regions = Arc::new(AtomicUsize::new(0));

        let handles = (0..threads)
            .map(|_| {
                let rx = Arc::clone(&rx);
                let ctx = Arc::clone(&ctx);
                let error_w = Arc::clone(&error);
                let failed_w = Arc::clone(&failed);
                let write_ns = Arc::clone(&write_ns);
                let regions = Arc::clone(&regions);
                std::thread::spawn(move || -> Result<(), String> {
                    loop {
                        // Lock spans recv() only, never a write.
                        let item = {
                            let guard = rx.lock().unwrap_or_else(|p| p.into_inner());
                            guard.recv()
                        };
                        let Ok((rxx, rzz, mut region)) = item else {
                            return Ok(());
                        };
                        let started = bench.then(std::time::Instant::now);
                        region.compact_sections();
                        // A panic here would leave only "terminated early"; its message is the cause.
                        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                            ctx.write(rxx, rzz, &region)
                        }))
                        .unwrap_or_else(|payload| {
                            Err(format!("r.{rxx}.{rzz}.mca: {}", panic_text(&*payload)).into())
                        });
                        if let Some(t) = started {
                            write_ns.fetch_add(
                                t.elapsed().as_nanos() as u64,
                                std::sync::atomic::Ordering::Relaxed,
                            );
                            regions.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        }
                        if let Err(e) = result {
                            let msg = e.to_string();
                            if let Ok(mut slot) = error_w.lock() {
                                if slot.is_none() {
                                    *slot = Some(msg.clone());
                                }
                            }
                            failed_w.store(true, std::sync::atomic::Ordering::Release);
                            return Err(msg);
                        }
                    }
                })
            })
            .collect();

        Self {
            tx: Some(tx),
            handles,
            error,
            failed,
            stall_ns: AtomicU64::new(0),
            write_ns,
            regions,
            bytes: AtomicU64::new(0),
            bench,
        }
    }

    fn error_msg(&self) -> String {
        self.error
            .lock()
            .ok()
            .and_then(|slot| slot.clone())
            .unwrap_or_else(|| "flush worker terminated early".to_string())
    }

    /// Enqueue a region; blocks when the channel is full (backpressure). On
    /// failure the region is handed back unchanged (so the caller can keep it in
    /// RAM) alongside the worker's real error.
    fn send(
        &self,
        rx: i32,
        rz: i32,
        region: common::RegionToModify,
    ) -> Result<(), (common::RegionToModify, String)> {
        use std::sync::atomic::Ordering;
        let Some(tx) = self.tx.as_ref() else {
            return Err((region, "flush worker already finished".to_string()));
        };
        if self.failed.load(Ordering::Acquire) {
            return Err((region, self.error_msg()));
        }
        // Measured before the move, but only counted once the region is actually queued.
        let bytes = if self.bench {
            region_storage_bytes(&region)
        } else {
            0
        };
        let started = self.bench.then(std::time::Instant::now);
        let sent = tx.send((rx, rz, region));
        if let Some(t) = started {
            self.stall_ns
                .fetch_add(t.elapsed().as_nanos() as u64, Ordering::Relaxed);
        }
        match sent {
            Ok(()) => {
                self.bytes.fetch_add(bytes, Ordering::Relaxed);
                Ok(())
            }
            Err(std::sync::mpsc::SendError((_, _, region))) => Err((region, self.error_msg())),
        }
    }

    /// Close the queue and wait for all pending writes; propagates the first error.
    pub(crate) fn finish(mut self) -> Result<(), String> {
        use std::sync::atomic::Ordering;
        drop(self.tx.take());
        let mut first: Option<String> = None;
        for handle in self.handles.drain(..) {
            match handle.join() {
                Ok(Ok(())) => {}
                Ok(Err(e)) => {
                    first.get_or_insert(e);
                }
                Err(_) => {
                    first.get_or_insert_with(|| "flush worker panicked".to_string());
                }
            }
        }
        if self.bench {
            eprintln!(
                "[BENCHMARK] flush_stall_ms={}",
                self.stall_ns.load(Ordering::Relaxed) / 1_000_000
            );
            eprintln!(
                "[BENCHMARK] flush_write_ms={}",
                self.write_ns.load(Ordering::Relaxed) / 1_000_000
            );
            eprintln!(
                "[BENCHMARK] flush_regions={}",
                self.regions.load(Ordering::Relaxed)
            );
            eprintln!(
                "[BENCHMARK] flush_bytes_mb={}",
                self.bytes.load(Ordering::Relaxed) / (1024 * 1024)
            );
        }
        match first {
            Some(e) => Err(e),
            None => Ok(()),
        }
    }
}

impl Drop for FlushWorker {
    /// The error paths drop the worker instead of calling `finish`, and the GUI
    /// deletes the world directory right after; detached writers would race it.
    fn drop(&mut self) {
        drop(self.tx.take());
        for handle in self.handles.drain(..) {
            let _ = handle.join();
        }
    }
}

#[allow(dead_code)]
fn single_item(id: &str, slot: i8, count: i8) -> HashMap<String, Value> {
    let mut item = HashMap::new();
    item.insert("id".to_string(), Value::String(id.to_string()));
    item.insert("Slot".to_string(), Value::Byte(slot));
    item.insert("Count".to_string(), Value::Byte(count));
    item
}

#[cfg(test)]
mod eviction_guard_tests {
    use super::*;
    use crate::coordinate_system::cartesian::XZBBox;
    use crate::coordinate_system::geographic::LLBBox;

    fn flush_test_ctx(dir: &std::path::Path) -> java::RegionWriteCtx {
        java::RegionWriteCtx::new(
            dir.to_path_buf(),
            LLBBox::new(54.6, 9.9, 54.61, 9.91).unwrap(),
            None,
            false,
            false,
            None,
            None,
            None,
            java::RegionWriteMode::Fresh,
            (0, 0),
        )
    }

    /// One region with a single non-AIR block, so the writer has real work to do.
    fn flush_test_region() -> common::RegionToModify {
        let mut region = common::RegionToModify::default();
        let chunk = region.get_or_create_chunk(0, 0);
        let section = chunk.sections.get_or_default(0);
        section.storage.set(0, SMOOTH_STONE);
        region
    }

    /// Chunks stored in a written region file.
    fn stored_chunks(path: &std::path::Path) -> usize {
        let file = std::fs::File::open(path).unwrap();
        let mut region = fastanvil::Region::from_stream(file).unwrap();
        (0..32)
            .flat_map(|x| (0..32).map(move |z| (x, z)))
            .filter(|&(x, z)| region.read_chunk(x, z).unwrap().is_some())
            .count()
    }

    #[test]
    fn a_void_world_writes_only_the_chunks_the_area_touches() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("region").join("r.0.0.mca");
        let write = |void_world: bool| {
            java::RegionWriteCtx::new(
                dir.path().to_path_buf(),
                LLBBox::new(54.6, 9.9, 54.61, 9.91).unwrap(),
                None,
                false,
                void_world,
                None,
                None,
                None,
                java::RegionWriteMode::Fresh,
                (0, 0),
            )
            .write(0, 0, &flush_test_region())
            .unwrap();
        };

        write(false);
        assert_eq!(stored_chunks(&path), 1024, "a flat world fills the region");
        write(true);
        assert_eq!(
            stored_chunks(&path),
            1,
            "a void world leaves the rest to the void generator"
        );
    }

    #[test]
    fn flush_pool_writes_every_region_once() {
        let dir = tempfile::tempdir().unwrap();
        let worker = FlushWorker::spawn(flush_test_ctx(dir.path()), 4, 4, false);
        for i in 0..32 {
            assert!(worker.send(i, 0, flush_test_region()).is_ok());
        }
        worker.finish().unwrap();

        for i in 0..32 {
            let path = dir.path().join("region").join(format!("r.{i}.0.mca"));
            let len = std::fs::metadata(&path)
                .unwrap_or_else(|e| panic!("{path:?}: {e}"))
                .len();
            assert!(len > 0, "{path:?} is empty");
        }
    }

    #[test]
    fn flush_pool_reports_the_real_first_error() {
        // A file where the region directory should go, so create_dir_all fails.
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("region"), b"not a directory").unwrap();
        let worker = FlushWorker::spawn(flush_test_ctx(dir.path()), 2, 3, false);
        // Some sends may fail once a worker has died; the surfaced error must be the cause.
        for i in 0..16 {
            if let Err((_, msg)) = worker.send(i, 0, flush_test_region()) {
                assert!(
                    !msg.contains("terminated early"),
                    "expected the real I/O cause, got {msg:?}"
                );
            }
        }
        let err = worker.finish().unwrap_err();
        assert!(!err.is_empty());
    }

    #[test]
    fn flush_pool_fails_fast_after_a_worker_error() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("region"), b"not a directory").unwrap();
        let worker = FlushWorker::spawn(flush_test_ctx(dir.path()), 1, 2, false);
        // Keep sending until the failure is observed; with a shared receiver this only
        // works because `failed` is published explicitly.
        let mut refused = false;
        for i in 0..64 {
            if worker.send(i, 0, flush_test_region()).is_err() {
                refused = true;
                break;
            }
            std::thread::yield_now();
        }
        assert!(
            refused,
            "send kept accepting regions after every worker died"
        );
        let _ = worker.finish();
    }

    #[test]
    fn dropping_a_flush_worker_joins_its_threads() {
        // The error paths drop instead of calling finish, and the GUI deletes the world
        // directory straight after; a detached writer would race that removal.
        let dir = tempfile::tempdir().unwrap();
        {
            let worker = FlushWorker::spawn(flush_test_ctx(dir.path()), 4, 3, false);
            for i in 0..12 {
                assert!(worker.send(i, 0, flush_test_region()).is_ok());
            }
        }
        // Drop returned, so every write has landed and the directory is safe to remove.
        std::fs::remove_dir_all(dir.path().join("region")).unwrap();
    }

    // Writing an entity or chest to an already-evicted region must NOT resurrect it,
    // or the truncating final save wipes the region's real ground (the empty-spawn-chunk bug).
    #[test]
    fn writes_to_a_flushed_region_do_not_resurrect_it() {
        let xzbbox = XZBBox::rect_from_min_max(0, 0, 1023, 1023).unwrap();
        let llbbox = LLBBox::new(54.6, 9.9, 54.61, 9.91).unwrap();
        let mut editor = WorldEditor::new(std::env::temp_dir(), &xzbbox, llbbox);

        // Mark region (0,0) (blocks 0..511) as already streamed to disk.
        editor.flushed_regions.insert((0, 0));

        // All of these target region (0,0) and must be dropped.
        editor.add_entity("minecraft:item_frame", 100, 5, 100, None);
        editor.set_chest_with_items_absolute(100, 5, 100, vec![]);
        editor.set_block_absolute(SMOOTH_STONE, 100, 5, 100, None, None);

        assert!(
            !editor.world.regions.contains_key(&(0, 0)),
            "a flushed region must not be resurrected by entity/chest/block writes"
        );

        // A write to a non-flushed region still works.
        editor.add_entity("minecraft:item_frame", 600, 5, 600, None);
        assert!(
            editor.world.regions.contains_key(&(1, 1)),
            "writes to a resident region still land"
        );
    }

    #[test]
    fn frames_on_opposite_faces_of_one_cell_get_distinct_uuids() {
        let xzbbox = XZBBox::rect_from_min_max(0, 0, 63, 63).unwrap();
        let llbbox = LLBBox::new(54.6, 9.9, 54.61, 9.91).unwrap();
        let mut editor = WorldEditor::new(std::env::temp_dir(), &xzbbox, llbbox);
        editor.set_map_decals(true);
        // Two hosts with a one block gap, each showing a sign into that gap.
        editor.set_block_absolute(SMOOTH_STONE, 20, 5, 20, None, None);
        editor.set_block_absolute(SMOOTH_STONE, 20, 5, 22, None, None);
        assert!(editor.place_map_decal_ex(20, 5, 20, 3, 7, 0, false, false));
        assert!(editor.place_map_decal_ex(20, 5, 22, 2, 8, 0, false, false));
        assert!(!editor.place_map_decal_ex(20, 5, 22, 2, 9, 0, false, false));

        let mut uuids: Vec<Vec<i32>> = Vec::new();
        for region in editor.world.regions.values() {
            for chunk in region.chunks.values() {
                for m in chunk.decoded_entities().expect("entities read back") {
                    if let Some(Value::IntArray(u)) = m.get("UUID") {
                        uuids.push(u.iter().copied().collect());
                    }
                }
            }
        }
        assert_eq!(uuids.len(), 2);
        assert_ne!(uuids[0], uuids[1], "same cell, different face, same UUID");
    }

    /// The owning tile draws its own undergrowth; a halo copy would land on its
    /// water and under its trunks. Wood, leaves and ground still pass.
    #[test]
    fn a_tile_halo_keeps_no_undergrowth() {
        let xzbbox = XZBBox::rect_from_min_max(0, 0, 63, 63).unwrap();
        let llbbox = LLBBox::new(54.6, 9.9, 54.61, 9.91).unwrap();
        let mut editor = WorldEditor::new(std::env::temp_dir(), &xzbbox, llbbox);
        editor.set_strict_bounds(0, 0, 31, 63);
        for (x, block) in [
            (10, GRASS),
            (40, GRASS),
            (41, CORNFLOWER),
            (42, OAK_LOG),
            (43, OAK_LEAVES),
        ] {
            editor.set_block_absolute(block, x, 1, 10, None, None);
        }
        assert!(
            editor.block_exists_absolute(10, 1, 10),
            "owned undergrowth stays"
        );
        assert!(!editor.block_exists_absolute(40, 1, 10));
        assert!(!editor.block_exists_absolute(41, 1, 10));
        assert!(editor.block_exists_absolute(42, 1, 10), "halo wood passes");
        assert!(editor.block_exists_absolute(43, 1, 10), "halo leaves pass");
    }

    #[test]
    fn a_drawn_outline_keeps_every_write_inside_it() {
        // The south-west triangle of a 64x64 square, as a tile editor sees it too.
        let xzbbox = XZBBox::rect_from_min_max(0, 0, 63, 63)
            .unwrap()
            .with_outline(vec![vec![vec![(0.0, 0.0), (0.0, 63.0), (63.0, 63.0)]]])
            .unwrap();
        let llbbox = LLBBox::new(54.6, 9.9, 54.61, 9.91).unwrap();
        // The filler height is a process global other tests move.
        let _g = FLOOR_TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        for bbox in [xzbbox.clone(), xzbbox.crop(0, 0, 40, 63).unwrap()] {
            let mut editor = WorldEditor::new(std::env::temp_dir(), &bbox, llbbox);
            let (inside, outside) = ((5, 50), (30, 5));
            for (x, z) in [inside, outside] {
                editor.set_block_absolute(STONE, x, 1, z, None, None);
                editor.set_block_if_absent_absolute(STONE, x, 2, z);
                editor.fill_column_absolute(STONE, x, z, 3, 5, false);
                editor.fill_column_with_absolute(x, z, 6, 7, |_| STONE);
            }
            for y in 1..=7 {
                assert!(editor.block_exists_absolute(inside.0, y, inside.1), "y {y}");
                assert!(
                    !editor.block_exists_absolute(outside.0, y, outside.1),
                    "y {y}"
                );
            }
            // The flat filler goes only where the outline leaves a column out.
            editor.set_filler_outside_outline(inside.0, inside.1);
            editor.set_filler_outside_outline(outside.0, outside.1);
            editor.set_filler_outside_outline(70, 5);
            let y = base_chunk_y();
            assert!(!editor.block_exists_absolute(70, y, 5));
            assert!(editor.block_exists_absolute(outside.0, y, outside.1));
            if !(1..=7).contains(&y) {
                assert!(!editor.block_exists_absolute(inside.0, y, inside.1));
            }
        }
    }

    #[test]
    fn solid_blocks_that_read_like_plants_are_not_passable() {
        for solid in [
            "grass_block",
            "snow_block",
            "flower_pot",
            "stone",
            "oak_planks",
        ] {
            assert!(!is_passable_cover(solid), "{solid}");
        }
        for cover in [
            "short_grass",
            "tall_grass",
            "fern",
            "snow",
            "poppy",
            "white_carpet",
        ] {
            assert!(is_passable_cover(cover), "{cover}");
        }
    }

    #[test]
    fn wall_signs_reject_floor_and_ceiling_facings() {
        let xzbbox = XZBBox::rect_from_min_max(0, 0, 63, 63).unwrap();
        let llbbox = LLBBox::new(54.6, 9.9, 54.61, 9.91).unwrap();
        let mut editor = WorldEditor::new(std::env::temp_dir(), &xzbbox, llbbox);
        editor.set_block_absolute(SMOOTH_STONE, 10, 5, 10, None, None);
        assert!(!editor.place_wall_sign(10, 5, 10, 2, &["x"]));
        editor.set_signage(Arc::new(
            crate::element_processing::signage::SignageContext::with_keys(Vec::new()),
        ));
        for facing in [0i8, 1] {
            assert!(!editor.place_wall_sign(10, 5, 10, facing, &["x"]));
        }
        assert!(editor.place_wall_sign(10, 5, 10, 2, &["x"]));
    }

    #[test]
    fn geo_at_inverts_the_mercator_map() {
        use crate::coordinate_system::transformation::CoordTransformer;
        use crate::projection::WebMercatorProjection;
        // A tall area, where Mercator latitude is far from linear.
        let llbbox = LLBBox::new(50.0, 9.9, 60.0, 10.0).unwrap();
        let proj = WebMercatorProjection::new(55.0, 9.95, 0.01);
        let (_, xzbbox) = CoordTransformer::with_projection(&llbbox, 0.01, proj).unwrap();
        let mut editor = WorldEditor::new(std::env::temp_dir(), &xzbbox, llbbox);
        editor.set_mercator(Some(proj));
        for lat in [50.5, 53.0, 57.0, 59.5] {
            let z = proj.z_for_lat(lat).floor() as i32;
            let (got, _) = editor.geo_at(0, z);
            assert!((got - lat).abs() < 0.01, "{lat}: {got}");
        }
    }
}

#[cfg(test)]
mod road_override_merge_tests {
    use super::*;
    use crate::coordinate_system::geographic::LLBBox;
    use std::collections::HashSet;

    #[test]
    fn each_cell_keeps_its_owners_road_height_whatever_the_merge_order() {
        let xzbbox = XZBBox::rect_from_min_max(0, 0, 1023, 511).unwrap();
        let llbbox = LLBBox::new(54.6, 9.9, 54.61, 9.91).unwrap();
        // Both tiles redo one road across the world and past its western edge, at their own heights.
        let road = |y: i32| {
            let mut road = ColumnYs::default();
            for (x, z) in [(100, 5), (700, 5), (-10, 5)] {
                road.insert(x, z, y);
            }
            road
        };
        let (west, east) = ((0, 0, 511, 511), (512, 0, 1023, 511));
        for order in [[(west, 10), (east, 20)], [(east, 20), (west, 10)]] {
            let mut editor = WorldEditor::new(std::env::temp_dir(), &xzbbox, llbbox);
            for (owned, y) in order {
                editor.merge_road_surface_overrides(road(y), owned, None);
            }
            assert_eq!(editor.get_ground_level(100, 5), 10);
            assert_eq!(editor.get_ground_level(700, 5), 20);
            // No tile owns a cell outside the world, so the last one merged keeps it.
            assert_eq!(editor.get_ground_level(-10, 5), order[1].1);
        }

        let mut editor = WorldEditor::new(std::env::temp_dir(), &xzbbox, llbbox);
        let regions: HashSet<(i32, i32)> = [(0, 0)].into();
        editor.merge_road_surface_overrides(road(20), east, Some(&regions));
        assert_eq!(
            editor.get_ground_level(700, 5),
            0,
            "outside the kept regions"
        );
    }

    #[test]
    fn a_written_region_lets_go_of_its_roads_only() {
        let xzbbox = XZBBox::rect_from_min_max(0, 0, 1023, 511).unwrap();
        let llbbox = LLBBox::new(54.6, 9.9, 54.61, 9.91).unwrap();
        let mut editor = WorldEditor::new(std::env::temp_dir(), &xzbbox, llbbox);
        let mut road = ColumnYs::default();
        road.insert(100, 5, 10);
        road.insert(700, 5, 20);
        editor.merge_road_surface_overrides(road, (0, 0, 1023, 511), None);
        editor.release_road_surface_overrides(0, 0);
        assert_eq!(editor.get_ground_level(100, 5), 0);
        assert_eq!(editor.get_ground_level(700, 5), 20);
    }
}

#[cfg(test)]
mod metadata_tests {
    use super::*;

    fn metadata(rotation: f64) -> String {
        serde_json::to_string(&WorldMetadata {
            min_mc_x: 0,
            max_mc_x: 99,
            min_mc_z: 0,
            max_mc_z: 49,
            min_geo_lat: 48.0,
            max_geo_lat: 48.001,
            min_geo_lon: 11.0,
            max_geo_lon: 11.002,
            projection: "local".to_string(),
            scale: 1.0,
            rotation,
        })
        .unwrap()
    }

    #[test]
    fn the_turn_is_recorded_only_for_a_turned_world() {
        // An unturned world writes what it always wrote.
        assert!(!metadata(0.0).contains("rotation"));
        let turned: serde_json::Value = serde_json::from_str(&metadata(-28.9)).unwrap();
        assert_eq!(turned["rotation"], serde_json::json!(-28.9));
        assert_eq!(turned["maxMcX"], serde_json::json!(99));
    }
}
