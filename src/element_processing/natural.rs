use crate::args::Args;
use crate::block_definitions::*;
use crate::bresenham::bresenham_line;
use crate::climate::Climate;
use crate::deterministic_rng::{coord_rng, element_rng};
use crate::element_processing::bridges::BridgeSurfaceMap;
use crate::element_processing::bush::{self, place_bush, BushKind};
use crate::element_processing::tree::{Tree, TreeType};
use crate::floodfill_cache::{
    edge_in_hole, in_hole, is_oversized_ring, BuildingFootprintBitmap, FloodFillCache, Holes,
    InnerRings,
};
use crate::ground_generation::FOREST_LITTER;
use crate::osm_parser::{ProcessedElement, ProcessedMemberRole, ProcessedRelation, ProcessedWay};
use crate::terrain_surface::Rock;
use crate::trees::mapped::{tree_row_positions, MappedTree};
use crate::world_editor::WorldEditor;
use rand::{prelude::IndexedRandom, RngExt};

pub fn generate_natural(
    editor: &mut WorldEditor,
    element: &ProcessedElement,
    args: &Args,
    flood_fill_cache: &FloodFillCache,
    building_footprints: &BuildingFootprintBitmap,
    bridge_surface: &BridgeSurfaceMap,
) {
    natural_area(
        editor,
        element,
        args,
        flood_fill_cache,
        building_footprints,
        bridge_surface,
        None,
    );
}

