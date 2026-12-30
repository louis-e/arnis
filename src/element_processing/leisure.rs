use crate::args::Args;
use crate::block_definitions::*;
use crate::bresenham::bresenham_line;
use crate::deterministic_rng::element_rng;
use crate::element_processing::bridges::BridgeSurfaceMap;
use crate::element_processing::raceways;
use crate::element_processing::surfaces::get_blocks_for_surface;
use crate::element_processing::tree::Tree;
use crate::floodfill_cache::{
    edge_in_hole, in_hole, is_oversized_ring, without_holes, BuildingFootprintBitmap,
    CoordinateBitmap, FloodFillCache, Holes, InnerRings,
};
use crate::osm_parser::{ProcessedMemberRole, ProcessedRelation, ProcessedWay};
use crate::world_editor::WorldEditor;
use rand::RngExt;
use std::collections::HashMap;

/// A surface park can have a positive layer over e.g. a car park. Only
/// explicit floors and structures give a reason to lift it off the ground.
pub(crate) fn ground_playground(tags: &HashMap<String, String>) -> bool {
    let get = |key: &str| tags.get(key).map(String::as_str);
    get("indoor") != Some("yes")
        && !matches!(get("location"), Some("underground" | "roof" | "rooftop"))
        && matches!(get("bridge"), None | Some("no"))
        && matches!(get("level"), None | Some("0"))
        && !get("layer").is_some_and(|s| s.starts_with('-'))
}

pub fn generate_leisure(
    editor: &mut WorldEditor,
    element: &ProcessedWay,
    args: &Args,
    flood_fill_cache: &FloodFillCache,
    building_footprints: &BuildingFootprintBitmap,
    bridge_surface: &BridgeSurfaceMap,
    road_mask: &CoordinateBitmap,
) {
    leisure_area(
        editor,
        element,
        args,
        flood_fill_cache,
        building_footprints,
        bridge_surface,
        road_mask,
        None,
    );
}