/// A natural feature less the cells of `holes`.
fn natural_area(
    editor: &mut WorldEditor,
    element: &ProcessedElement,
    args: &Args,
    flood_fill_cache: &FloodFillCache,
    building_footprints: &BuildingFootprintBitmap,
    bridge_surface: &BridgeSurfaceMap,
    holes: Option<&Holes>,
) {
    if let Some(natural_type) = element.tags().get("natural") {
        if natural_type == "tree" {
            if let ProcessedElement::Node(node) = element {
                let mapped = MappedTree::from_tags(&node.tags, node.id);
                Tree::create_mapped(
                    editor,
                    (node.x, 1, node.z),
                    &mapped,
                    Some(building_footprints),
                    Some(bridge_surface),
                );
            }
        } else if natural_type == "tree_row" {
            if let ProcessedElement::Way(way) = element {
                let mapped = MappedTree::from_tags(&way.tags, way.id);
                for (x, z) in tree_row_positions(&way.nodes, editor.scale()) {
                    Tree::create_mapped(
                        editor,
                        (x, 1, z),
                        &mapped,
                        Some(building_footprints),
                        Some(bridge_surface),
                    );
                }
            }
        } else {
            let mut previous_node: Option<(i32, i32)> = None;
            let mut corner_count: i32 = 0;
            let mut current_natural: Vec<(i32, i32)> = vec![];

            // Determine block type based on natural tag
            let block_type: Block = match natural_type.as_str() {
                "scrub" | "grassland" | "wood" | "heath" => GRASS_BLOCK,
                "sand" | "dune" => SAND,
                "beach" | "shoal" => beach_block(element.tags().get("surface")),
                "water" | "reef" | "bay" => WATER,
                "bare_rock" | "rock" | "stone" => STONE,
                "shingle" => GRAVEL,
                "blockfield" => COBBLESTONE,
                "scree" => GRAVEL,
                "glacier" => PACKED_ICE,
                "mud" | "wetland" => MUD,
                "saddle" | "ridge" => STONE,
                "shrubbery" | "tundra" | "hill" => GRASS_BLOCK,
                "cliff" => STONE,
                _ => GRASS_BLOCK,
            };

            // Per-block rock variation; bare rock takes the patchy ground of `Rock::bare`.
            let rock_variation = matches!(
                natural_type.as_str(),
                "blockfield" | "cliff" | "saddle" | "ridge"
            );

            let ProcessedElement::Way(way) = element else {
                return;
            };

            // Resolve the fill before painting the edge. It is cached, so this costs nothing
            // extra. A closed ring that comes back empty is one the fill refused for size, and
            // drawing its edge anyway leaves a border around ground nothing ever filled.
            // Hole cells are skipped where read, so the shared fill is not copied.
            let filled_area = flood_fill_cache.get_or_compute(way, args.timeout.as_ref());
            if filled_area.is_empty() && is_oversized_ring(way) {
                return;
            }

            // Process natural nodes to fill the area
            for node in &way.nodes {
                let x: i32 = node.x;
                let z: i32 = node.z;

                if let Some(prev) = previous_node {
                    // Generate the line of coordinates between the two nodes
                    let bresenham_points: Vec<(i32, i32, i32)> =
                        bresenham_line(prev.0, 0, prev.1, x, 0, z);
                    for (bx, _, bz) in bresenham_points {
                        // Don't overwrite road blocks with natural ground, nor run through a hole
                        if !edge_in_hole(holes, bx, bz)
                            && !editor.surface_is_sealed(bx, bz)
                            && !editor.check_for_block(
                                bx,
                                0,
                                bz,
                                Some(&[
                                    BLACK_CONCRETE,
                                    GRAY_CONCRETE_POWDER,
                                    CYAN_TERRACOTTA,
                                    GRAY_CONCRETE,
                                    LIGHT_GRAY_CONCRETE,
                                    WHITE_CONCRETE,
                                    DIRT_PATH,
                                    SMOOTH_STONE,
                                ]),
                            )
                        {
                            let b = if natural_type == "scree" {
                                let climate = editor.local_climate(bx, bz);
                                let climate = climate.unwrap_or_else(|| editor.climate());
                                let rock =
                                    Rock::at(climate, bx, bz, |sx, sz| editor.ecoregion(sx, sz));
                                editor.mark_ground(crate::world_editor::GroundMark::Scree, bx, bz);
                                scree_block(rock, bx, bz, editor.terrain_gradient(bx, bz))
                            } else if rock_variation {
                                vary_rock_block(block_type, bx, bz)
                            } else {
                                block_type
                            };
                            editor.set_block(b, bx, 0, bz, None, None);
                        }
                    }

                    current_natural.push((x, z));
                    corner_count += 1;
                }

                previous_node = Some((x, z));
            }

            // If there are natural nodes, flood-fill the area using cache
            if corner_count > 0 {
                let leaf_type_tagged = matches!(
                    element.tags().get("leaf_type").map(String::as_str),
                    Some("broadleaved" | "needleleaved")
                );
                let trees_ok_to_generate: Vec<TreeType> = {
                    let mut trees: Vec<TreeType> = vec![];
                    if let Some(leaf_type) = element.tags().get("leaf_type") {
                        match leaf_type.as_str() {
                            "broadleaved" => {
                                trees.push(TreeType::Oak);
                                trees.push(TreeType::Birch);
                                trees.push(TreeType::TallOak);
                                trees.push(TreeType::Bush);
                                trees.push(TreeType::AzaleaBush);
                            }
                            "needleleaved" => {
                                trees.push(TreeType::Spruce);
                                trees.push(TreeType::Pine);
                            }
                            _ => {
                                trees.push(TreeType::Oak);
                                trees.push(TreeType::Spruce);
                                trees.push(TreeType::Birch);
                                trees.push(TreeType::TallOak);
                                trees.push(TreeType::Pine);
                                trees.push(TreeType::Bush);
                                trees.push(TreeType::AzaleaBush);
                            }
                        }
                    } else {
                        trees.push(TreeType::Oak);
                        trees.push(TreeType::Spruce);
                        trees.push(TreeType::Birch);
                        trees.push(TreeType::TallOak);
                        trees.push(TreeType::Bush);
                        trees.push(TreeType::AzaleaBush);
                    }
                    trees
                };

                // Use deterministic RNG seeded by element ID for consistent results across region boundaries
                let mut rng = element_rng(way.id);

                // Blocks that natural areas should not overwrite
                let protected_blocks: &[Block] = &[
                    BLACK_CONCRETE,
                    GRAY_CONCRETE_POWDER,
                    CYAN_TERRACOTTA,
                    GRAY_CONCRETE,
                    LIGHT_GRAY_CONCRETE,
                    WHITE_CONCRETE,
                    DIRT_PATH,
                    SMOOTH_STONE,
                    WATER,
                ];

                let mut wetland_puddles: Vec<(i32, i32)> = Vec::new();
                let area_climate = editor.climate();
                let is_sand = natural_type == "sand";
                // Scrub and grassland in dry country keep the region's own ground, not a lawn.
                let dry_kind = matches!(natural_type.as_str(), "scrub" | "grassland" | "heath");
                let bare_rock = matches!(natural_type.as_str(), "bare_rock" | "rock" | "stone");
                let scree = natural_type == "scree";

                let plants_here = piece_plants_at(args);
                let woods_by_cell = woods_by_cell(args);
                let mut shrubbery = None;
                let wild = matches!(
                    natural_type.as_str(),
                    "wood" | "scrub" | "grassland" | "heath" | "wetland"
                );
                for &(x, z) in filled_area.iter() {
                    if in_hole(holes, x, z) {
                        continue;
                    }
                    // Nothing lands outside this editor, and no draw happens before the
                    // ownership check below, so the rest of a large area costs nothing.
                    // Owned cells, such as One World's clip margin, still take their draws.
                    if !editor.in_bounds(x, z) && !editor.owns(x, z) {
                        continue;
                    }
                    if wild {
                        editor.mark_ground(crate::world_editor::GroundMark::Wild, x, z);
                    }
                    let climate = editor.local_climate(x, z).unwrap_or(area_climate);
                    let arid = is_sand
                        && matches!(
                            climate,
                            Climate::HotDesert
                                | Climate::HotSteppe
                                | Climate::ColdDesert
                                | Climate::ColdSteppe
                        );
                    let dry_ground = dry_kind && climate.is_dry();
                    let needs_rock = dry_ground || bare_rock || scree || block_type == SAND;
                    // Per cell, so an area on the red earth border matches the ground beside it.
                    let rock = if needs_rock {
                        Rock::at(climate, x, z, |sx, sz| editor.ecoregion(sx, sz))
                    } else {
                        Rock::Grey
                    };
                    let block_type = if block_type == SAND && rock == Rock::Red {
                        RED_SAND
                    } else {
                        block_type
                    };
                    // Roads, paths and paved areas keep their own surface. Checked
                    // by mask because a gravel or dirt road is not in the block list.
                    let sealed = editor.surface_is_sealed(x, z);
                    let wood_floor = (natural_type == "wood")
                        .then(|| editor.forest_floor_at(x, z))
                        .flatten();
                    if !sealed && !editor.check_for_block(x, 0, z, Some(protected_blocks)) {
                        let b = if dry_ground {
                            dry_ground_block(editor, climate, x, z, rock).unwrap_or(block_type)
                        } else if bare_rock {
                            rock.bare(x, z).0
                        } else if scree {
                            editor.mark_ground(crate::world_editor::GroundMark::Scree, x, z);
                            scree_block(rock, x, z, editor.terrain_gradient(x, z))
                        } else if rock_variation {
                            vary_rock_block(block_type, x, z)
                        } else if let Some(floor) = wood_floor {
                            floor
                        } else if natural_type == "heath" {
                            heath_ground(x, z)
                        } else if natural_type == "glacier" {
                            glacier_block(editor, x, z)
                        } else {
                            block_type
                        };
                        editor.set_block(b, x, 0, z, None, None);
                    }
                    if sealed {
                        continue;
                    }
                    // Generate custom layer instead of dirt, must be stone on the lowest level
                    match natural_type.as_str() {
                        "beach" | "sand" | "dune" | "shoal" => {
                            editor.set_block(block_type, x, 0, z, None, None);
                        }
                        "glacier" => {
                            editor.set_block(glacier_block(editor, x, z), x, 0, z, None, None);
                            editor.set_block(STONE, x, -1, z, None, None);
                        }
                        _ => {}
                    }

                    // Generate surface elements
                    if editor.check_for_block(x, 0, z, Some(&[WATER])) {
                        continue;
                    }
                    // Only this tile's own cells get plants and trees: a neighbouring
                    // tile's halo copy draws its own random sequence, so its plants and
                    // trees would land on this tile's water and under its trunks. Wetland
                    // puddles are positional, so halo cells still record them, and the
                    // ring and cane around a puddle just across the seam come out whole.
                    if !editor.owns(x, z) {
                        if natural_type == "wetland"
                            && wetland_puddle_cell(element.tags(), x, z)
                            && try_place_wetland_puddle(editor, x, z)
                        {
                            wetland_puddles.push((x, z));
                        }
                        continue;
                    }
                    // A piece's halo cells take their draws but root no trees or bushes.
                    let roots = plants_here(x, z);
                    match natural_type.as_str() {
                        "scrub" | "grassland" | "heath"
                            if dry_ground
                                && !editor.check_for_block(x, 0, z, Some(&[GRASS_BLOCK])) =>
                        {
                            if rng.random_range(0..60) == 0 {
                                editor.set_block(DEAD_BUSH, x, 1, z, None, None);
                            }
                        }
                        "grassland" => {
                            if !editor.check_for_block(x, 0, z, Some(&[GRASS_BLOCK])) {
                                continue;
                            }
                            if rng.random_bool(0.6) {
                                editor.set_block(GRASS, x, 1, z, None, None);
                            }
                        }
                        "heath" => {
                            if !editor.check_for_block(x, 0, z, Some(HEATH_GROUND)) {
                                continue;
                            }
                            // Heather in low clumps, flowering where they are thickest.
                            let clump =
                                crate::ground_generation::patch_noise(x, z, 4, SALT_HEATHER);
                            // Every piece skips the draw here, so halo cells stay in step.
                            if clump < HEATHER_SHARE {
                                if roots {
                                    let leaf = if clump < HEATHER_SHARE * 0.45 {
                                        FLOWERING_AZALEA_LEAVES
                                    } else {
                                        AZALEA_LEAVES
                                    };
                                    editor.set_block(leaf, x, 1, z, None, None);
                                }
                                continue;
                            }
                            let random_choice = rng.random_range(0..500);
                            if random_choice < 33 {
                                if random_choice <= 2 {
                                    editor.set_block(COBBLESTONE, x, 0, z, None, None);
                                } else if random_choice < 6 {
                                    if roots {
                                        place_bush(editor, x, z, BushKind::Low);
                                    }
                                } else {
                                    editor.set_block(GRASS, x, 1, z, None, None);
                                }
                            } else if random_choice < 39 {
                                editor.set_block(ALLIUM, x, 1, z, None, None);
                            }
                        }
                        "scrub" => {
                            if !editor.check_for_block(x, 0, z, Some(&[GRASS_BLOCK])) {
                                continue;
                            }
                            let random_choice = rng.random_range(0..500);
                            if random_choice == 0 && editor.land_cover_backs_trees(x, z) {
                                if roots {
                                    Tree::create(
                                        editor,
                                        (x, 1, z),
                                        Some(building_footprints),
                                        Some(bridge_surface),
                                    );
                                }
                            } else if random_choice == 1 {
                                crate::ground_decoration::place_scattered_flower(
                                    editor,
                                    x,
                                    z,
                                    crate::ground_decoration::FlowerSetting::Meadow,
                                );
                            } else if random_choice < 40 {
                                if roots {
                                    place_bush(editor, x, z, BushKind::Wild);
                                }
                            } else if random_choice < 300 {
                                if random_choice < 250 {
                                    editor.set_block(GRASS, x, 1, z, None, None);
                                } else {
                                    place_tall_grass(editor, x, z);
                                }
                            }
                        }
                        "wood" => {
                            if !editor.check_for_block(x, 0, z, Some(&[GRASS_BLOCK]))
                                && !editor.check_for_block(x, 0, z, Some(FOREST_LITTER))
                            {
                                continue;
                            }
                            // Litter carries the odd fern, a sward under crowns thins out.
                            let litter = editor.check_for_block(x, 0, z, Some(FOREST_LITTER));
                            let floor = wood_floor.is_some();
                            let density = crate::ground_generation::value_noise_01(x, z, 32);
                            let tree_threshold = ((60.0 - density * 45.0) as i32).max(5);
                            let mut cell = woods_by_cell.then(|| coord_rng(x, z, way.id));
                            let spawn_tree = cell
                                .as_mut()
                                .unwrap_or(&mut rng)
                                .random_range(0..tree_threshold)
                                == 0;
                            let random_choice: i32 = rng.random_range(0..30);
                            if spawn_tree {
                                let tree_type = *trees_ok_to_generate
                                    .choose(cell.as_mut().unwrap_or(&mut rng))
                                    .unwrap_or(&TreeType::Oak);
                                if roots || woods_by_cell {
                                    Tree::create_of_type(
                                        editor,
                                        (x, 1, z),
                                        tree_type,
                                        Some(building_footprints),
                                        Some(bridge_surface),
                                        false,
                                        leaf_type_tagged,
                                    );
                                }
                            } else if random_choice == 1 {
                                crate::ground_decoration::place_scattered_flower(
                                    editor,
                                    x,
                                    z,
                                    crate::ground_decoration::FlowerSetting::Forest,
                                );
                            } else if litter {
                                if random_choice <= 3 {
                                    editor.set_block(FERN, x, 1, z, None, None);
                                }
                            } else if random_choice <= if floor { 5 } else { 12 } {
                                editor.set_block(GRASS, x, 1, z, None, None);
                            }
                        }
                        // Dead bushes belong to deserts; coastal dunes elsewhere stay bare.
                        "sand"
                            if arid
                                && editor.check_for_block(x, 0, z, Some(&[SAND, RED_SAND]))
                                && rng.random_range(0..100) == 1 =>
                        {
                            editor.set_block(DEAD_BUSH, x, 1, z, None, None);
                        }
                        "shoal" if rng.random_bool(0.05) => {
                            editor.set_block(WATER, x, 0, z, Some(&[SAND, RED_SAND, GRAVEL]), None);
                        }
                        "wetland" => {
                            let wetland_type = element
                                .tags()
                                .get("wetland")
                                .map(String::as_str)
                                .unwrap_or("");
                            // Wetland without water blocks
                            if matches!(wetland_type, "wet_meadow" | "fen") {
                                if rng.random_bool(0.3) {
                                    editor.set_block(GRASS_BLOCK, x, 0, z, Some(&[MUD]), None);
                                }
                                editor.set_block(GRASS, x, 1, z, None, None);
                                continue;
                            }
                            // Tidalflat stays bare mud with scattered water, no mosaic
                            if wetland_type == "tidalflat" {
                                if rng.random_bool(0.3) {
                                    editor.set_block(WATER, x, 0, z, Some(&[MUD]), None);
                                }
                                continue;
                            }
                            // Positional wet/dry mosaic; puddle cells take water and skip vegetation
                            let wet = wetland_wet_zone(x, z);
                            if wetland_puddle_cell(element.tags(), x, z) {
                                if try_place_wetland_puddle(editor, x, z) {
                                    wetland_puddles.push((x, z));
                                }
                                continue;
                            }
                            if wet {
                                if crate::ground_generation::value_noise_01(x + 53, z + 71, 8)
                                    > 0.55
                                {
                                    editor.set_block(COARSE_DIRT, x, 0, z, Some(&[MUD]), None);
                                }
                            } else if rng.random_bool(0.4) {
                                editor.set_block(GRASS_BLOCK, x, 0, z, Some(&[MUD]), None);
                            }
                            if !editor.check_for_block(
                                x,
                                0,
                                z,
                                Some(&[MUD, MOSS_BLOCK, COARSE_DIRT, GRASS_BLOCK, DIRT]),
                            ) {
                                continue;
                            }
                            match wetland_type {
                                "reedbed" => {
                                    if rng.random_range(0..100) < 45 {
                                        place_tall_grass(editor, x, z);
                                    }
                                }
                                "swamp" | "mangrove" => {
                                    let r: i32 = rng.random_range(0..40);
                                    if r == 0 {
                                        let tree_type = if wetland_type == "mangrove" {
                                            TreeType::Mangrove
                                        } else if rng.random_bool(0.6) {
                                            TreeType::Willow
                                        } else {
                                            TreeType::Mangrove
                                        };
                                        if roots {
                                            Tree::create_of_type(
                                                editor,
                                                (x, 1, z),
                                                tree_type,
                                                Some(building_footprints),
                                                Some(bridge_surface),
                                                false,
                                                true,
                                            );
                                        }
                                    } else if r < 15 {
                                        place_grass_or_tall(editor, &mut rng, x, z);
                                    }
                                }
                                "bog" => {
                                    // Sphagnum lawn with brown hummocks, mud left in the
                                    // wettest hollows.
                                    let (peat, _) = crate::terrain_surface::peat_bog(x, z);
                                    if peat != MUD {
                                        editor.set_block(
                                            peat,
                                            x,
                                            0,
                                            z,
                                            Some(&[MUD, COARSE_DIRT, GRASS_BLOCK]),
                                            None,
                                        );
                                    }
                                    if rng.random_bool(0.08) {
                                        place_grass_or_tall(editor, &mut rng, x, z);
                                    }
                                }
                                _ => place_grass_or_tall(editor, &mut rng, x, z),
                            }
                        }
                        "saddle" => {
                            // Saddle areas - lowest point between peaks, mix of stone and grass
                            let terrain_chance = rng.random_range(0..100);
                            if terrain_chance < 30 {
                                // 30% chance for exposed stone
                                editor.set_block(STONE, x, 0, z, None, None);
                            } else if terrain_chance < 50 {
                                // 20% chance for gravel/rocky terrain
                                editor.set_block(GRAVEL, x, 0, z, None, None);
                            } else {
                                // 50% chance for grass
                                editor.set_block(GRASS_BLOCK, x, 0, z, None, None);
                                if rng.random_bool(0.4) {
                                    // 40% chance for grass on top
                                    editor.set_block(GRASS, x, 1, z, None, None);
                                }
                            }
                        }
                        "ridge" => {
                            // Ridge areas - elevated crest, mostly rocky with some vegetation
                            let ridge_chance = rng.random_range(0..100);
                            if ridge_chance < 60 {
                                // 60% chance for stone/rocky terrain
                                let rock_type = match rng.random_range(0..4) {
                                    0 => STONE,
                                    1 => COBBLESTONE,
                                    2 => GRANITE,
                                    _ => ANDESITE,
                                };
                                editor.set_block(rock_type, x, 0, z, None, None);
                            } else {
                                // 40% chance for grass with sparse vegetation
                                editor.set_block(GRASS_BLOCK, x, 0, z, None, None);
                                let vegetation_chance = rng.random_range(0..100);
                                if vegetation_chance < 20 {
                                    // 20% chance for grass
                                    editor.set_block(GRASS, x, 1, z, None, None);
                                } else if vegetation_chance < 25 && roots {
                                    // 5% chance for small shrubs
                                    place_bush(editor, x, z, BushKind::Low);
                                }
                            }
                        }
                        "shrubbery" => {
                            let bed = shrubbery.get_or_insert_with(|| {
                                let first = filled_area.first().copied().unwrap_or((x, z));
                                Shrubbery::new(editor, way, filled_area.len(), first)
                            });
                            bed.plant(editor, x, z);
                        }
                        "tundra" => {
                            // Treeless habitat with low vegetation, mosses, lichens
                            if !editor.check_for_block(x, 0, z, Some(&[GRASS_BLOCK])) {
                                continue;
                            }
                            let tundra_chance = rng.random_range(0..100);
                            if tundra_chance < 40 {
                                // 40% chance for grass (sedges, grasses)
                                editor.set_block(GRASS, x, 1, z, None, None);
                            } else if tundra_chance < 60 {
                                // 20% chance for moss
                                editor.set_block(MOSS_BLOCK, x, 0, z, Some(&[GRASS_BLOCK]), None);
                            } else if tundra_chance < 70 {
                                // 10% chance for dead bush (lichens)
                                editor.set_block(DEAD_BUSH, x, 1, z, None, None);
                            }
                            // 30% chance for bare ground (no surface block)
                        }
                        "cliff" => {
                            // Cliff areas - predominantly stone with minimal vegetation
                            let cliff_chance = rng.random_range(0..100);
                            if cliff_chance < 90 {
                                // 90% chance for stone variants
                                let stone_type = match rng.random_range(0..4) {
                                    0 => STONE,
                                    1 => COBBLESTONE,
                                    2 => ANDESITE,
                                    _ => DIORITE,
                                };
                                editor.set_block(stone_type, x, 0, z, None, None);
                            } else {
                                // 10% chance for gravel/loose rock
                                editor.set_block(GRAVEL, x, 0, z, None, None);
                            }
                        }
                        "hill" => {
                            // Hill areas - elevated terrain with sparse trees and mostly grass
                            if !editor.check_for_block(x, 0, z, Some(&[GRASS_BLOCK])) {
                                continue;
                            }
                            let hill_chance = rng.random_range(0..1000);
                            if hill_chance == 0 && editor.land_cover_backs_trees(x, z) {
                                // 0.1% chance for rare trees
                                if roots {
                                    Tree::create(
                                        editor,
                                        (x, 1, z),
                                        Some(building_footprints),
                                        Some(bridge_surface),
                                    );
                                }
                            } else if hill_chance < 50 {
                                // 5% chance for flowers
                                crate::ground_decoration::place_scattered_flower(
                                    editor,
                                    x,
                                    z,
                                    crate::ground_decoration::FlowerSetting::Meadow,
                                );
                            } else if hill_chance < 600 {
                                // 55% chance for grass
                                editor.set_block(GRASS, x, 1, z, None, None);
                            } else if hill_chance < 650 {
                                // 5% chance for tall grass
                                place_tall_grass(editor, x, z);
                            }
                            // 35% chance for bare grass block
                        }
                        _ => {}
                    }
                }

                // Rings and cane must stay inside the polygon; 1-bit-per-cell
                // bitmap over the polygon rect instead of a hashset (~48B/cell).
                if !wetland_puddles.is_empty() {
                    let (mut min_x, mut min_z, mut max_x, mut max_z) = {
                        let &(x0, z0) = &filled_area[0];
                        (x0, z0, x0, z0)
                    };
                    for &(x, z) in filled_area.iter() {
                        min_x = min_x.min(x);
                        max_x = max_x.max(x);
                        min_z = min_z.min(z);
                        max_z = max_z.max(z);
                    }
                    let mut area = crate::floodfill_cache::CoordinateBitmap::new_empty();
                    if let Ok(rect) = crate::coordinate_system::cartesian::XZBBox::rect_from_min_max(
                        min_x, min_z, max_x, max_z,
                    ) {
                        area = crate::floodfill_cache::CoordinateBitmap::new(&rect);
                        for &(x, z) in filled_area.iter() {
                            if !in_hole(holes, x, z) {
                                area.set(x, z);
                            }
                        }
                    }
                    // Puddle rings, order-independent: Chebyshev 1 = moss, 2 = coarse dirt
                    for &(px, pz) in &wetland_puddles {
                        for dx in -2i32..=2 {
                            for dz in -2i32..=2 {
                                let d = dx.abs().max(dz.abs());
                                let (nx, nz) = (px + dx, pz + dz);
                                if d == 0 || !area.contains(nx, nz) {
                                    continue;
                                }
                                if d == 1 {
                                    editor.set_block(
                                        MOSS_BLOCK,
                                        nx,
                                        0,
                                        nz,
                                        Some(&[MUD, GRASS_BLOCK, DIRT, COARSE_DIRT]),
                                        None,
                                    );
                                } else {
                                    editor.set_block(
                                        COARSE_DIRT,
                                        nx,
                                        0,
                                        nz,
                                        Some(&[MUD, GRASS_BLOCK, DIRT]),
                                        None,
                                    );
                                }
                            }
                        }
                    }
                    // Sugar cane at puddle edges, positional so it is seam-safe and idempotent
                    for &(px, pz) in &wetland_puddles {
                        for &(dx, dz) in &[(-1i32, 0i32), (1, 0), (0, -1), (0, 1)] {
                            let (nx, nz) = (px + dx, pz + dz);
                            if !area.contains(nx, nz) || !editor.owns(nx, nz) {
                                continue;
                            }
                            if crate::land_cover::coord_hash(
                                nx.wrapping_add(89),
                                nz.wrapping_add(97),
                            ) % 100
                                >= 20
                            {
                                continue;
                            }
                            if !editor.check_for_block(
                                nx,
                                0,
                                nz,
                                Some(&[GRASS_BLOCK, MUD, DIRT, COARSE_DIRT, MOSS_BLOCK]),
                            ) {
                                continue;
                            }
                            let h = 1
                                + (crate::land_cover::coord_hash(
                                    nx.wrapping_add(131),
                                    nz.wrapping_add(137),
                                ) % 3) as i32;
                            // Stop at the first occupied level so cane never floats
                            for y in 1..=h {
                                if editor.block_at(nx, y, nz) {
                                    break;
                                }
                                editor.set_block(SUGAR_CANE, nx, y, nz, None, None);
                            }
                        }
                    }
                }
            }
        }
    }
}

pub fn generate_natural_from_relation(
    editor: &mut WorldEditor,
    rel: &ProcessedRelation,
    args: &Args,
    flood_fill_cache: &FloodFillCache,
    building_footprints: &BuildingFootprintBitmap,
    bridge_surface: &BridgeSurfaceMap,
) {
    if rel.tags.contains_key("natural") {
        // Process each outer member way individually using cached flood fill.
        // We intentionally do not combine all outer nodes into one mega-way,
        // because that creates a nonsensical polygon spanning the whole relation
        // extent, misses the flood fill cache, and can cause multi-GB allocations.
        let inners = InnerRings::of(rel);
        for member in &rel.members {
            if member.role == ProcessedMemberRole::Outer {
                let holes = flood_fill_cache.holes_in(&member.way, &inners, args.timeout.as_ref());
                // Use relation tags so the member inherits the relation's natural=* type
                let way_with_rel_tags = ProcessedWay {
                    id: member.way.id,
                    nodes: member.way.nodes.clone(),
                    tags: rel.tags.clone(),
                };
                natural_area(
                    editor,
                    &ProcessedElement::Way(way_with_rel_tags),
                    args,
                    flood_fill_cache,
                    building_footprints,
                    bridge_surface,
                    holes.as_ref(),
                );
            }
        }
    }
}