/// A leisure area less the cells of `holes`.
#[allow(clippy::too_many_arguments)]
fn leisure_area(
    editor: &mut WorldEditor,
    element: &ProcessedWay,
    args: &Args,
    flood_fill_cache: &FloodFillCache,
    building_footprints: &BuildingFootprintBitmap,
    bridge_surface: &BridgeSurfaceMap,
    road_mask: &CoordinateBitmap,
    holes: Option<&Holes>,
) {
    if let Some(leisure_type) = element.tags.get("leisure") {
        // A reserve is a boundary around whatever grows there, which the land cover draws.
        if leisure_type == "nature_reserve"
            || (leisure_type == "playground" && !ground_playground(&element.tags))
        {
            return;
        }
        let mut previous_node: Option<(i32, i32)> = None;
        let mut corner_count: i32 = 0;
        let mut current_leisure: Vec<(i32, i32)> = vec![];

        // Determine block type based on leisure type
        let mut block_type: Block = match leisure_type.as_str() {
            "park" | "garden" | "disc_golf_course" | "golf_course" => GRASS_BLOCK,
            "schoolyard" => BLACK_CONCRETE,
            "playground" | "dog_park" => {
                let dry = element.nodes.first().is_some_and(|n| {
                    let here = editor.local_climate(n.x, n.z);
                    here.unwrap_or_else(|| editor.climate()).is_dry()
                });
                if dry {
                    SAND
                } else {
                    GRASS_BLOCK
                }
            }
            // Watered even in dry country.
            "recreation_ground" => GRASS_BLOCK,
            "pitch" => GREEN_STAINED_HARDENED_CLAY,
            "beach_resort" => SAND,
            // Area in a larger body of water. Pools have their own basin in swimming_pools.rs.
            "swimming_area" => WATER,
            "marina" => WATER, // A sort of parking lot for small watercraft
            "bathing_place" => SMOOTH_SANDSTONE, // Could be sand or concrete
            "outdoor_seating" => SMOOTH_STONE, //Usually stone or stone bricks
            "water_park" | "slipway" => LIGHT_GRAY_CONCRETE, // Water park area, not the pool. Usually is concrete
            "track" => raceways::track_area_block(&element.tags).unwrap_or(GRASS_BLOCK),
            _ => GRASS_BLOCK,
        };
        if matches!(leisure_type.as_str(), "pitch" | "track") {
            if let Some(block) =
                crate::element_processing::sport_pitches::default_surface(&element.tags)
            {
                block_type = block;
            }
        }
        // Explicit surface=* overrides the category default. Leave
        // `block_type` untouched for unknown surface values so existing
        // behaviour is preserved.
        let mapped_surface = element.tags.get("surface").and_then(|surface| {
            if leisure_type == "playground" && surface == "rubber" {
                Some(RED_TERRACOTTA)
            } else {
                get_blocks_for_surface(surface).map(|blocks| blocks[0])
            }
        });
        if let Some(surface) = mapped_surface {
            block_type = surface;
        }

        // Resolve the fill before painting the edge, for the same reason as in natural.rs:
        // a closed ring the fill refused must not leave a border around unfilled ground.
        // Hole cells are skipped where read, so the shared fill is not copied.
        let filled_area = flood_fill_cache.get_or_compute(element, args.timeout.as_ref());
        if filled_area.is_empty() && is_oversized_ring(element) {
            return;
        }
        if leisure_type == "ice_rink" {
            super::ice_rinks::generate_ice_rink(editor, element, &filled_area, holes);
            return;
        }

        // Smaller areas come first, so a pitch's grass is down before the ground round it.
        let turf = leisure_type == "pitch" && block_type == GRASS_BLOCK;
        let repaves = block_type != GRASS_BLOCK;
        // A sports centre can outline a whole circuit. Its default lawn
        // should yield to the strip between a pit lane and its garage.
        let spare_apron = leisure_type == "sports_centre"
            && !element.tags.contains_key("surface")
            && !editor.pit_apron.is_empty();

        // A playground or schoolyard paved right through a group of
        // mapped trees keeps their planting beds. Leave rubber and sand
        // play surfaces, splash pads, courts and running tracks intact.
        let beds = matches!(leisure_type.as_str(), "schoolyard" | "playground")
            && matches!(block_type, GRAY_CONCRETE_POWDER | BLACK_CONCRETE)
            && element
                .tags
                .get("playground")
                .is_none_or(|s| s != "splash_pad");
        let paving = |e: &WorldEditor, x, z| {
            if beds && !road_mask.contains(x, z) {
                e.mapped_tree_bed(x, z).unwrap_or(block_type)
            } else {
                block_type
            }
        };

        // Process leisure area nodes
        for node in &element.nodes {
            if let Some(prev) = previous_node {
                // Draw a line between the current and previous node
                let bresenham_points: Vec<(i32, i32, i32)> =
                    bresenham_line(prev.0, 0, prev.1, node.x, 0, node.z);
                for (bx, _, bz) in bresenham_points {
                    if edge_in_hole(holes, bx, bz)
                        || repaves && editor.is_turf(bx, bz)
                        || spare_apron && editor.pit_apron.contains(&(bx, bz))
                    {
                        continue;
                    }
                    // On a mapped road or path the edge goes only over grass, so a path it runs
                    // along stays whole; on a plaza or schoolyard a pitch still shows.
                    let over: &[Block] = if road_mask.contains(bx, bz) {
                        &[GRASS_BLOCK]
                    } else {
                        &[
                            GRASS_BLOCK,
                            STONE_BRICKS,
                            SMOOTH_STONE,
                            LIGHT_GRAY_CONCRETE,
                            COBBLESTONE,
                            COBBLED_DEEPSLATE,
                            GRAY_CONCRETE,
                        ]
                    };
                    editor.set_block(paving(editor, bx, bz), bx, 0, bz, Some(over), None);
                }

                current_leisure.push((node.x, node.z));
                corner_count += 1;
            }
            previous_node = Some((node.x, node.z));
        }

        // A paved ground the sealing mask leaves open, such as a stadium's concourse,
        // would otherwise repave the grass of the pitches inside it.
        let spares_nested_turf = block_type != GRASS_BLOCK
            && !crate::floodfill_cache::SEALED_LEISURE.contains(&leisure_type.as_str());

        // Flood-fill the interior of the leisure area using cache
        if corner_count > 0 {
            // Use deterministic RNG seeded by element ID for consistent results across region boundaries
            let mut rng = element_rng(element.id);

            for &(x, z) in filled_area.iter() {
                if in_hole(holes, x, z) || spare_apron && editor.pit_apron.contains(&(x, z)) {
                    continue;
                }
                if leisure_type == "schoolyard" && editor.nested_area_owns(x, z) {
                    continue;
                }
                if spares_nested_turf && editor.surface_is_sealed(x, z) {
                    continue;
                }
                if repaves && editor.is_turf(x, z) {
                    continue;
                }
                if turf {
                    editor.register_turf(x, z);
                }
                editor.set_block(paving(editor, x, z), x, 0, z, Some(&[GRASS_BLOCK]), None);
                let park = matches!(leisure_type.as_str(), "park" | "garden");
                let (in_bounds, owned) =
                    (park && editor.in_bounds(x, z), park && editor.owns(x, z));
                // Grass on the column and no paving over it, read once for the lawn and
                // the plants below.
                let open_grass = (in_bounds || owned)
                    && editor.check_for_block(x, 0, z, Some(&[GRASS_BLOCK]))
                    && !editor.surface_is_sealed(x, z);
                // Only cells in this editor, halo included so the tiles agree where a
                // patch reaches across. Woods and scrub the land cover sees in a park
                // keep their floor.
                let lawn = in_bounds
                    && open_grass
                    && crate::land_cover::mown_cover(editor.land_cover_class(x, z));
                if lawn {
                    editor.mark_ground(crate::world_editor::GroundMark::Lawn, x, z);
                }

                // Land-cover water is skipped because a park often spans its
                // own lake, and the carve after this leaves plants floating. A pitch
                // or path inside the park is drawn after it, so its columns still
                // read as grass here and only the mask tells them apart. Halo cells
                // are left to the tile that owns them, whose own random sequence
                // decides what grows there.
                let plants = owned && open_grass && !editor.is_lc_water(x, z);
                if plants {
                    let random_choice: i32 = rng.random_range(0..1000);

                    // A mown lawn takes the odd flower and tuft, the park's woods and
                    // scrub their flowers, ferns and grass; bushes and trees in both.
                    match random_choice {
                        0..30 if !lawn => {
                            if random_choice < 22 {
                                crate::ground_decoration::place_scattered_flower(
                                    editor,
                                    x,
                                    z,
                                    crate::ground_decoration::FlowerSetting::Garden,
                                );
                            } else {
                                editor.set_block(FERN, x, 1, z, None, None);
                            }
                        }
                        0..15 => {
                            crate::ground_decoration::place_scattered_flower(
                                editor,
                                x,
                                z,
                                crate::ground_decoration::FlowerSetting::Garden,
                            );
                        }
                        30..90 if !lawn => {
                            editor.set_block(GRASS, x, 1, z, None, None);
                        }
                        30..45 => {
                            editor.set_block(GRASS, x, 1, z, None, None);
                        }
                        90..105 => {
                            crate::element_processing::bush::place_bush(
                                editor,
                                x,
                                z,
                                crate::element_processing::bush::BushKind::Garden,
                            );
                        }
                        105..120 => {
                            // Only where land cover says woody, else a park
                            // canopies its own meadows.
                            if editor.land_cover_backs_trees(x, z) {
                                Tree::create(
                                    editor,
                                    (x, 1, z),
                                    Some(building_footprints),
                                    Some(bridge_surface),
                                );
                            } else {
                                editor.set_block(GRASS, x, 1, z, None, None);
                            }
                        }
                        _ => {}
                    }
                }
            }

            if leisure_type == "playground"
                && !args.mode.natural_land_cover()
                && element
                    .tags
                    .get("playground")
                    .is_none_or(|v| v != "splash_pad")
            {
                let filled_area = without_holes(&filled_area, holes);
                crate::structures::playground::scatter_playgrounds(
                    editor,
                    filled_area.as_slice(),
                    road_mask,
                    building_footprints,
                    bridge_surface,
                    element.id,
                    mapped_surface.unwrap_or(SAND),
                );
            }

            if leisure_type == "pitch" {
                let filled_area = without_holes(&filled_area, holes);
                // Clear park/ground vegetation scattered onto the pitch before marking,
                // but not the hedge around it.
                for &(x, z) in filled_area.iter() {
                    if editor.is_hedge(x, z) {
                        continue;
                    }
                    editor.set_block(
                        AIR,
                        x,
                        1,
                        z,
                        Some(crate::ground_decoration::LOOSE_PLANTS),
                        None,
                    );
                }
                crate::element_processing::sport_pitches::draw_pitch_markings(
                    editor,
                    element,
                    filled_area.as_slice(),
                    block_type,
                );
            }
        }
    }
}