/// Whether a tree or bush drawn from an area's running random sequence may root at a cell. In a
/// piece of a job a halo cell still takes its draws but plants none: the neighbour that owns
/// it draws its sequence in another order, so the two would not plant the same tree.
pub(crate) fn piece_plants_at(args: &Args) -> impl Fn(i32, i32) -> bool {
    let own = args
        .one_world_run
        .as_ref()
        .and_then(|run| run.unit.as_ref())
        .map(|unit| unit.rect);
    move |x, z| own.is_none_or(|[x0, z0, x1, z1]| (x0..=x1).contains(&x) && (z0..=z1).contains(&z))
}

/// In a piece of a job, the trees of woods and forests are drawn per cell, so the pieces on
/// both sides of a seam plant the same ones, and its halo roots them too: their crowns reach
/// the piece's own chunks.
pub(crate) fn woods_by_cell(args: &Args) -> bool {
    args.one_world_run
        .as_ref()
        .is_some_and(|run| run.unit.is_some())
}

/// A manicured bed keeps one species and one pruning height throughout.
struct Shrubbery {
    species: Block,
    height: i32,
    cover: Option<f64>,
    first: (i32, i32),
}

impl Shrubbery {
    fn new(editor: &WorldEditor, way: &ProcessedWay, area: usize, first: (i32, i32)) -> Self {
        let (x, z) = way.nodes.first().map_or(first, |n| (n.x, n.z));
        let species = bush::shrubbery_species(editor, x, z);
        // Mapped heights scale like a tree's, within the range of surveyed bushes.
        let height = way
            .tags
            .get("height")
            .and_then(|s| crate::mapillary::geometry::parse_length_m(s))
            .filter(|&m| m > 0.0 && m <= 10.0)
            .map_or(2, |m| ((m * editor.scale()).round() as i32).clamp(1, 3));
        // Only break up beds explicitly mapped with gaps, and only where several clumps fit.
        let cover = match way.tags.get("shrubbery:density").map(String::as_str) {
            Some("sparse") if area >= 12 => Some(0.4),
            Some("medium") if area >= 12 => Some(0.75),
            _ => None,
        };
        Self {
            species,
            height,
            cover,
            first,
        }
    }

    fn plant(&self, editor: &mut WorldEditor, x: i32, z: i32) {
        const SALT_SHRUBS: u32 = 0x54B3_21C9;
        // Keep the first fill cell if it is free. Noise alone can miss a small bed.
        if (x, z) != self.first
            && self
                .cover
                .is_some_and(|c| crate::ground_generation::patch_noise(x, z, 2, SALT_SHRUBS) >= c)
        {
            return;
        }
        let base = editor.get_absolute_y(x, 0, z);
        for y in 1..=self.height {
            let leaf = BlockWithProperties::simple(bush::shrubbery_leaf(self.species, x, y, z));
            // Stop at furniture or a trunk. Leaves above it would hang in the air.
            if editor.cell_has_frame(x, base + y, z)
                || super::doors::obstructs_door(editor, x, base + y, z)
                || !editor.try_set_block_with_properties_absolute(leaf, x, base + y, z, None, None)
            {
                break;
            }
        }
    }
}

/// Ground of a `natural=beach` or `shoal`, from its `surface=*`: sand unless mapped otherwise.
fn beach_block(surface: Option<&String>) -> Block {
    match surface.map(String::as_str) {
        Some("gravel" | "fine_gravel" | "pebblestone" | "pebbles" | "shingle" | "stones") => GRAVEL,
        Some("rock" | "stone" | "bare_rock") => STONE,
        Some("mud") => MUD,
        _ => SAND,
    }
}

/// Ground of an arid region under its scrub or grassland, from the land cover there.
fn dry_ground_block(
    editor: &WorldEditor,
    climate: Climate,
    x: i32,
    z: i32,
    rock: Rock,
) -> Option<Block> {
    let red = rock == Rock::Red;
    climate
        .surface_palette(editor.cover_class(x, z), x, z, red)
        .or_else(|| climate.surface_palette(crate::land_cover::LC_SHRUBLAND, x, z, red))
        .map(|(surface, _)| surface)
}

/// Vary a rock block type per-coordinate for natural rock areas.
/// Uses coord_hash for deterministic, spatially-coherent variation.
fn vary_rock_block(base: Block, x: i32, z: i32) -> Block {
    let h = crate::land_cover::coord_hash(x, z) % 10;
    match base {
        STONE => match h {
            0..=4 => STONE,
            5..=6 => ANDESITE,
            7 => COBBLESTONE,
            _ => GRAVEL,
        },
        COBBLESTONE => match h {
            0..=4 => COBBLESTONE,
            5..=6 => ANDESITE,
            7 => STONE,
            _ => GRAVEL,
        },
        _ => base,
    }
}

/// What `natural=scree` is laid in, grey or on red earth.
pub(crate) const SCREE: &[Block] = &[GRAVEL, TUFF, RED_SAND, RED_SANDSTONE];

/// Averaged noise over this is a streak: about a quarter of the ground.
const SCREE_STREAK: f64 = 0.542;