/// Leisure relations drawn as areas: parks, and track areas raced by motor sport.
pub fn relation_is_area(tags: &HashMap<String, String>) -> bool {
    match tags.get("leisure").map(String::as_str) {
        Some("park") => true,
        Some("track") => raceways::track_area_block(tags).is_some(),
        _ => false,
    }
}

pub fn generate_leisure_from_relation(
    editor: &mut WorldEditor,
    rel: &ProcessedRelation,
    args: &Args,
    flood_fill_cache: &FloodFillCache,
    building_footprints: &BuildingFootprintBitmap,
    bridge_surface: &BridgeSurfaceMap,
    road_mask: &CoordinateBitmap,
) {
    if relation_is_area(&rel.tags) {
        // Process each outer member way individually using cached flood fill.
        // We intentionally do not combine all outer nodes into one mega-way,
        // because that creates a nonsensical polygon spanning the whole relation
        // extent, misses the flood fill cache, and can cause multi-GB allocations.
        let inners = InnerRings::of(rel);
        for member in &rel.members {
            if member.role == ProcessedMemberRole::Outer {
                let holes = flood_fill_cache.holes_in(&member.way, &inners, args.timeout.as_ref());
                // Use relation tags so the member inherits the relation's leisure=* type
                let way_with_rel_tags = ProcessedWay {
                    id: member.way.id,
                    nodes: member.way.nodes.clone(),
                    tags: rel.tags.clone(),
                };
                leisure_area(
                    editor,
                    &way_with_rel_tags,
                    args,
                    flood_fill_cache,
                    building_footprints,
                    bridge_surface,
                    road_mask,
                    holes.as_ref(),
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::coordinate_system::cartesian::XZBBox;
    use crate::element_processing::building_test_support::{rect_way, test_editor};
    use crate::osm_parser::ProcessedElement;
    use clap::Parser;

    #[test]
    fn only_a_paved_playground_makes_room_for_tree_beds_and_spares_the_path() {
        use crate::trees::mapped::MappedTrunks;
        use std::sync::Arc;
        let bounds = XZBBox::rect_from_min_max(0, 0, 40, 40).unwrap();
        let args = Args::parse_from(["arnis", "--bbox", "1,2,3,4"]);
        let tree = ProcessedElement::Node(crate::osm_parser::ProcessedNode {
            id: 2,
            x: 15,
            z: 15,
            tags: HashMap::from([("natural".into(), "tree".into())]).into(),
        });
        let trees = Arc::new(MappedTrunks::collect(&[tree], 1.0));
        for (surface, pit, edge) in [
            ("paved", COARSE_DIRT, GRAY_CONCRETE_POWDER),
            ("sand", SAND, SAND),
            ("rubber", RED_TERRACOTTA, RED_TERRACOTTA),
        ] {
            let mut editor = test_editor(&bounds);
            editor.set_mapped_trunks(trees.clone());
            let way = rect_way(
                1,
                10,
                10,
                20,
                20,
                &[("leisure", "playground"), ("surface", surface)],
            );
            let fills = FloodFillCache::precompute(&[ProcessedElement::Way(way.clone())], None);
            let mut path = CoordinateBitmap::new(&bounds);
            path.set(16, 15);
            generate_leisure(
                &mut editor,
                &way,
                &args,
                &fills,
                &CoordinateBitmap::new_empty(),
                &BridgeSurfaceMap::empty(),
                &path,
            );
            assert!(editor.check_for_block(15, 0, 15, Some(&[pit])), "{surface}");
            assert!(
                editor.check_for_block(16, 0, 15, Some(&[edge])),
                "{surface}"
            );
        }
    }

    #[test]
    fn rubber_playgrounds_keep_their_surface_but_splash_pads_get_no_dry_playsets() {
        let bounds = XZBBox::rect_from_min_max(0, 0, 40, 40).unwrap();
        let args = Args::parse_from(["arnis", "--bbox", "1,2,3,4"]);
        for extra in [
            ("layer", "3"),
            ("indoor", "yes"),
            ("level", "1"),
            ("location", "roof"),
            ("playground", "splash_pad"),
        ] {
            let mut editor = test_editor(&bounds);
            let way = rect_way(
                1,
                10,
                10,
                20,
                20,
                &[("leisure", "playground"), ("surface", "rubber"), extra],
            );
            let fills = FloodFillCache::precompute(&[ProcessedElement::Way(way.clone())], None);
            let mask = CoordinateBitmap::new_empty();
            generate_leisure(
                &mut editor,
                &way,
                &args,
                &fills,
                &mask,
                &BridgeSurfaceMap::empty(),
                &mask,
            );
            let mut built = false;
            for x in 11..20 {
                for z in 11..20 {
                    assert_eq!(
                        editor.check_for_block(x, 0, z, Some(&[RED_TERRACOTTA])),
                        matches!(extra.0, "layer" | "playground"),
                        "{extra:?}"
                    );
                    built |= editor
                        .get_block_absolute(x, editor.get_absolute_y(x, 1, z), z)
                        .is_some();
                }
            }
            assert_eq!(built, extra.0 == "layer", "{extra:?}");
        }
    }

    #[test]
    fn a_grass_pitch_keeps_its_grass_inside_a_track_or_dry_ground() {
        let xzbbox = XZBBox::rect_from_min_max(0, 0, 100, 100).unwrap();
        let args = Args::parse_from(["arnis", "--bbox", "1,2,3,4"].iter());
        for (outer, surface) in [
            (
                &[("leisure", "track"), ("sport", "running")][..],
                RED_TERRACOTTA,
            ),
            (
                &[("leisure", "recreation_ground"), ("surface", "sand")],
                SAND,
            ),
        ] {
            for pitch in [
                &[("leisure", "pitch"), ("sport", "soccer")][..],
                &[("leisure", "pitch"), ("surface", "grass")],
            ] {
                let pitch = rect_way(1, 30, 30, 70, 60, pitch);
                let outer = rect_way(2, 10, 10, 90, 90, outer);
                let elements = [
                    ProcessedElement::Way(pitch.clone()),
                    ProcessedElement::Way(outer.clone()),
                ];
                let fills = FloodFillCache::precompute(&elements, None);
                let mut editor = test_editor(&xzbbox);
                let none = CoordinateBitmap::new(&xzbbox);
                for way in [&pitch, &outer] {
                    generate_leisure(
                        &mut editor,
                        way,
                        &args,
                        &fills,
                        &none,
                        &BridgeSurfaceMap::empty(),
                        &none,
                    );
                }
                assert!(editor.check_for_block(33, 0, 33, Some(&[GRASS_BLOCK, MOSS_BLOCK])));
                assert!(editor.check_for_block(15, 0, 15, Some(&[surface])));
            }
        }
    }
}