/// Loose rock debris: gravel with streaks of darker stone running down the slope, reddish on
/// red earth. Noise averaged along the fall line comes out drawn out along it.
fn scree_block(rock: Rock, x: i32, z: i32, (gx, gz): (f64, f64)) -> Block {
    let len = gx.hypot(gz);
    let (dx, dz) = if len > 0.05 {
        (gx / len, gz / len)
    } else {
        (0.0, 0.0)
    };
    const HALF: i32 = 6;
    const STEP: f64 = 1.5;
    let sum: f64 = (-HALF..=HALF)
        .map(|k| {
            let s = f64::from(k) * STEP;
            let (sx, sz) = ((dx * s).round() as i32, (dz * s).round() as i32);
            crate::ground_generation::value_noise_salted(x + sx, z + sz, 2, 0x5C4E_E001)
        })
        .sum();
    let streak = sum / f64::from(2 * HALF + 1) > SCREE_STREAK;
    match (rock == Rock::Red, streak) {
        (true, false) => RED_SAND,
        (true, true) => RED_SANDSTONE,
        (false, false) => GRAVEL,
        (false, true) => TUFF,
    }
}

/// A mapped glacier's ice at (x, z), blue where the terrain makes it so.
fn glacier_block(editor: &WorldEditor, x: i32, z: i32) -> Block {
    let slope = editor.terrain_slope(x, z).unwrap_or(0);
    crate::terrain_surface::glacier_ice(x, z, slope, || {
        editor.terrain_convexity(x, z).unwrap_or(0.0)
    })
    .0
}

/// Ground a heath's plants grow on.
const HEATH_GROUND: &[Block] = &[GRASS_BLOCK, PODZOL, COARSE_DIRT];
/// Share of a heath under heather clumps.
const HEATHER_SHARE: f64 = 0.15;
const SALT_HEATHER: u32 = 0x4EA7_4E12;
const SALT_HEATH_GROUND: u32 = 0x4EA7_6D01;

/// Heath ground: grass broken by brown patches of heather litter and bare peat.
fn heath_ground(x: i32, z: i32) -> Block {
    let n = crate::ground_generation::patch_noise(x, z, 6, SALT_HEATH_GROUND);
    if n < 0.3 {
        PODZOL
    } else if n < 0.37 {
        COARSE_DIRT
    } else {
        GRASS_BLOCK
    }
}

// Wet/dry mosaic gate for wetland cells, positional so it is seam-safe
/// A cell of a water-bearing wetland that holds a puddle; positional, so every
/// tile reaching the cell agrees.
fn wetland_puddle_cell(tags: &std::collections::HashMap<String, String>, x: i32, z: i32) -> bool {
    let wetland_type = tags.get("wetland").map(String::as_str).unwrap_or("");
    !matches!(wetland_type, "wet_meadow" | "fen" | "tidalflat")
        && wetland_wet_zone(x, z)
        && wetland_puddle_noise(x, z)
}

fn wetland_wet_zone(x: i32, z: i32) -> bool {
    crate::ground_generation::value_noise_01(x + 11, z + 7, 28) > 0.55
}

fn wetland_puddle_noise(x: i32, z: i32) -> bool {
    crate::ground_generation::value_noise_01(x + 31, z + 17, 6) > 0.78
}

#[cfg(test)]
fn wetland_puddle_at(x: i32, z: i32) -> bool {
    wetland_wet_zone(x, z) && wetland_puddle_noise(x, z)
}

// Water only over wetland ground; roads, buildings and existing water stay
fn try_place_wetland_puddle(editor: &mut WorldEditor, x: i32, z: i32) -> bool {
    if editor.check_for_block(x, 0, z, Some(&[MUD, GRASS_BLOCK])) {
        editor.set_block(WATER, x, 0, z, Some(&[MUD, GRASS_BLOCK]), None);
        true
    } else {
        false
    }
}

fn place_tall_grass(editor: &mut WorldEditor, x: i32, z: i32) {
    place_double_plant(editor, x, z, TALL_GRASS_BOTTOM, TALL_GRASS_TOP);
}

/// A two-block plant on the ground, whole or not at all.
pub(crate) fn place_double_plant(
    editor: &mut WorldEditor,
    x: i32,
    z: i32,
    lower: Block,
    upper: Block,
) {
    let y = editor.get_absolute_y(x, 1, z);
    if !editor.block_exists_absolute(x, y, z) && !editor.block_exists_absolute(x, y + 1, z) {
        editor.set_block_absolute(lower, x, y, z, None, None);
        editor.set_block_absolute(upper, x, y + 1, z, None, None);
    }
}

fn place_grass_or_tall(editor: &mut WorldEditor, rng: &mut impl RngExt, x: i32, z: i32) {
    let r = rng.random_range(0..100);
    if r < 10 {
        place_tall_grass(editor, x, z);
    } else if r < 25 {
        editor.set_block(GRASS, x, 1, z, None, None);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::coordinate_system::cartesian::XZBBox;
    use crate::coordinate_system::geographic::LLBBox;
    use crate::element_processing::highways::HighwayConnectivityMap;

    #[test]
    fn wetland_mosaic_deterministic_and_nondegenerate() {
        let (mut wet, mut dry) = (0u32, 0u32);
        for x in -100..100 {
            for z in -100..100 {
                let p = wetland_puddle_at(x, z);
                assert_eq!(p, wetland_puddle_at(x, z));
                if p {
                    assert!(wetland_wet_zone(x, z));
                    wet += 1;
                } else {
                    dry += 1;
                }
            }
        }
        assert!(wet > 0 && dry > 0);
    }

    #[test]
    fn the_outline_of_scree_is_laid_and_marked_like_the_rest() {
        use crate::element_processing::building_test_support::{rect_way, test_editor};
        use clap::Parser;
        let bbox = XZBBox::rect_from_min_max(0, 0, 63, 63).unwrap();
        let args = Args::parse_from(["arnis", "--bbox", "1,2,3,4"].iter());
        let scree = rect_way(1, 5, 5, 58, 58, &[("natural", "scree")]);
        let element = ProcessedElement::Way(scree);
        let fills = FloodFillCache::precompute(std::slice::from_ref(&element), None);
        let none = BuildingFootprintBitmap::new(&bbox);
        let mut editor = test_editor(&bbox);
        let bridges = BridgeSurfaceMap::empty();
        natural_area(&mut editor, &element, &args, &fills, &none, &bridges, None);
        let marks = editor
            .ground_marks(crate::world_editor::GroundMark::Scree)
            .expect("scree is marked");
        let mut streaks = 0;
        for a in 5..=58 {
            for (x, z) in [(a, 5), (a, 58), (5, a), (58, a)] {
                let laid = scree_block(Rock::Grey, x, z, (0.0, 0.0));
                assert!(editor.check_for_block(x, 0, z, Some(&[laid])), "{x} {z}");
                assert!(marks.contains(x, z), "{x} {z}");
                streaks += i32::from(laid == TUFF);
            }
        }
        assert!(streaks > 0);
    }

    #[test]
    fn tall_grass_takes_both_cells_or_none() {
        let xzbbox = XZBBox::rect_from_min_max(0, 0, 15, 15).unwrap();
        let llbbox = LLBBox::new(54.6, 9.9, 54.61, 9.91).unwrap();
        let mut editor = WorldEditor::new(std::env::temp_dir(), &xzbbox, llbbox);
        editor.set_block(OAK_LEAVES, 3, 1, 3, None, None);
        place_tall_grass(&mut editor, 3, 3);
        place_tall_grass(&mut editor, 5, 5);
        assert_eq!(editor.get_block_absolute(3, 1, 3), Some(OAK_LEAVES));
        assert_eq!(editor.get_block_absolute(3, 2, 3), None, "top over a bush");
        assert_eq!(editor.get_block_absolute(5, 1, 5), Some(TALL_GRASS_BOTTOM));
        assert_eq!(editor.get_block_absolute(5, 2, 5), Some(TALL_GRASS_TOP));
    }

    #[test]
    fn puddle_respects_protected_ground() {
        let xzbbox = XZBBox::rect_from_min_max(0, 0, 15, 15).unwrap();
        let llbbox = LLBBox::new(54.6, 9.9, 54.61, 9.91).unwrap();
        let mut editor = WorldEditor::new(std::env::temp_dir(), &xzbbox, llbbox);
        editor.set_block(BLACK_CONCRETE, 3, 0, 3, None, None);
        editor.set_block(WATER, 4, 0, 4, None, None);
        editor.set_block(MUD, 5, 0, 5, None, None);
        assert!(!try_place_wetland_puddle(&mut editor, 3, 3));
        assert!(editor.check_for_block(3, 0, 3, Some(&[BLACK_CONCRETE])));
        assert!(!try_place_wetland_puddle(&mut editor, 4, 4));
        assert!(try_place_wetland_puddle(&mut editor, 5, 5));
        assert!(editor.check_for_block(5, 0, 5, Some(&[WATER])));
    }

    #[test]
    fn a_beach_takes_its_ground_from_the_surface_tag() {
        let surface = |s: &str| Some(s.to_string());
        assert_eq!(beach_block(None), SAND);
        assert_eq!(beach_block(surface("sand").as_ref()), SAND);
        for pebbles in ["gravel", "pebblestone", "shingle", "fine_gravel"] {
            assert_eq!(beach_block(surface(pebbles).as_ref()), GRAVEL, "{pebbles}");
        }
        assert_eq!(beach_block(surface("rock").as_ref()), STONE);
    }

    /// Renders one natural area over x/z 5..=54 at the given place and returns the editor.
    fn render_natural(llbbox: LLBBox, tags: &[(&str, &str)]) -> WorldEditor<'static> {
        render_natural_on(llbbox, None, None, tags)
    }

    /// `render_natural` on `ground`, as the piece of a job whose own rect is `piece`.
    fn render_natural_on(
        llbbox: LLBBox,
        ground: Option<crate::ground::Ground>,
        piece: Option<[i32; 4]>,
        tags: &[(&str, &str)],
    ) -> WorldEditor<'static> {
        use crate::element_processing::bridge_styles::BridgeOutlineIndex;
        use crate::element_processing::bridges::BridgeStructureMap;
        use crate::element_processing::building_test_support::rect_way;
        use clap::Parser as _;

        let xzbbox = Box::leak(Box::new(XZBBox::rect_from_xz_lengths(60.0, 60.0).unwrap()));
        let mut editor = WorldEditor::new(std::env::temp_dir(), xzbbox, llbbox);
        if let Some(ground) = ground {
            editor.set_ground(std::sync::Arc::new(ground));
        }
        let outlines = BridgeOutlineIndex::build(&[]);
        let structures =
            BridgeStructureMap::build(&[], &editor, &HighwayConnectivityMap::new(), &outlines, 1.0);
        let surface = BridgeSurfaceMap::build(&[], &structures, 1.0);
        let mut args = Args::parse_from([
            "arnis",
            "--bbox",
            "1,2,3,4",
            "--mode",
            "geo-only",
            "--ground-level",
            "0",
        ]);
        args.one_world_run = piece.map(|rect| crate::one_world::RunContext {
            world_dir: std::path::PathBuf::new(),
            origin_lat: 54.6,
            origin_lon: 9.9,
            extending: true,
            elevation: None,
            replaced_chunks: 0,
            area_id: 2,
            piece: None,
            unit: Some(crate::one_world::UnitLease {
                piece: 1,
                area_id: 2,
                extending: true,
                first_map_id: 0,
                rect,
                job: [0, 0, 59, 59],
                tiled: false,
            }),
        });
        let way = rect_way(9, 5, 5, 54, 54, tags);
        generate_natural(
            &mut editor,
            &ProcessedElement::Way(way),
            &args,
            &FloodFillCache::new(),
            &BuildingFootprintBitmap::new_empty(),
            &surface,
        );
        editor
    }

    #[test]
    fn a_natural_relation_leaves_its_hole_alone() {
        use crate::element_processing::bridge_styles::BridgeOutlineIndex;
        use crate::element_processing::bridges::BridgeStructureMap;
        use crate::element_processing::building_test_support::rect_way;
        use crate::osm_parser::ProcessedMember;
        use clap::Parser as _;

        let xzbbox = Box::leak(Box::new(XZBBox::rect_from_xz_lengths(60.0, 60.0).unwrap()));
        let place = LLBBox::new(54.6, 9.9, 54.61, 9.91).unwrap();
        let mut editor = WorldEditor::new(std::env::temp_dir(), xzbbox, place);
        let outlines = BridgeOutlineIndex::build(&[]);
        let structures =
            BridgeStructureMap::build(&[], &editor, &HighwayConnectivityMap::new(), &outlines, 1.0);
        let surface = BridgeSurfaceMap::build(&[], &structures, 1.0);
        let args = Args::parse_from([
            "arnis",
            "--bbox",
            "1,2,3,4",
            "--mode",
            "geo-only",
            "--ground-level",
            "0",
        ]);
        let member = |role, way| ProcessedMember {
            role,
            way: std::sync::Arc::new(way),
        };
        let rel = ProcessedRelation {
            id: 8,
            tags: [("natural".to_string(), "beach".to_string())].into(),
            members: vec![
                member(ProcessedMemberRole::Outer, rect_way(1, 5, 5, 54, 54, &[])),
                member(ProcessedMemberRole::Inner, rect_way(2, 20, 20, 40, 40, &[])),
            ],
        };
        let cache = FloodFillCache::precompute(&[ProcessedElement::Relation(rel.clone())], None);
        generate_natural_from_relation(
            &mut editor,
            &rel,
            &args,
            &cache,
            &BuildingFootprintBitmap::new_empty(),
            &surface,
        );
        assert!(editor.check_for_block(10, 0, 10, Some(&[SAND])));
        let in_hole = (22..39)
            .flat_map(|x| (22..39).map(move |z| (x, z)))
            .filter(|&(x, z)| editor.check_for_block(x, 0, z, Some(&[SAND])))
            .count();
        assert_eq!(in_hole, 0, "sand in the hole");
        // The outer ring's edge along the world border does not run across the hole there.
        let rel = ProcessedRelation {
            id: 8,
            tags: [("natural".to_string(), "beach".to_string())].into(),
            members: vec![
                member(ProcessedMemberRole::Outer, rect_way(3, 5, 5, 59, 54, &[])),
                member(ProcessedMemberRole::Inner, rect_way(4, 30, 20, 59, 40, &[])),
            ],
        };
        let cache = FloodFillCache::precompute(&[ProcessedElement::Relation(rel.clone())], None);
        generate_natural_from_relation(
            &mut editor,
            &rel,
            &args,
            &cache,
            &BuildingFootprintBitmap::new_empty(),
            &surface,
        );
        assert!(editor.check_for_block(59, 0, 10, Some(&[SAND])));
        assert!(
            !editor.check_for_block(59, 0, 30, Some(&[SAND])),
            "edge through the hole"
        );
    }

    fn count(editor: &WorldEditor, y: i32, blocks: &[Block]) -> usize {
        (10..50)
            .flat_map(|x| (10..50).map(move |z| (x, z)))
            .filter(|&(x, z)| editor.check_for_block(x, y, z, Some(blocks)))
            .count()
    }

    #[test]
    fn mapped_beds_keep_low_sightlines_and_their_shrub_height() {
        let place = LLBBox::new(54.6, 9.9, 54.61, 9.91).unwrap();
        for (height, expected) in [
            ("0.8", 1),
            ("4 ft", 1),
            ("1.6 m", 2),
            ("3", 3),
            ("5", 3),
            ("", 2),
            ("0", 2),
            ("-1", 2),
            ("1000", 2),
            ("NaN", 2),
        ] {
            let editor = render_natural(place, &[("natural", "shrubbery"), ("height", height)]);
            assert!(
                editor.check_for_block(20, expected, 20, Some(bush::BUSH_LEAVES)),
                "{height}"
            );
            assert!(!editor.block_at(20, expected + 1, 20), "{height}");
        }
    }

    #[test]
    fn mapped_beds_scale_with_their_surroundings() {
        use crate::element_processing::building_test_support::{rect_way, test_editor};
        let bounds = XZBBox::rect_from_min_max(0, 0, 15, 15).unwrap();
        let mut editor = test_editor(&bounds);
        let way = rect_way(
            1,
            1,
            1,
            12,
            12,
            &[("natural", "shrubbery"), ("height", "2")],
        );
        for (scale, height) in [(0.25, 1), (1.0, 2), (1.5, 3), (4.0, 3)] {
            editor.set_projection_info("local", scale);
            assert_eq!(Shrubbery::new(&editor, &way, 100, (2, 2)).height, height);
        }
    }

    #[test]
    fn gaps_in_shrubbery_follow_the_mapped_density() {
        let place = LLBBox::new(54.6, 9.9, 54.61, 9.91).unwrap();
        let bed = |density: &str| {
            render_natural(
                place,
                &[("natural", "shrubbery"), ("shrubbery:density", density)],
            )
        };
        let dense = bed("dense");
        let medium = bed("medium");
        let sparse = bed("sparse");
        let untagged = render_natural(place, &[("natural", "shrubbery")]);
        assert_eq!(count(&untagged, 2, bush::BUSH_LEAVES), 1600);
        assert_eq!(count(&dense, 2, bush::BUSH_LEAVES), 1600);
        assert!((950..1450).contains(&count(&medium, 1, bush::BUSH_LEAVES)));
        assert!((400..900).contains(&count(&sparse, 1, bush::BUSH_LEAVES)));
        for x in 10..50 {
            for z in 10..50 {
                if sparse.block_at(x, 1, z) {
                    assert!(medium.block_at(x, 1, z));
                }
                assert_eq!(sparse.block_at(x, 1, z), sparse.block_at(x, 2, z));
            }
        }
    }

    #[test]
    fn a_shrub_does_not_grow_through_a_bench() {
        let bounds = XZBBox::rect_from_min_max(0, 0, 15, 15).unwrap();
        let mut editor = crate::element_processing::building_test_support::test_editor(&bounds);
        let bed = Shrubbery {
            species: OAK_LEAVES,
            height: 3,
            cover: None,
            first: (3, 3),
        };
        editor.set_block(OAK_SLAB, 3, 1, 3, None, None);
        bed.plant(&mut editor, 3, 3);
        assert!(editor.check_for_block(3, 1, 3, Some(&[OAK_SLAB])));
        assert!(!editor.block_at(3, 2, 3) && !editor.block_at(3, 3, 3));
    }

    #[test]
    fn a_gravel_beach_is_gravel_and_a_plain_beach_is_sand() {
        let place = LLBBox::new(54.6, 9.9, 54.61, 9.91).unwrap();
        let gravel = render_natural(place, &[("natural", "beach"), ("surface", "gravel")]);
        assert_eq!(count(&gravel, 0, &[GRAVEL]), 1600);
        let sand = render_natural(place, &[("natural", "beach")]);
        assert_eq!(count(&sand, 0, &[SAND]), 1600);
    }

    #[test]
    fn a_rock_is_rock_not_grass() {
        let place = LLBBox::new(54.6, 9.9, 54.61, 9.91).unwrap();
        let editor = render_natural(place, &[("natural", "rock")]);
        assert_eq!(count(&editor, 0, &[GRASS_BLOCK]), 0);
        assert!(count(&editor, 0, &[STONE, ANDESITE, COBBLESTONE]) > 1000);
    }

    #[test]
    fn shingle_is_gravel_not_grass() {
        let place = LLBBox::new(50.43, 5.96, 50.44, 5.97).unwrap();
        let editor = render_natural(place, &[("natural", "shingle")]);
        assert_eq!(count(&editor, 0, &[GRASS_BLOCK]), 0);
        assert_eq!(count(&editor, 0, &[GRAVEL]), 1600);
    }

    #[test]
    fn neighbouring_pieces_plant_the_same_wood_trees() {
        let place = LLBBox::new(54.6, 9.9, 54.61, 9.91).unwrap();
        let wood = [("natural", "wood")];
        let trunks = |e: &WorldEditor| -> Vec<(i32, i32)> {
            let logs = [OAK_LOG, SPRUCE_LOG, BIRCH_LOG, DARK_OAK_LOG];
            (0..60)
                .flat_map(|x| (5..55).map(move |z| (x, z)))
                .filter(|&(x, z)| e.check_for_block(x, 1, z, Some(&logs)))
                .collect()
        };
        // Each piece owns one half and also roots the trees of the other, which is its halo.
        let west = trunks(&render_natural_on(place, None, Some([0, 0, 29, 59]), &wood));
        let east = trunks(&render_natural_on(
            place,
            None,
            Some([30, 0, 59, 59]),
            &wood,
        ));
        assert!(west.iter().any(|&(x, _)| x >= 30) && west.iter().any(|&(x, _)| x < 30));
        assert_eq!(west, east);
    }

    #[test]
    fn dead_bushes_grow_on_desert_sand_but_not_on_coastal_sand() {
        let baltic = LLBBox::new(54.6, 9.9, 54.61, 9.91).unwrap();
        let coast = render_natural(baltic, &[("natural", "sand")]);
        assert_eq!(count(&coast, 1, &[DEAD_BUSH]), 0);

        let sahara = LLBBox::new(25.0, 25.0, 25.01, 25.01).unwrap();
        let desert = render_natural(sahara, &[("natural", "sand")]);
        assert!(count(&desert, 1, &[DEAD_BUSH]) > 0);

        // Per position, a Baltic area whose ground reads the Sahara grows them too.
        let mut ground = crate::ground::Ground::new_flat(0);
        let mut frame = crate::ground::GroundFrame::local();
        frame.mercator = Some(crate::projection::WebMercatorProjection::new(
            25.0, 25.0, 1.0,
        ));
        let per_position = crate::climate_field::ClimateMode::PerPosition;
        ground.apply_climate_mode(per_position, &frame, &sahara);
        let local = render_natural_on(baltic, Some(ground), None, &[("natural", "sand")]);
        assert!(count(&local, 1, &[DEAD_BUSH]) > 0);
    }
}
