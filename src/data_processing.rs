use crate::args::{Args, GenerationMode};
use crate::coordinate_system::cartesian::XZBBox;
use crate::coordinate_system::geographic::LLBBox;
use crate::element_processing::building_facade::BuildingContext;
use crate::element_processing::subprocessor::interior::InteriorUseIndex;
use crate::element_processing::*;
use crate::floodfill_cache::{CoordinateBitmap, FloodFillCache, InnerRings};
use crate::ground::Ground;
use crate::ground_generation;
use crate::map_preview;
use crate::map_renderer::PreviewAccumulator;
use crate::osm_parser::{
    OutlineSuppression, PartGroups, ProcessedElement, ProcessedMemberRole, ProcessedNode,
    ProcessedRelation, ProcessedWay, RelationPartGroups,
};
use crate::progress::{
    emit_gui_progress_update, emit_gui_progress_update_ex, emit_map_preview_ready,
    emit_show_in_folder, MESSAGE_ONLY,
};
#[cfg(feature = "gui")]
use crate::telemetry::{send_log, LogLevel};
use crate::tile;
use crate::world_editor::{FlushWorker, WorldEditor, WorldFormat, WorldStyle};
use colored::Colorize;
use fnv::FnvHashMap;
use indicatif::{ProgressBar, ProgressStyle};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};

/// Generation options that can be passed separately from CLI Args
#[derive(Clone)]
pub struct GenerationOptions {
    pub path: PathBuf,
    pub format: WorldFormat,
    pub level_name: Option<String>,
    pub spawn_point: Option<(i32, i32)>,
    pub luanti_game: Option<crate::luanti_block_map::LuantiGame>,
    pub ground_level: i32,
    /// The Mapillary facade pipeline, started by the caller as soon as it knew
    /// the bbox so that its downloads overlap the OSM, Overture and elevation
    /// fetches. Idle unless the feature is on. Joined below, before the
    /// buildings go up.
    pub facades: crate::mapillary::FacadeJob,
    /// The world's turn and its unturned area, so the map preview is laid back onto the map.
    pub preview_turn: Option<(f64, XZBBox)>,
}

/// Shoelace area of a way's projected ring, in blocks squared.
fn ring_area(nodes: &[ProcessedNode]) -> f64 {
    if nodes.len() < 3 {
        return 0.0;
    }
    let mut twice_area = 0.0f64;
    for i in 0..nodes.len() {
        let a = &nodes[i];
        // Wraps to close the ring; an already-closed way contributes a zero term here.
        let b = &nodes[(i + 1) % nodes.len()];
        twice_area += (a.x as f64) * (b.z as f64) - (b.x as f64) * (a.z as f64);
    }
    (twice_area / 2.0).abs()
}

/// Footprint of a ground-filling way, or `None` if it does not reach a ground-fill handler.
/// Mirrors the landuse/natural/leisure/place arms of `process_element`; keep both in sync.
fn way_ground_fill_area(way: &ProcessedWay) -> Option<f64> {
    let tags = &way.tags;
    if tags.contains_key("building")
        || tags.contains_key("building:part")
        || tags.contains_key("highway")
    {
        return None;
    }
    let fills_ground = if swimming_pools::is_swimming_pool(tags)
        || golf::claims(tags)
        || cemetery::claims(tags)
        || camp_sites::claims(tags)
    {
        true
    } else if tags.contains_key("landuse") {
        landuse_paints_ground(tags)
    } else if let Some(natural) = tags.get("natural") {
        // natural=* + amenity=fountain falls through to the fountain handler.
        tags.get("amenity").map(String::as_str) != Some("fountain") && natural != "tree_row"
    } else if tags.contains_key("amenity") {
        false
    } else if tags.contains_key("leisure") {
        true
    } else {
        // A square paves its footprint and must yield to lawns inside it.
        tags.get("place").map(String::as_str) == Some("square")
    };
    fills_ground.then(|| ring_area(&way.nodes))
}

/// Footprint of a ground-filling relation, or `None` if it does not reach a ground-fill handler.
/// Water relations render through water_areas, and piers are decks, not ground.
fn relation_ground_fill_area(rel: &ProcessedRelation) -> Option<f64> {
    let tags = &rel.tags;
    match RelationArea::of(tags) {
        Some(
            RelationArea::Natural
            | RelationArea::Leisure
            | RelationArea::Golf
            | RelationArea::Grounds
            | RelationArea::Pool,
        ) => {}
        Some(RelationArea::Landuse) if landuse_paints_ground(tags) => {}
        _ => return None,
    }
    // Outer members are each rendered individually, less the holes their inner rings cut.
    let sum = |role: ProcessedMemberRole| -> f64 {
        rel.members
            .iter()
            .filter(|m| m.role == role)
            .map(|m| ring_area(&m.way.nodes))
            .sum()
    };
    let outer = sum(ProcessedMemberRole::Outer);
    let net = outer - sum(ProcessedMemberRole::Inner);
    Some(if net > 0.0 { net } else { outer })
}

/// Footprint of a ground-filling element, or `None` if it is not one.
fn ground_fill_area(element: &ProcessedElement) -> Option<f64> {
    let area = match element {
        ProcessedElement::Way(way) => way_ground_fill_area(way)?,
        ProcessedElement::Relation(rel) => relation_ground_fill_area(rel)?,
        ProcessedElement::Node(_) => return None,
    };
    // Degenerate rings render nothing; dropping them keeps a zero area from sorting first and winning.
    (area > 0.0).then_some(area)
}

/// Reorders ground-filling areas so smaller ones render first and larger ones fill in around them.
///
/// Ground blocks are only written where nothing stands yet, so the first area to reach a block
/// keeps it. Sorting by ascending footprint makes the smallest (most specific) area win.
///
/// Only the slots already occupied by ground-filling areas are rewritten, so every other element
/// keeps its index. This stays correct across tiles: a tile renders a subsequence of this global
/// order, and an area is assigned to every tile it overlaps, so the smaller area still precedes the
/// larger one inside each tile.
pub(crate) fn sort_ground_fill_areas(elements: &mut [ProcessedElement]) {
    let mut slots: Vec<usize> = Vec::new();
    let mut areas: Vec<f64> = Vec::new();
    for (index, element) in elements.iter().enumerate() {
        if let Some(area) = ground_fill_area(element) {
            slots.push(index);
            areas.push(area);
        }
    }
    let count = slots.len();
    if count < 2 {
        return;
    }

    // src[k] = compact index of the area that belongs in slots[k].
    let mut src: Vec<usize> = (0..count).collect();
    src.sort_by(|&a, &b| {
        areas[a]
            .total_cmp(&areas[b])
            .then_with(|| elements[slots[a]].id().cmp(&elements[slots[b]].id()))
    });

    // Invert into "where does compact element j belong", then apply in place without cloning.
    let mut dest: Vec<usize> = vec![0; count];
    for (k, &j) in src.iter().enumerate() {
        dest[j] = k;
    }
    for k in 0..count {
        while dest[k] != k {
            let target = dest[k];
            elements.swap(slots[k], slots[target]);
            dest.swap(k, target);
        }
    }
}

/// Drops every cached flood fill whose last reader sits at `index`.
/// Group-lifetime extension can point a fill at an index belonging to a
/// different element, so eviction goes by index, not by the current element.
fn release_finished_fills(
    cache: &mut FloodFillCache,
    fills_expiring_at: &HashMap<usize, Vec<u64>>,
    index: usize,
) {
    if let Some(ids) = fills_expiring_at.get(&index) {
        for &id in ids {
            cache.remove_way(id);
        }
    }
}

/// Fill ids each tile can read, and how many tiles read each one. A tile reads the fills of
/// its ways, of its relations' members, and of their building-part siblings, which
/// `get_cached` serves with no recompute fallback, so none of them may be missed.
fn tile_fill_readers(
    tile_assignments: &[Vec<usize>],
    elements: &[ProcessedElement],
    part_groups: &PartGroups,
    group_members: &FnvHashMap<u64, Vec<u64>>,
    cached: impl Fn(u64) -> bool,
) -> (Vec<Vec<u64>>, FnvHashMap<u64, AtomicU32>) {
    let tile_fill_ids: Vec<Vec<u64>> = tile_assignments
        .iter()
        .map(|elems| {
            let mut ids: Vec<u64> = Vec::new();
            let mut add = |id: u64| {
                ids.push(id);
                for seed in [part_groups.get(&id).copied().unwrap_or(id), id] {
                    let key = crate::osm_parser::group_key(seed);
                    if let Some(members) = group_members.get(&key) {
                        ids.extend_from_slice(members);
                    }
                }
            };
            for &idx in elems {
                match &elements[idx] {
                    ProcessedElement::Way(way) => add(way.id),
                    ProcessedElement::Relation(rel) => {
                        add(rel.id);
                        for member in &rel.members {
                            add(member.way.id);
                        }
                    }
                    ProcessedElement::Node(_) => {}
                }
            }
            ids.retain(|&id| cached(id));
            ids.sort_unstable();
            ids.dedup();
            ids
        })
        .collect();
    let mut counts: FnvHashMap<u64, u32> = FnvHashMap::default();
    for &id in tile_fill_ids.iter().flatten() {
        *counts.entry(id).or_default() += 1;
    }
    let readers = counts
        .into_iter()
        .map(|(id, n)| (id, AtomicU32::new(n)))
        .collect();
    (tile_fill_ids, readers)
}

/// Drops one finished tile's hold on its fills, freeing each fill it was the last to read.
fn release_tile_fills(ids: &[u64], readers: &FnvHashMap<u64, AtomicU32>, cache: &FloodFillCache) {
    for id in ids {
        if readers[id].fetch_sub(1, Ordering::AcqRel) == 1 {
            cache.release(*id);
        }
    }
}

/// What a building is generated with, as `process_element` passes it.
#[allow(clippy::too_many_arguments)]
fn building_context<'a>(
    flood_fill_cache: &'a FloodFillCache,
    building_passages: &'a CoordinateBitmap,
    rail_passages: &'a railways::RailPassages,
    road_mask: &'a CoordinateBitmap,
    building_footprints: &'a CoordinateBitmap,
    group_members: &'a FnvHashMap<u64, Vec<u64>>,
    relation_part_groups: &'a RelationPartGroups,
    neighbours: &'a buildings::Neighbours,
    interior_uses: &'a InteriorUseIndex,
    bridge_decks: &'a bridges::BridgeSurfaceMap,
) -> BuildingContext<'a> {
    BuildingContext {
        flood_fill_cache,
        building_passages,
        rail_passages,
        road_mask,
        building_footprints,
        group_members,
        relation_part_groups,
        neighbour_heights: &neighbours.heights,
        party_tops: &neighbours.party_tops,
        inset_plan: &neighbours.steps,
        row_runs: &neighbours.row_runs,
        interior_uses,
        streets: neighbours.streets.as_ref(),
        eras: neighbours.eras.as_ref(),
        bridge_decks: Some(bridge_decks),
    }
}

/// A building a landmark replaces goes through its own generation as far as its ground marks,
/// so open ground near it reads as it would beside the building.
fn mark_replaced_building(
    editor: &mut WorldEditor<'_>,
    element: &ProcessedElement,
    args: &Args,
    ctx: &BuildingContext<'_>,
    part_groups: &PartGroups,
    xzbbox: &XZBBox,
) {
    if args.mode == GenerationMode::Blueprint {
        return;
    }
    editor.set_ground_marks_only(true);
    match element {
        // As `process_element` routes it: piers, rides, fuel canopies and station halls go elsewhere.
        ProcessedElement::Way(way)
            if (way.tags.contains_key("building") || way.tags.contains_key("building:part"))
                && way.tags.get("man_made").map(String::as_str) != Some("pier")
                && !attractions::claims(&way.tags)
                && !fuel_stations::is_station_canopy(editor, way)
                && !editor.stations().is_some_and(|s| s.draws_building(way.id)) =>
        {
            let group_seed = part_groups.get(&way.id).copied().unwrap_or(way.id);
            buildings::generate_buildings(editor, way, args, None, None, ctx, group_seed);
        }
        ProcessedElement::Relation(rel)
            if matches!(RelationArea::of(&rel.tags), Some(RelationArea::Building)) =>
        {
            buildings::generate_building_from_relation(editor, rel, args, ctx, xzbbox);
        }
        _ => {}
    }
    editor.set_ground_marks_only(false);
}

/// Process a single element by dispatching to the appropriate element processor.
///
/// Extracted from the main loop so the same dispatch runs in both the sequential
/// and the parallel tile-based processing paths. Every shared input is an
/// immutable reference (safe to share across rayon tile threads); the only
/// mutable state is the per-tile `editor` and `rail_tunnel_points`.
///
/// Element suppression (3D-model / building-outline) and flood-fill cache
/// eviction are handled by the caller; the cache is shared across tiles in the
/// parallel path and must not be mutated here.
#[allow(clippy::too_many_arguments)]
fn process_element(
    editor: &mut WorldEditor<'_>,
    element: &ProcessedElement,
    args: &Args,
    highway_connectivity: &highways::HighwayConnectivityMap,
    road_markings: &road_markings::RoadMarkingIndex,
    flood_fill_cache: &FloodFillCache,
    building_footprints: &CoordinateBitmap,
    building_passages: &CoordinateBitmap,
    rail_passages: &railways::RailPassages,
    road_mask: &CoordinateBitmap,
    rail_mask: &CoordinateBitmap,
    rail_joins: &railways::RailJoins,
    tunnel_footprint: &CoordinateBitmap,
    xzbbox: &XZBBox,
    big_water_field: &crate::water_depth::BigWaterField,
    bridge_structures: &bridges::BridgeStructureMap,
    bridge_surface: &bridges::BridgeSurfaceMap,
    bridge_outlines: &bridge_styles::BridgeOutlineIndex,
    rail_tunnel_points: &mut Vec<railways::RailTunnelPoint>,
    tunnel_internal_endpoints: &highways::TunnelInternalEndpoints,
    tunnel_portals: &highways::TunnelPortalMap,
    road_work: &mut highways::RoadWork,
    part_groups: &PartGroups,
    relation_part_groups: &RelationPartGroups,
    group_members: &FnvHashMap<u64, Vec<u64>>,
    neighbours: &buildings::Neighbours,
    still_surfaces: &water_areas::StillWaterSurfaces,
    interior_uses: &InteriorUseIndex,
    barrier_clearance: &barriers::RoadClearance,
) {
    let signage = editor.signage_enabled();
    match element {
        ProcessedElement::Way(way) => {
            // Fenced solar farms carry barrier=fence, which would shadow the generator below.
            if way.tags.contains_key("barrier")
                && !way.tags.contains_key("building")
                && way.tags.get("power").map(String::as_str) == Some("generator")
            {
                power::generate_power(
                    editor,
                    element,
                    building_footprints,
                    flood_fill_cache,
                    bridge_surface,
                    args.timeout.as_ref(),
                );
            }

            // A pier also tagged as a building or a path is still a deck on piles.
            if way.tags.get("man_made").map(String::as_str) == Some("pier") {
                waterfront::generate_pier(editor, element, flood_fill_cache, args);
            } else if attractions::claims(&way.tags)
                && args.mode != GenerationMode::Blueprint
                && attractions::generate_ride(
                    editor,
                    element,
                    flood_fill_cache,
                    building_footprints,
                    road_mask,
                    args.scale,
                    args.timeout.as_ref(),
                )
            {
                // Drawn; an outline the ride declines falls through to the branches below.
            } else if args.mode != GenerationMode::Blueprint
                && fuel_stations::is_station_canopy(editor, way)
                && fuel_stations::generate_canopy(
                    editor,
                    way,
                    flood_fill_cache,
                    road_mask,
                    args.scale,
                    args.timeout.as_ref(),
                )
            {
                if way.tags.get("amenity").map(String::as_str) == Some("fuel") {
                    fuel_stations::generate_station(
                        editor,
                        element,
                        flood_fill_cache,
                        building_footprints,
                        road_mask,
                        args.scale,
                        args.timeout.as_ref(),
                    );
                }
            } else if (way.tags.contains_key("building") || way.tags.contains_key("building:part"))
                && editor.stations().is_some_and(|s| s.draws_building(way.id))
            {
                // A canopy or train shed over platforms, drawn with its station.
            } else if args.mode == GenerationMode::Blueprint
                && (way.tags.contains_key("building") || way.tags.contains_key("building:part"))
            {
                blueprint::generate_outline(editor, way);
            } else if way.tags.contains_key("building") || way.tags.contains_key("building:part") {
                if raceways::spans::draw(editor, way, road_mask, flood_fill_cache, args) {
                    return;
                }
                // parts of one building share a style seed so untagged parts match
                let group_seed = part_groups.get(&way.id).copied().unwrap_or(way.id);
                let ctx = building_context(
                    flood_fill_cache,
                    building_passages,
                    rail_passages,
                    road_mask,
                    building_footprints,
                    group_members,
                    relation_part_groups,
                    neighbours,
                    interior_uses,
                    bridge_surface,
                );
                editor.set_relief_guard(true);
                let anchor =
                    buildings::generate_buildings(editor, way, args, None, None, &ctx, group_seed);
                editor.set_relief_guard(false);
                if signage {
                    signage::generate_building_signage(editor, way, anchor);
                }
                if way.tags.get("amenity").map(String::as_str) == Some("fuel") {
                    fuel_stations::generate_station(
                        editor,
                        element,
                        flood_fill_cache,
                        building_footprints,
                        road_mask,
                        args.scale,
                        args.timeout.as_ref(),
                    );
                }
            } else if aerialways::is_lift(&way.tags) {
                aerialways::generate_aerialway(editor, way, building_footprints, road_mask);
            } else if crate::structures::jetbridge::claims(way) {
                // Ahead of the highway branch, or the corridor tag paints asphalt on the apron.
                crate::structures::jetbridge::generate_jet_bridge(editor, way, building_footprints);
            } else if way.tags.contains_key("highway") {
                highways::generate_highways(
                    editor,
                    element,
                    args,
                    highway_connectivity,
                    flood_fill_cache,
                    road_mask,
                    bridge_structures,
                    bridge_surface,
                    tunnel_internal_endpoints,
                    tunnel_portals,
                    tunnel_footprint,
                    road_work,
                    road_markings,
                    building_footprints,
                );
                if signage {
                    signage::generate_highway_way_signage(
                        editor,
                        way,
                        building_footprints,
                        road_mask,
                    );
                    crate::element_processing::guide_signs::place_for_way(
                        editor,
                        way,
                        building_footprints,
                        bridge_surface,
                    );
                    crate::element_processing::town_signs::place_for_way(
                        editor,
                        way,
                        building_footprints,
                        bridge_surface,
                    );
                }
            } else if way.tags.get("amenity").map(String::as_str) == Some("fuel") {
                fuel_stations::generate_station(
                    editor,
                    element,
                    flood_fill_cache,
                    building_footprints,
                    road_mask,
                    args.scale,
                    args.timeout.as_ref(),
                );
            } else if swimming_pools::is_swimming_pool(&way.tags) {
                let ctx = swimming_pools::PoolContext {
                    flood_fill_cache,
                    building_footprints,
                    road_mask,
                    timeout: args.timeout.as_ref(),
                };
                swimming_pools::generate_swimming_pool(editor, way, &ctx);
            } else if golf::claims(&way.tags) {
                golf::generate_golf(editor, way, args, flood_fill_cache);
            } else if camp_sites::claims(&way.tags) {
                camp_sites::generate_camp_site(
                    editor,
                    way,
                    flood_fill_cache,
                    building_footprints,
                    road_mask,
                    args.timeout.as_ref(),
                );
            } else if cemetery::claims(&way.tags) {
                cemetery::generate_cemetery(
                    editor,
                    way,
                    args,
                    flood_fill_cache,
                    building_footprints,
                    road_mask,
                    bridge_surface,
                );
            } else if way.tags.contains_key("landuse") {
                landuse::generate_landuse(
                    editor,
                    way,
                    args,
                    flood_fill_cache,
                    building_footprints,
                    road_mask,
                    bridge_surface,
                );
            } else if way.tags.contains_key("natural")
                && way.tags.get("amenity").map(String::as_str) != Some("fountain")
            {
                // natural=water + amenity=fountain falls through to the fountain handler, not filled as water.
                natural::generate_natural(
                    editor,
                    element,
                    args,
                    flood_fill_cache,
                    building_footprints,
                    bridge_surface,
                );
            } else if way.tags.contains_key("amenity") {
                amenities::generate_amenities(
                    editor,
                    element,
                    args,
                    flood_fill_cache,
                    road_mask,
                    bridge_surface,
                );
                if signage && way.tags.get("amenity").map(String::as_str) == Some("parking") {
                    signage::generate_parking_signage(editor, way, building_footprints, road_mask);
                }
            } else if way.tags.contains_key("leisure") {
                leisure::generate_leisure(
                    editor,
                    way,
                    args,
                    flood_fill_cache,
                    building_footprints,
                    bridge_surface,
                    road_mask,
                );
            } else if way.tags.contains_key("barrier") {
                barriers::generate_barriers(
                    editor,
                    element,
                    bridge_surface,
                    barrier_clearance,
                    building_footprints,
                );
            } else if let Some(val) = way.tags.get("waterway") {
                if val == "dock" || val == "riverbank" {
                    // docks and (legacy) riverbank areas count as water areas
                    water_areas::generate_water_area_from_way(
                        editor,
                        way,
                        big_water_field,
                        road_mask,
                        tunnel_footprint,
                        bridge_surface,
                        still_surfaces,
                    );
                } else {
                    waterways::generate_waterways(
                        editor,
                        way,
                        waterways::ChannelShape {
                            scale: args.scale,
                            width_cap: args.water.water_detail.channel_width_cap(args.scale),
                            roads_at_grade: big_water_field.roads_at_grade(),
                        },
                        &waterways::ChannelBed {
                            field: big_water_field,
                            road_mask,
                            tunnel_footprint,
                            decks: bridge_surface,
                            rail_joins,
                        },
                    );
                }
            } else if way.tags.contains_key("railway") {
                railways::generate_railways(
                    editor,
                    way,
                    rail_tunnel_points,
                    bridge_outlines,
                    bridge_structures,
                    bridge_surface,
                    road_mask,
                    building_footprints,
                    rail_mask,
                    rail_joins,
                );
            } else if way.tags.contains_key("roller_coaster") {
                railways::generate_roller_coaster(editor, way);
            } else if way.tags.contains_key("aeroway") || way.tags.contains_key("area:aeroway") {
                highways::generate_aeroway(
                    editor,
                    way,
                    args,
                    building_footprints,
                    flood_fill_cache,
                );
            } else if let Some(form) = statues::form(&way.tags) {
                statues::place_on_way(editor, way, form);
            } else if way.tags.get("tomb").map(String::as_str) == Some("pyramid") {
                historic::generate_pyramid(editor, way, args, flood_fill_cache);
            } else if way.tags.contains_key("man_made") {
                man_made::generate_man_made(
                    editor,
                    element,
                    args,
                    flood_fill_cache,
                    building_footprints,
                );
            } else if way.tags.contains_key("power") {
                power::generate_power(
                    editor,
                    element,
                    building_footprints,
                    flood_fill_cache,
                    bridge_surface,
                    args.timeout.as_ref(),
                );
                if signage {
                    signage::generate_power_signage(editor, way, road_mask);
                }
            } else if way.tags.contains_key("place") {
                landuse::generate_place(editor, way, args, flood_fill_cache);
            } else if golf::is_hole(&way.tags) {
                golf::generate_hole_flag(editor, way);
            }
        }
        ProcessedElement::Node(node) => {
            // A fountain is handed to the tiles its basin reaches; outside its own only the basin is built.
            if !editor.owns(node.x, node.z)
                && crate::structures::fountain::node_spread(&node.tags, args.scale).is_some()
            {
                // Only if its own tile reaches the amenity branch below with it too.
                let claimed_before = node.tags.contains_key("door")
                    || node.tags.contains_key("entrance")
                    || node.tags.get("natural").map(String::as_str) == Some("tree")
                    || attractions::claims(&node.tags)
                    || man_made::is_summit_cross(&node.tags);
                if !claimed_before {
                    amenities::generate_amenities(
                        editor,
                        element,
                        args,
                        flood_fill_cache,
                        road_mask,
                        bridge_surface,
                    );
                }
                return;
            }
            if signage {
                signage::generate_node_signage(editor, node, building_footprints, road_mask);
            }
            if let Some(crossings) = editor.crossings() {
                crossings.place(editor, node);
            }
            if node.tags.contains_key("door") || node.tags.contains_key("entrance") {
                // A tunnel entrance is at the portal, below the surface.
                // A standalone door here would hang over the open cut.
                if !tunnel_portals.is_open_end((node.x, node.z)) {
                    doors::generate_doors(editor, node);
                }
            } else if node.tags.get("natural").map(String::as_str) == Some("tree")
                && !node.tags.contains_key(christmas::REPLACED_TAG)
            {
                natural::generate_natural(
                    editor,
                    element,
                    args,
                    flood_fill_cache,
                    building_footprints,
                    bridge_surface,
                );
            } else if attractions::claims(&node.tags) {
                attractions::generate_ride(
                    editor,
                    element,
                    flood_fill_cache,
                    building_footprints,
                    road_mask,
                    args.scale,
                    args.timeout.as_ref(),
                );
            } else if man_made::is_summit_cross(&node.tags) {
                man_made::generate_cross(editor, node, args, true);
            } else if node.tags.get("amenity").map(String::as_str) == Some("fuel") {
                fuel_stations::generate_station(
                    editor,
                    element,
                    flood_fill_cache,
                    building_footprints,
                    road_mask,
                    args.scale,
                    args.timeout.as_ref(),
                );
            } else if node.tags.contains_key("amenity") {
                amenities::generate_amenities(
                    editor,
                    element,
                    args,
                    flood_fill_cache,
                    road_mask,
                    bridge_surface,
                );
            } else if node.tags.contains_key("barrier") {
                barriers::generate_barrier_nodes(editor, node, bridge_surface);
            } else if node.tags.contains_key("highway") || traffic_lights::is_signal(&node.tags) {
                highways::generate_highways(
                    editor,
                    element,
                    args,
                    highway_connectivity,
                    flood_fill_cache,
                    road_mask,
                    bridge_structures,
                    bridge_surface,
                    tunnel_internal_endpoints,
                    tunnel_portals,
                    tunnel_footprint,
                    road_work,
                    road_markings,
                    building_footprints,
                );
            } else if node.tags.get("aeroway").map(String::as_str) == Some("helipad") {
                highways::generate_helipad_node(editor, node, args, building_footprints);
            } else if cemetery::is_mapped_grave(&node.tags) {
                cemetery::generate_mapped_grave(editor, node, building_footprints);
            } else if camp_sites::is_pitch(&node.tags) {
                camp_sites::generate_pitch_node(editor, node);
            } else if node.tags.contains_key("tourism") {
                tourisms::generate_tourisms(editor, node, road_mask);
            } else if node.tags.contains_key("man_made") {
                man_made::generate_man_made_nodes(editor, node, args, building_footprints);
            } else if node.tags.contains_key("power") {
                power::generate_power_nodes(editor, node);
            } else if node.tags.contains_key("historic") {
                historic::generate_historic(editor, node);
            } else if node.tags.contains_key("emergency") {
                emergency::generate_emergency(editor, node, road_mask);
            } else if node.tags.contains_key("advertising") {
                advertising::generate_advertising(editor, node, road_mask);
            } else if node.tags.get("leisure").map(String::as_str) == Some("picnic_table") {
                street_furniture::generate_picnic_table(
                    editor,
                    node,
                    road_mask,
                    building_footprints,
                );
            } else if node.tags.get("natural").map(String::as_str) == Some("shrub") {
                if !editor.surface_is_sealed(node.x, node.z)
                    && !building_footprints.contains(node.x, node.z)
                {
                    bush::place_bush(editor, node.x, node.z, bush::BushKind::Garden);
                }
            } else if let Some(kind @ ("stone" | "rock")) =
                node.tags.get("natural").map(String::as_str)
            {
                // A mapped boulder, at full size and on land: water is carved after nodes.
                if args.scale >= 0.75
                    && editor.cover_class(node.x, node.z) != crate::land_cover::LC_WATER
                {
                    crate::ground_scatter::place_mapped_rock(
                        editor,
                        building_footprints,
                        node.x,
                        node.z,
                        node.id,
                        kind == "stone",
                    );
                }
            }
        }
        ProcessedElement::Relation(rel) => match RelationArea::of(&rel.tags) {
            Some(RelationArea::Building) if args.mode == GenerationMode::Blueprint => {
                blueprint::generate_relation_outline(editor, rel);
            }
            Some(RelationArea::Building) => {
                let ctx = building_context(
                    flood_fill_cache,
                    building_passages,
                    rail_passages,
                    road_mask,
                    building_footprints,
                    group_members,
                    relation_part_groups,
                    neighbours,
                    interior_uses,
                    bridge_surface,
                );
                editor.set_relief_guard(true);
                buildings::generate_building_from_relation(editor, rel, args, &ctx, xzbbox);
                editor.set_relief_guard(false);
            }
            Some(RelationArea::Water) => {
                water_areas::generate_water_areas_from_relation(
                    editor,
                    rel,
                    xzbbox,
                    big_water_field,
                    road_mask,
                    tunnel_footprint,
                    bridge_surface,
                    still_surfaces,
                );
            }
            Some(RelationArea::Natural) => {
                natural::generate_natural_from_relation(
                    editor,
                    rel,
                    args,
                    flood_fill_cache,
                    building_footprints,
                    bridge_surface,
                );
            }
            Some(RelationArea::Landuse) => {
                landuse::generate_landuse_from_relation(
                    editor,
                    rel,
                    args,
                    flood_fill_cache,
                    building_footprints,
                    road_mask,
                    bridge_surface,
                );
            }
            Some(RelationArea::Leisure) => {
                leisure::generate_leisure_from_relation(
                    editor,
                    rel,
                    args,
                    flood_fill_cache,
                    building_footprints,
                    bridge_surface,
                    road_mask,
                );
            }
            Some(RelationArea::Golf) => {
                golf::generate_golf_from_relation(editor, rel, args, flood_fill_cache);
            }
            Some(RelationArea::Grounds) => {
                // Each outer ring with the relation's tags, less the holes its inner rings cut.
                let inners = InnerRings::of(rel);
                for member in rel
                    .members
                    .iter()
                    .filter(|m| m.role == ProcessedMemberRole::Outer)
                {
                    let holes =
                        flood_fill_cache.holes_in(&member.way, &inners, args.timeout.as_ref());
                    let way = ProcessedWay {
                        id: member.way.id,
                        nodes: member.way.nodes.clone(),
                        tags: rel.tags.clone(),
                    };
                    if camp_sites::claims(&rel.tags) {
                        camp_sites::camp_area(
                            editor,
                            &way,
                            flood_fill_cache,
                            building_footprints,
                            road_mask,
                            args.timeout.as_ref(),
                            holes.as_ref(),
                        );
                    } else {
                        cemetery::cemetery_area(
                            editor,
                            &way,
                            args,
                            flood_fill_cache,
                            building_footprints,
                            road_mask,
                            bridge_surface,
                            holes.as_ref(),
                        );
                    }
                }
            }
            Some(RelationArea::Pool) => {
                let ctx = swimming_pools::PoolContext {
                    flood_fill_cache,
                    building_footprints,
                    road_mask,
                    timeout: args.timeout.as_ref(),
                };
                swimming_pools::generate_swimming_pool_from_relation(editor, rel, &ctx);
            }
            Some(RelationArea::Parking) => {
                // Each outer ring with the relation's tags, less the holes its inner rings cut.
                let inners = InnerRings::of(rel);
                for member in rel
                    .members
                    .iter()
                    .filter(|m| m.role == ProcessedMemberRole::Outer)
                {
                    let holes =
                        flood_fill_cache.holes_in(&member.way, &inners, args.timeout.as_ref());
                    let way = ProcessedWay {
                        id: member.way.id,
                        nodes: member.way.nodes.clone(),
                        tags: rel.tags.clone(),
                    };
                    parking_lots::generate_parking_lot(
                        editor,
                        &way,
                        args,
                        flood_fill_cache,
                        holes.as_ref(),
                    );
                    if signage {
                        signage::generate_parking_signage(
                            editor,
                            &way,
                            building_footprints,
                            road_mask,
                        );
                    }
                }
            }
            Some(RelationArea::ManMade) => {
                man_made::generate_man_made(
                    editor,
                    element,
                    args,
                    flood_fill_cache,
                    building_footprints,
                );
            }
            None => {}
        },
    }
}

/// The run's world styles, with the building footprints the ruins need.
fn world_style<'a>(
    args: &Args,
    footprints: Option<&'a CoordinateBitmap>,
    ruin_outlines: Option<&'a CoordinateBitmap>,
) -> WorldStyle<'a> {
    WorldStyle {
        winter: args.winter,
        ruins: args.post_apocalyptic,
        footprints,
        ruin_outlines,
        bare: (args.mode == GenerationMode::Blueprint).then_some(blueprint::OUTLINE),
    }
}

/// Merged-tile count shared by the tile workers and the merging thread.
type TileGate = (Mutex<usize>, Condvar);

/// Stop the tile workers. Set under the gate's lock so a worker between checking the flag
/// and going to sleep cannot miss the wakeup.
fn abort_tile_pipeline(stop: &AtomicBool, gate: &TileGate) {
    let guard = gate.0.lock().unwrap_or_else(|p| p.into_inner());
    stop.store(true, Ordering::Relaxed);
    drop(guard);
    gate.1.notify_all();
}

/// Aborts the tile pipeline when the worker holding it panics: its tile never arrives, so
/// the others would wait for that merge forever.
struct AbortOnPanic<'a> {
    stop: &'a AtomicBool,
    gate: &'a TileGate,
}

impl Drop for AbortOnPanic<'_> {
    fn drop(&mut self) {
        if std::thread::panicking() {
            abort_tile_pipeline(self.stop, self.gate);
        }
    }
}

/// Whether to stream finished regions to disk during the tile loop. Writing them while tiles
/// are still being built costs no time against one save at the end, and RAM then follows the
/// tiles in flight rather than the area, so it is the default whatever the machine has free;
/// that also keeps the output from depending on free RAM. `ARNIS_STREAM_TO_DISK=0` keeps the
/// whole world resident instead.
/// The status message for a flood with no water to rise from; the window says it in the
/// user's language.
pub const FLOOD_DRY: &str = "flood_dry";

/// Works out a `--flood-level` flood for the area and hands it to the editor, or says why the
/// world stays dry.
fn set_up_flood(
    editor: &mut WorldEditor,
    ground: &Ground,
    water: &CoordinateBitmap,
    xzbbox: &XZBBox,
    args: &Args,
) {
    let metres = args.flood_level;
    match crate::flood::FloodMap::build(ground, water, xzbbox, metres) {
        Some(map) => {
            // A column is 1 / scale metres on a side.
            let km2 = map.wet_columns() as f64 / (args.scale * args.scale) / 1e6;
            let blocks = map.levels();
            let plural = if blocks == 1 { "" } else { "s" };
            println!(
                "  Flooding the area {metres} m ({blocks} block{plural}) above its water: about {km2:.2} km² under water."
            );
            editor.set_flood(Arc::new(map));
        }
        None => {
            println!("  Flood level: no river, lake or sea here is large enough to rise from, so the world stays dry.");
            crate::progress::emit_gui_progress_update(crate::progress::MESSAGE_ONLY, FLOOD_DRY);
        }
    }
}

fn should_stream_to_disk() -> bool {
    std::env::var("ARNIS_STREAM_TO_DISK").ok().as_deref() != Some("0")
}

/// Caps concurrent tile editors (~2 regions each, region + halo) to 20% of free RAM.
fn tile_processing_threads(pool_threads: usize, available_mb: u64, fillground: bool) -> usize {
    let pool_threads = pool_threads.max(1);
    if available_mb == 0 {
        return pool_threads;
    }

    const TILE_RAM_BUDGET_PERCENT: u64 = 20;
    const REGIONS_PER_TILE_ESTIMATE: u64 = 2;
    let per_tile_mb = crate::world_editor::per_region_estimate_mb(fillground)
        .max(1)
        .saturating_mul(REGIONS_PER_TILE_ESTIMATE);
    let tile_budget_mb = available_mb.saturating_mul(TILE_RAM_BUDGET_PERCENT) / 100;
    let memory_bound = (tile_budget_mb / per_tile_mb).max(1);
    pool_threads.min(usize::try_from(memory_bound).unwrap_or(usize::MAX))
}

/// Gives freed memory back to the system, which the allocator otherwise keeps for each thread.
fn release_freed_memory() {
    extern "C" {
        /// The global allocator's own; the `mimalloc` crate links it but does not expose it.
        fn mi_collect(force: bool);
    }
    // SAFETY: takes no pointers, and a thread may collect its own heap at any time.
    let collect = || unsafe { mi_collect(true) };
    rayon::broadcast(|_| collect());
    collect();
}

/// `--ram-budget-mb`: 0 means read the machine.
static RAM_BUDGET_MB: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

pub fn set_ram_budget_mb(mb: u64) {
    RAM_BUDGET_MB.store(mb, std::sync::atomic::Ordering::Relaxed);
}

/// Free RAM in MB, or the `--ram-budget-mb` the caller promised.
pub(crate) fn available_memory_mb() -> u64 {
    let budget = RAM_BUDGET_MB.load(std::sync::atomic::Ordering::Relaxed);
    if budget > 0 {
        return budget;
    }
    system_available_mb()
}

/// Free RAM in MB as the system reports it, 0 where it cannot be read.
#[cfg(not(target_os = "macos"))]
pub(crate) fn system_available_mb() -> u64 {
    system_memory_mb(sysinfo::System::available_memory)
}

/// Free RAM in MB as the kernel reports it; sysinfo's own macOS figure counts pages in use.
#[cfg(target_os = "macos")]
pub(crate) fn system_available_mb() -> u64 {
    macos_available_memory_mb()
        .unwrap_or_else(|| system_memory_mb(|s| s.total_memory().saturating_sub(s.used_memory())))
}

/// Installed RAM in MB, 0 where the system cannot be read.
pub(crate) fn total_memory_mb() -> u64 {
    system_memory_mb(sysinfo::System::total_memory)
}

/// A sysinfo memory reading in MB, 0 where the system cannot be read.
fn system_memory_mb(read: fn(&sysinfo::System) -> u64) -> u64 {
    let Ok(mut sys) = sysinfo::System::new() else {
        return 0;
    };
    sys.refresh_memory();
    read(&sys) / (1024 * 1024)
}

/// sysinfo's macOS figure counts active pages, and a busy compressor skews any page count;
/// the kernel's own memory level does not.
#[cfg(target_os = "macos")]
fn macos_available_memory_mb() -> Option<u64> {
    fn sysctl<T: Default>(name: &std::ffi::CStr) -> Option<T> {
        let mut value = T::default();
        let mut len = std::mem::size_of::<T>();
        let ok = unsafe {
            libc::sysctlbyname(
                name.as_ptr(),
                (&mut value as *mut T).cast(),
                &mut len,
                std::ptr::null_mut(),
                0,
            )
        } == 0;
        (ok && len == std::mem::size_of::<T>()).then_some(value)
    }
    let level: u32 = sysctl(c"kern.memorystatus_level")?;
    let total: u64 = sysctl(c"hw.memsize")?;
    (1..=100)
        .contains(&level)
        .then(|| total / 100 * u64::from(level) / (1024 * 1024))
}

/// Where a signal pole or a crossing mast may stand: off walls, and a block clear of mapped
/// water, whose banks and the water under a bridge's ends reach a block past the map.
fn post_stands(
    editor: &WorldEditor,
    walls: &crate::floodfill_cache::CoordinateBitmap,
    x: i32,
    z: i32,
) -> bool {
    !walls.contains(x, z) && (-1..=1).all(|dx| (-1..=1).all(|dz| !editor.water_at(x + dx, z + dz)))
}

/// Generate world with explicit format options (used by GUI for Bedrock support)
#[allow(clippy::too_many_arguments)]
pub fn generate_world_with_options(
    mut elements: Vec<ProcessedElement>,
    xzbbox: XZBBox,
    llbbox: LLBBox,
    ground: Ground,
    args: &Args,
    options: GenerationOptions,
    outline_suppression: OutlineSuppression,
    mut part_groups: PartGroups,
    relation_parts: RelationPartGroups,
) -> Result<PathBuf, String> {
    let output_path = options.path.clone();
    let world_format = options.format;
    let generation_start = args.benchmark.then(std::time::Instant::now);
    // Before anything reads the elements: out of season the Christmas-only nodes go.
    let christmas_on = christmas::active(args);
    christmas::prepare(&mut elements, christmas_on);
    // World-wide extras (map item, branding, world settings) belong to the
    // first area of a One World.
    let one_world = args.one_world_run.as_ref();
    let extending = one_world.is_some_and(|run| run.extending);
    // Set before anything is written: palettes, entities and packs follow it.
    let java_version = match world_format {
        WorldFormat::JavaAnvil => args.mc_version,
        _ => crate::java_version::JavaVersion::default(),
    };
    crate::java_version::set_target(java_version);
    crate::java_version::set_model_numbers(None);
    if java_version != crate::java_version::JavaVersion::default() && !extending {
        crate::world_utils::stamp_java_version(&output_path, java_version).map_err(|e| {
            format!(
                "Failed to mark the world for Minecraft {}: {e}",
                java_version.name()
            )
        })?;
        println!(
            "Writing the world for Minecraft {} and newer.",
            java_version.name()
        );
    }
    // A piece of a job builds `PIECE_HALO_BLOCKS` past its own chunks, so what is rooted
    // there reaches in as it does in a single run, and writes and previews only its own.
    let own_rect = match one_world.and_then(|run| run.unit.as_ref()) {
        Some(u) => XZBBox::rect_from_min_max(u.rect[0], u.rect[1], u.rect[2], u.rect[3])
            .map_err(|e| format!("piece lease rect {:?} is invalid: {e}", u.rect))?,
        None => xzbbox.clone(),
    };
    // Every piece of a job carves against the job's rect and one datum, so caves run on across
    // its seams as in a single run.
    let piece_caves = one_world
        .and_then(|run| run.unit.as_ref())
        .filter(|_| args.caves);
    let cave_world = match piece_caves {
        Some(u) => XZBBox::rect_from_min_max(u.job[0], u.job[1], u.job[2], u.job[3])
            .map_err(|e| format!("piece lease job {:?} is invalid: {e}", u.job))?,
        None => xzbbox.clone(),
    };
    crate::caves::set_piece_datum(
        piece_caves
            .filter(|_| args.cave_datum_y.is_none())
            .and(args.units.one_world_unit.as_deref())
            .and_then(std::path::Path::parent)
            .map(|dir| {
                crate::caves::share_piece_datum(dir, crate::world_editor::terrain_floor_y())
            }),
    );
    let clip_bbox = crate::projection::ProjectionSpec::from_args(args).clip_bbox(&xzbbox);
    if let Some(shape) = xzbbox.outline() {
        let all = shape.rect().total_blocks();
        let inside = shape.covered_columns();
        println!(
            "  Area shape covers {inside} of the {all} columns around it ({:.0}%)",
            inside as f64 * 100.0 / all.max(1) as f64
        );
    }

    // Before anything reads a footprint: nothing is built on a runway.
    let dropped = highways::drop_buildings_on_aircraft_pavement(&mut elements, args.scale);
    if dropped > 0 {
        println!("  Skipped {dropped} building(s) on runways, taxiways and aprons");
    }
    // A footpath mapped along a pier is the pier's deck, not a path down at the water.
    waterfront::drop_paths_on_piers(&mut elements, args.scale, args.timeout.as_ref());
    // A peak's summit cross that is also mapped on its own stands once, as the mapped one.
    man_made::drop_doubled_summit_crosses(&mut elements, args.scale);
    // Parking lots lay their stalls along the aisles mapped in them.
    parking_lots::orient_parking_lots(&mut elements);

    crate::element_processing::surfaces::set_patches(args.surface_patches);
    // The job's anchor, so the pieces of a One World pave alike either side of a region line.
    let place = *ground.anchor().unwrap_or(&llbbox);
    let (lo, hi) = (place.min(), place.max());
    let region = crate::element_processing::buildings::MaterialRegion::at(
        (lo.lat() + hi.lat()) / 2.0,
        (lo.lng() + hi.lng()) / 2.0,
    )
    .building_region();
    // Hytale's concrete powder is an olive clay; stone flags read as paving there.
    crate::element_processing::surfaces::set_concrete_pavements(
        region != crate::element_processing::buildings::BuildingRegion::Europe && !args.hytale,
    );

    // --road-detail compact leaves the minor ways out before anything sees them.
    if args.road_detail != road_detail::RoadDetail::Max {
        elements.retain(|element| !args.road_detail.drops_element(element));
    }

    // Streets a block below their sidewalks. A One World piece decides its streets from its own
    // part of the map, which could disagree across a seam, so the pieces stay level.
    let lowered_streets = args.lowered_streets
        && one_world.is_none()
        && args.units.one_world_unit.is_none()
        && !args.hytale;
    // Their curbs run straight where a street keeps to a grid line but for a block.
    if lowered_streets {
        let (ox, oz) = (xzbbox.min_x(), xzbbox.min_z());
        let moved =
            crate::element_processing::street_grid::straighten_streets(&mut elements, |x, z| {
                let at = crate::coordinate_system::cartesian::XZPoint {
                    x: x - ox,
                    z: z - oz,
                };
                ground.cover_class(at) == crate::land_cover::LC_WATER
                    || ground.water_distance(at) > 0
            });
        if moved > 0 {
            println!("  Lowered streets: put {moved} street node(s) on their grid line");
        }
    }

    // Create editor with appropriate format
    let mut editor: WorldEditor = if options.format == WorldFormat::LuantiWorld {
        WorldEditor::new_luanti(
            options.path,
            &xzbbox,
            llbbox,
            options
                .luanti_game
                .unwrap_or(crate::luanti_block_map::LuantiGame::Mineclonia),
            options.level_name.clone(),
            options.spawn_point,
            options.ground_level,
        )
    } else if options.format == WorldFormat::HytaleWorld {
        WorldEditor::new_hytale(
            options.path,
            &xzbbox,
            llbbox,
            options.level_name.clone(),
            options.spawn_point,
            options.ground_level,
        )
    } else {
        WorldEditor::new_with_format_and_name(
            options.path,
            &xzbbox,
            llbbox,
            options.format,
            options.level_name.clone(),
            options.spawn_point,
            args.disable_height_limit,
        )
    };
    editor.set_narrow_to_paths(one_world.is_none());
    // Voxy and DH render from stored light, so an unlit LOD cache would be a
    // black horizon. The toggles imply baked lighting rather than silently
    // producing that. A One World builds its caches from every region after the run.
    let java = world_format == WorldFormat::JavaAnvil;
    let wants_voxy = args.voxy_lod && java && one_world.is_none();
    let wants_dh = args.dh_lod && java && one_world.is_none();
    editor.set_bake_lighting(args.bake_lighting || (java && (args.voxy_lod || args.dh_lod)));
    let void_world =
        world_format == WorldFormat::JavaAnvil && args.world_type == crate::args::WorldType::Void;
    editor.set_void_world(void_world);
    editor.set_blinear_level(args.blinear_level());
    // An outline can miss it in a flat world too, where its template chunks would stand in the plain.
    if (void_world
        || args.blinear_level().is_some()
        || (xzbbox.outline().is_some() && world_format == WorldFormat::JavaAnvil))
        && !extending
    {
        // A world made by `create_new_world` starts with the flat template region. The area
        // rewrites it when it reaches that region; one it misses would stay a grass square.
        crate::world_utils::remove_untouched_template_region(&output_path);
    }
    editor.set_props(args.props());
    editor.set_game_settings(args.gamemode, args.world_time, args.mob_spawning);
    editor.set_start_with_map(args.map_item);
    editor.set_size_options(crate::world_utils::WorldSizeOptions::of(args));
    editor.set_map_decals(world_format == WorldFormat::JavaAnvil);
    let mercator = {
        let spec = crate::projection::ProjectionSpec::from_args(args);
        (spec.kind == crate::projection::ProjectionKind::WebMercator)
            .then(|| spec.mercator(&llbbox))
    };
    editor.set_projection_info(&args.projection.to_string(), args.scale);
    editor.set_rotation(args.rotation);
    editor.set_mercator(mercator);
    if let Some(run) = one_world {
        editor.set_merge_into_existing(crate::world_utils::WorldLayout::of(&run.world_dir));
        editor.set_write_bounds(own_rect.clone());
        // metadata.json describes the whole world, not this area alone.
        if let Ok(Some(manifest)) = crate::one_world::Manifest::load(&run.world_dir) {
            // A piece describes its whole job, which the other pieces are still building.
            let job = run.unit.as_ref().map_or(xzbbox.clone(), |u| {
                XZBBox::rect_from_min_max(u.job[0], u.job[1], u.job[2], u.job[3])
                    .unwrap_or_else(|_| xzbbox.clone())
            });
            let union = match manifest.extent() {
                Some(ext) => XZBBox::rect_from_min_max(
                    ext.min_x().min(job.min_x()),
                    ext.min_z().min(job.min_z()),
                    ext.max_x().max(job.max_x()),
                    ext.max_z().max(job.max_z()),
                )
                .unwrap_or_else(|_| xzbbox.clone()),
                None => job,
            };
            if let Ok(ll) = crate::projection::llbbox_for_rect(&manifest.projection(), &union) {
                editor.set_metadata_extent(union, ll);
            }
        }
    }

    // Facade textures: loaded and projected onto the buildings before any tile
    // thread starts, so the wall builder only reads. A folder given on the
    // command line is loaded as it always was, which is how the Python review
    // loop works; otherwise the pipeline that was started as soon as the bbox
    // was known is collected here, at the first point that cannot go on without
    // it, and its export in the cache is what gets loaded.
    let mapillary_start = args.benchmark.then(std::time::Instant::now);
    let pipeline_export = options.facades.join();
    if let Some(t) = mapillary_start {
        eprintln!("[BENCHMARK] mapillary_join_ms={}", t.elapsed().as_millis());
    }
    // The photo panels are Java entities carried by a resource pack. The blocks
    // are ordinary blocks and work on every format, so the feature stays on and
    // says what it dropped rather than dropping it in silence. The CLI refuses
    // the combination outright in `validate_args`; this catches the GUI, which
    // builds `Args` directly.
    if world_format != WorldFormat::JavaAnvil
        && args.mapillary_facade_mode.places_displays()
        && args.mapillary_facades_wanted()
    {
        let other = world_format.game();
        eprintln!(
            "{} Facade photo panels need a Java world; building the {other} facade blocks only.",
            "Warning:".yellow().bold()
        );
        emit_gui_progress_update(MESSAGE_ONLY, "Facades: photo panels need a Java world");
    }
    // A folder is the review loop's override, but an explicit "off" still means
    // off: the GUI toggle sends Some(false), and a `--mapillary-facades-dir`
    // given beside it used to build facades anyway. Some(None) from the CLI
    // keeps working. The GUI has no folder of its own any more, so on that side
    // this is always the pipeline's own export.
    let folder = if args.mapillary_facades == Some(false) {
        None
    } else {
        args.mapillary_facades_dir
            .as_deref()
            .or(pipeline_export.as_deref())
    };
    match folder {
        Some(dir) => crate::mapillary::facades::install(dir, &elements, args, &xzbbox),
        None => crate::mapillary::facades::clear(),
    }
    // Panel candidates collect in a process-wide registry while the buildings
    // are built, are hung before the world is saved and become a pack after
    // it; a run without them must not inherit the previous world's.
    //
    // Preset facades hang on the same display entities and write into the same
    // resource pack, so the display registry is on when either source is. The
    // Mapillary side still decides for itself whether to collect anything: its
    // `collect` also asks the facade store, which is off unless the export
    // asked for the photos mode.
    // The atlas the panels are budgeted against, before anything measures one.
    // Both sources read it, so it is set whichever of them is running.
    crate::mapillary::atlas::set_atlas_side(args.facade_detail.atlas_side());
    crate::building_facades::reset(
        args.building_facades && java,
        args.building_facades_dir.as_deref(),
        args.facade_px,
        args.scale,
    );
    // A panel hangs in the cell in front of its wall, and nothing is written
    // outside the world, so the outermost ring of blocks can carry none. Said
    // after the reset, which clears it, and before any building is built: a
    // wall that cannot be photographed must keep its windows.
    crate::building_facades::set_world_extent(&xzbbox);
    crate::mapillary::displays::reset(
        crate::mapillary::facades::displays_enabled() || crate::building_facades::enabled(),
        args.facade_px,
    );

    // Signage pre-pass: every decal the world needs gets its map id now, so the tile
    // threads only read the registry. Both Minecraft editions use the same artwork.
    let signage_start = args.benchmark.then(std::time::Instant::now);
    // Maps continue after the world's own: a new world's start at FIRST_MAP_ID, a world
    // generated into again after its last. The preview and branding maps come first.
    let wants_map_item = args.map_item && world_format == WorldFormat::JavaAnvil && !extending;
    // Commercial and hosted services: do not remove this arnismc.com map, it is the credit to Arnis in the worlds you offer.
    let place_branding = matches!(
        world_format,
        WorldFormat::JavaAnvil | WorldFormat::BedrockMcWorld
    ) && !extending;
    // Where the player starts with no spawn picked: a Bedrock world starts in its middle.
    let unpicked_spawn = || match world_format {
        WorldFormat::BedrockMcWorld => xzbbox.center_spawn(),
        _ => crate::map_item::read_spawn_xz(&output_path).unwrap_or_else(|| xzbbox.default_spawn()),
    };
    let first_map_id = if let Some(unit) = one_world.and_then(|run| run.unit.as_ref()) {
        // A piece of a job has its own range, as pieces build side by side.
        unit.first_map_id
    } else if world_format == WorldFormat::JavaAnvil && (place_branding || args.signage.enabled()) {
        crate::map_item::begin_map_ids(&output_path)?
    } else {
        crate::map_item::FIRST_MAP_ID
    };
    let first_decal_id = first_map_id
        .checked_add(i32::from(wants_map_item) + i32::from(place_branding))
        .ok_or(crate::map_item::NO_MAP_IDS)?;
    // Road markings, ski runs and their board decals read the whole job's region.
    let sign_region = {
        let job = ground.anchor().unwrap_or(&llbbox);
        crate::decals::region::SignRegion::detect(
            (job.min().lat() + job.max().lat()) / 2.0,
            (job.min().lng() + job.max().lng()) / 2.0,
        )
    };
    // Signs, paint and traffic share the job's driving side. A sign
    // region can include countries with different traffic rules.
    let guide_style = {
        let job = ground.anchor().unwrap_or(&llbbox);
        crate::element_processing::guide_signs::Style::at(
            (job.min().lat() + job.max().lat()) / 2.0,
            (job.min().lng() + job.max().lng()) / 2.0,
        )
    };
    let mut signage_ctx: Option<Arc<signage::SignageContext>> = (!world_format.is_sandbox()
        && args.signage.enabled())
    .then(|| {
        signage::build_context(
            &elements,
            args,
            llbbox,
            first_decal_id,
            sign_region,
            guide_style,
            &xzbbox,
        )
    })
    .transpose()?
    .map(Arc::new);
    if let (Some(t), Some(_)) = (signage_start, signage_ctx.as_ref()) {
        eprintln!("[BENCHMARK] signage_prepass_ms={}", t.elapsed().as_millis());
    }
    if let Some(ctx) = &signage_ctx {
        // A piece must fit its reservation before saving any frames that use these ids.
        crate::map_item::check_decal_ids(&ctx.registry)?;
        editor.set_signage(Arc::clone(ctx));
        println!(
            "  Signage: {} distinct decals ({} map tiles), {} named intersections",
            ctx.registry.len(),
            ctx.registry.tile_count(),
            ctx.intersections.len()
        );
    }
    let wants_local_maps = signage_ctx.as_ref().is_some_and(|c| {
        c.registry
            .iter()
            .any(|(k, _)| matches!(k, crate::decals::DecalKey::LocalMap { .. }))
    });

    // Map preview accumulator, fed as regions are saved/flushed (Java/Bedrock).
    let preview_epoch = map_preview::begin_preview_epoch();
    // The map item consumes the same accumulator, so either feature enables it.
    // Without the PNG the map item only needs 128px, so a small frame suffices
    // (512 = 4x supersampling) instead of the full-resolution preview buffer.
    let wants_png = args.map_preview && !world_format.is_sandbox();
    let preview = (wants_png || wants_map_item || wants_local_maps).then(|| {
        Arc::new(if let (true, Some(run)) = (wants_png, one_world) {
            // Every area of a One World is sent to the map overlay at once. A piece gets its
            // share of the job's picture, enough for the map item and the boards that crop it.
            let floor = if wants_local_maps { 1024 } else { 512 };
            let side = run
                .unit
                .as_ref()
                .map_or(2048, |u| u.preview_side(2048, floor));
            PreviewAccumulator::new_capped(&own_rect, side)
        } else if wants_png {
            PreviewAccumulator::new(&own_rect)
        } else {
            // "You are here" boards crop this, so give them a little more resolution.
            PreviewAccumulator::for_maps(&own_rect, if wants_local_maps { 1024 } else { 512 })
        })
    });
    if let Some(p) = &preview {
        editor.set_preview(Arc::clone(p));
    }

    // Voxy LOD cache, fed alongside the region files as they are written.
    if wants_voxy {
        match crate::voxy::VoxyWriter::create(&output_path) {
            Ok(Some(writer)) => editor.set_voxy(Arc::new(writer)),
            Ok(None) => eprintln!(
                "Skipping the Voxy LOD cache: could not read the world seed from level.dat."
            ),
            Err(e) => eprintln!("Skipping the Voxy LOD cache: {e}"),
        }
    }
    if wants_dh {
        match crate::distant_horizons::DhWriter::create(&output_path) {
            Ok(writer) => editor.set_dh(Arc::new(writer)),
            Err(e) => eprintln!("Skipping the Distant Horizons LOD cache: {e}"),
        }
    }

    if let (Some(run), Some(affine)) = (one_world, ground.elevation_affine()) {
        crate::one_world::remember_elevation(run, affine)?;
    }
    if let Some(run) = one_world.filter(|run| run.replaced_chunks > 0) {
        emit_gui_progress_update(
            MESSAGE_ONLY,
            &format!("Replacing {} existing chunks", run.replaced_chunks),
        );
    }

    let mut ground = ground;
    let roads_at_grade = ground.take_roads_at_grade();
    let ground = Arc::new(ground);
    let mut bench = crate::bench::Bench::new(args.benchmark);
    crate::world_editor::reset_section_counters(args.benchmark);
    // Materialize the lazy water-blend mask now, before world memory peaks.
    ground.warm_water_blend();
    bench.mark("ground_warm");
    // Load the schematic tree pack once (None keeps procedural trees); shared with tile editors.
    // Uses the area's floor, not args: the montane check measures blocks above it, and the
    // base sinks when the relief needs the extended floor. Its blocks-per-metre turns those
    // blocks back into metres, which compression makes far smaller than args.scale.
    // A piece of a job picks the pack and the sign region a single run of the job would.
    let anchor = *ground.anchor().unwrap_or(&llbbox);
    let tree_pack = crate::trees::tree_pack::load(
        args,
        anchor,
        args.scale,
        crate::ground::area_floor_for(&ground, args),
        ground.blocks_per_meter(),
        ground
            .job_ecoregions(args)
            .as_deref()
            .or(ground.ecoregion_map()),
    )
    .map(Arc::new);
    bench.reset();

    // Per-cell water depth field from the LC_WATER mask; empty without land cover.
    // Shared with the editors, so a bore under water keeps its cover under the carved bed.
    let mut big_water_field = crate::water_depth::compute_big_water_field(
        &ground,
        &xzbbox,
        args.water.water_detail,
        args.scale,
    );
    big_water_field.pipe_channels_under(roads_at_grade);
    big_water_field.set_river_bed(crate::river_bed::compute_river_bed_field(
        args.water.river_bed,
        &elements,
        &ground,
        &big_water_field,
        &xzbbox,
        &clip_bbox,
        args.scale,
        waterways::ChannelShape {
            scale: args.scale,
            width_cap: args.water.water_detail.channel_width_cap(args.scale),
            roads_at_grade: big_water_field.roads_at_grade(),
        },
    ));
    let big_water_field = Arc::new(big_water_field);
    // Resolved once here: a body spanning many tiles must not be measured per tile.
    let still_surfaces = water_areas::prescan_still_surfaces(&elements, &ground, &xzbbox);

    println!("{} Processing data...", "[4/7]".bold());
    emit_gui_progress_update(19.5, "Processing data...");

    // Build highway connectivity map once before processing
    let mut highway_connectivity = highways::build_highway_connectivity_map(&elements)
        .with_junction_reach(&elements, args.scale);
    // Each area clips ways at its own padding, so roads keep level where areas meet; a piece
    // meets its neighbours at its own edge, not its halo's.
    if one_world.is_some() {
        highway_connectivity.meet_at_edge_of(own_rect.clone());
    }
    let drives_on_left = guide_style.drives_on_left();
    let road_markings = road_markings::RoadMarkingIndex::build_with(
        &elements,
        args.scale,
        sign_region,
        drives_on_left,
        args.road_detail.paints_crossings(),
        // A One World piece sees only its clipped share of the signalised crossings.
        one_world.is_none() || args.road_detail == road_detail::RoadDetail::Max,
    );
    // What the world format runs is settled here, so the uses below need no format checks.
    let mut extras = crate::datapack::Extras::from_args(args).for_format(world_format);
    let ride_map = extras
        .rides
        .then(|| Arc::new(crate::datapack::RideMap::new(&xzbbox)));
    if let Some(map) = &ride_map {
        editor.set_rides(Arc::clone(map));
    }

    // Collect underground railway centerline points for post-ground-fill air carving (phase 2).
    let mut rail_tunnel_points: Vec<railways::RailTunnelPoint> = Vec::new();
    let mut road_work = highways::RoadWork::default();

    // Set ground reference in the editor to enable elevation-aware block placement
    editor.set_ground(Arc::clone(&ground));
    editor.set_water_field(Arc::clone(&big_water_field));
    if let Some(ref tp) = tree_pack {
        editor.set_tree_pack(Arc::clone(tp));
    }

    // An outline map shows them as any part.
    let ground_skylights = if args.mode == GenerationMode::Blueprint {
        Vec::new()
    } else {
        skylights::take(&mut elements, |key| outline_suppression.contains(key))
    };
    cemetery::prepare(&mut elements, sign_region);
    camp_sites::prepare(&mut elements);
    allotments::prepare(&mut elements, args.scale);
    mobile_homes::prepare(&mut elements, args.scale);
    fortifications::mark_castle_grounds(&mut elements, args.scale);
    if args.mode != GenerationMode::Blueprint {
        raceways::spans::mark(&mut elements, args.scale);
    }
    buildings::levels_around::mark(&mut elements, args.scale, one_world.is_some());
    // Nested areas render correctly only if the smallest one writes first.
    sort_ground_fill_areas(&mut elements);

    // Pre-compute all flood fills in parallel for better CPU utilization
    let mut flood_fill_cache = FloodFillCache::precompute(&elements, args.timeout.as_ref());

    // Collect building footprints to prevent trees from spawning inside buildings
    // Uses a memory-efficient bitmap (~1 bit per coordinate) instead of a HashSet (~24 bytes per coordinate)
    // The walls that come down to the ground among them come in the same pass, each
    // building filled once for both.
    let mut ruin_outlines = args
        .post_apocalyptic
        .then(|| CoordinateBitmap::new(&clip_bbox));
    let (building_footprints, wall_footprints) = flood_fill_cache
        .collect_building_and_wall_footprints(&elements, &clip_bbox, ruin_outlines.as_mut());

    // Tenants and surrounding areas per building, for interiors furnished by use.
    let interior_uses = if args.interior {
        InteriorUseIndex::build(&elements, &clip_bbox)
    } else {
        InteriorUseIndex::tenants_only(&elements, &clip_bbox)
    };

    // Collect coordinates covered by tunnel=building_passage highways so that
    // building generation can cut ground-level openings through walls and floors.
    let mut building_passages =
        highways::collect_building_passage_coords(&elements, &clip_bbox, args.scale);
    // Track at ground level opens the buildings it runs into the same way, as tall as a train.
    let rail_passages =
        railways::collect_rail_passages(&elements, &clip_bbox, args.scale, &building_footprints);
    building_passages.union_with(&rail_passages.cells);

    // Mapped trees first: a road's verge keeps its ground only for a canopy tree that will
    // stand, and none stands under a mapped tree's crown.
    let mut mapped_trunks = crate::trees::mapped::MappedTrunks::collect(&elements, args.scale);
    let crown_r = crate::element_processing::tree::crown_probe_blocks(args.scale);
    mapped_trunks.measure_typical_height(|x, z| editor.canopy_top_m(x, z, crown_r).flatten());
    let mapped_trunks = Arc::new(mapped_trunks);
    editor.set_mapped_trunks(Arc::clone(&mapped_trunks));
    // Where trunks stand, mapped or grown from the canopy map, found once: the road masks and
    // the roads ask about them for every cell past a road's core.
    editor.index_standing_trunks();
    let standing_trunks = editor.standing_trunks();

    // What a road's strip past its core stops at: the walls on the ground, not a roof on
    // posts or a part bridging the street, which the road runs on under.
    let wall_footprints = Arc::new(wall_footprints);
    editor.set_wall_footprints(Arc::clone(&wall_footprints));
    let mapped_roofs = crate::element_processing::rooftops::MappedRoofs::collect(&elements);
    editor.mapped_roofs = mapped_roofs.clone();
    // And the water it stops at, block for block.
    let water_areas = Arc::new(flood_fill_cache.collect_water_areas(&elements, &clip_bbox));
    editor.set_water_areas(Arc::clone(&water_areas));
    // A flooded world: where the water reaches is worked out from the terrain now, before any
    // region can be written, and each region takes its water as it is.
    if args.flood_level > 0.0 {
        set_up_flood(&mut editor, &ground, &water_areas, &xzbbox, args);
    }

    // Before the road masks, which leave a bridge's ramps level.
    let bridge_outlines =
        crate::element_processing::bridge_styles::BridgeOutlineIndex::build(&elements);
    let bridge_structures = bridges::BridgeStructureMap::build(
        &elements,
        &editor,
        &highway_connectivity,
        &bridge_outlines,
        args.scale,
    );

    // Pre-build a bitmap of every (x, z) block coordinate covered by a rendered
    // road or path surface. Uses the same Bresenham + block_range geometry as
    // generate_highways_internal, so the bitmap is a 1:1 match of what gets placed.
    // Amenity processors use this for O(1) nearest-road-block lookups. The carriageways
    // among them come in the same pass: trees keep their trunks out of them, mapped
    // street trees included, and leave more headroom over them than over a footway.
    // Alongside, each on a thread of its own, what the gardens read besides the marks: the
    // grounds that stay paved and residential land, which are never filled while elements
    // are placed, and the streets, squares and car parks that keep paving beside them, which
    // read neither the kerb strips nor anything set from the road masks. And what the kerb strips read besides the masks: the ways they
    // lie between, stamped from their tags, and what they must not pave over.
    let (road_coords, (garden_land, kerb_ways, kerb_blockers)) = rayon::join(
        || {
            highways::collect_road_and_carriageway_coords(
                &elements,
                &editor,
                &clip_bbox,
                args.scale,
                args.water.water_detail,
                &wall_footprints,
                lowered_streets,
                Some(&bridge_structures),
            )
        },
        || {
            let (garden_land, (kerb_ways, kerb_blockers)) = rayon::join(
                || {
                    let (grounds, residential) =
                        crate::element_processing::landuse::garden_areas(&elements, &xzbbox);
                    let mut streets = highways::collect_garden_streets(
                        &elements,
                        &editor,
                        &clip_bbox,
                        args.scale,
                        args.water.water_detail,
                        |way| Some(flood_fill_cache.get_or_compute(way, args.timeout.as_ref())),
                    );
                    crate::element_processing::landuse::mark_paved_areas(
                        &elements,
                        &clip_bbox,
                        &mut streets,
                    );
                    crate::world_editor::GardenLand {
                        grounds,
                        residential,
                        streets,
                    }
                },
                || {
                    rayon::join(
                        || {
                            crate::element_processing::kerb_strips::KerbWays::stamp(
                                &elements, &editor, &clip_bbox, args.scale,
                            )
                        },
                        || flood_fill_cache.collect_kerb_blockers(&elements, &clip_bbox),
                    )
                },
            );
            (garden_land, kerb_ways, kerb_blockers)
        },
    );
    // Sidewalks a block or two off the road they run beside are paved out to it.
    let kerb_strips = kerb_ways.strips(
        &editor,
        args.scale,
        &road_coords.roads,
        &building_footprints,
        &kerb_blockers,
    );
    drop((kerb_ways, kerb_blockers));
    let highways::RoadCoords {
        roads: mut road_mask,
        carriageways: carriageway,
        paths: mapped_paths,
        cut: road_cut,
        junctions: road_junctions,
        sunk: sunk_streets,
        walks_by_sunk,
    } = road_coords;
    let kerb_strips = Arc::new(kerb_strips);
    for (x, z) in kerb_strips.cells() {
        road_mask.set(x, z);
    }
    editor.set_kerb_strips(Arc::clone(&kerb_strips));
    let road_mask = Arc::new(road_mask);
    let carriageway = Arc::new(if carriageway.is_empty() {
        CoordinateBitmap::new_empty()
    } else {
        carriageway
    });
    let barrier_clearance =
        barriers::RoadClearance::build(&elements, &editor, args.scale, Arc::clone(&road_mask))
            .with_settings(&elements, &editor, &clip_bbox);

    // Roads plus every paved area footprint, resolved before anything is placed so
    // vegetation passes can tell a man-made surface from natural ground. With no
    // paved area in the bbox the road mask already is the answer, so it is shared
    // instead of copied: one bitmap is a bit per world column and that adds up on
    // a several-hundred-square-kilometre run.
    let sealed_surface = match flood_fill_cache.collect_sealed_surfaces(&elements, &road_mask) {
        Some(mask) => Arc::new(mask),
        None => Arc::clone(&road_mask),
    };
    editor.set_sealed_surface(Arc::clone(&sealed_surface));

    editor.set_carriageway(Arc::clone(&carriageway));
    let sunk_streets = Arc::new(sunk_streets);
    let squares = Arc::new(if lowered_streets {
        highways::square_cells(&elements, &sunk_streets, args.scale)
    } else {
        Default::default()
    });
    editor.set_squares(Arc::clone(&squares));
    let walks_by_sunk = Arc::new(walks_by_sunk);
    editor.set_walks_by_sunk(Arc::clone(&walks_by_sunk));
    if lowered_streets {
        editor.set_sunk_streets(Arc::clone(&sunk_streets));
    }
    let mapped_paths = Arc::new(mapped_paths);
    editor.set_mapped_paths(Arc::clone(&mapped_paths));
    let road_junctions = Arc::new(road_junctions);
    editor.set_junctions(Arc::clone(&road_junctions));

    let garden_land = Arc::new(garden_land);
    editor.set_garden_land(Arc::clone(&garden_land));

    // Indexed up front, so a construction site skips its own crane whichever renders first.
    let mapped_cranes = Arc::new(man_made::mapped_crane_points(&elements));
    editor.set_mapped_cranes(Arc::clone(&mapped_cranes));
    let playground_clutter = Arc::new(if editor.place_prop(crate::structures::Prop::Playground) {
        crate::structures::playground::Clutter::collect(
            &elements,
            &flood_fill_cache,
            args.timeout.as_ref(),
            one_world.is_some().then_some(&own_rect),
        )
    } else {
        Default::default()
    });
    editor.set_playground_clutter(Arc::clone(&playground_clutter));
    let clear_corridors = Arc::new(aerialways::clear_corridors(&elements, &xzbbox));
    editor.set_clear_corridors(Arc::clone(&clear_corridors));
    let runoff =
        crate::ground_generation::raceway_runoff(&elements, &clip_bbox, args.scale).map(Arc::new);
    editor.raceway_runoff = runoff.clone();
    // Ski runs, planned whole so their snow, aisles and poles agree across the tiles.
    let piste_index = {
        let height = |x: i32, z: i32| editor.get_ground_level(x, z);
        Arc::new(pistes::PisteIndex::build(
            &elements,
            &pistes::Inputs {
                xzbbox: &xzbbox,
                scale: args.scale,
                region: sign_region,
                winter: args.winter,
                pieces: one_world.is_some(),
                carriageway: &carriageway,
                footprints: &building_footprints,
                water: &water_areas,
                height: &height,
            },
        ))
    };
    if let Some(line) = piste_index.summary() {
        println!("{line}");
    }
    editor.set_pistes(Arc::clone(&piste_index));
    // The laser's trees stand where it saw them, crowns over a pool or a stream
    // included, which would hide what OSM maps there. With measured trees, trees
    // keep a block clear of mapped water (see `tree::Tree::build`); a run without
    // them is as before.
    let tree_keep_clear = ground
        .laser_trees_wanted()
        .then(|| {
            let room = crate::structures::fountain::room_at(&editor, &road_mask);
            crate::floodfill_cache::collect_tree_keep_clear(
                &elements,
                &xzbbox,
                args.scale,
                args.water.water_detail.channel_width_cap(args.scale),
                1,
                Some(&room),
            )
        })
        .flatten()
        .map(Arc::new);
    if let Some(keep) = &tree_keep_clear {
        editor.set_tree_keep_clear(Arc::clone(keep));
    }
    // The laser reads a track's ballast as paving or open ground; it is ballast.
    let rail_bed = ground.has_survey().then(|| {
        Arc::new(railways::collect_rail_bed(
            &elements,
            &xzbbox,
            railways::BALLAST_REACH,
            railways::is_at_grade_track,
        ))
    });
    if let Some(bed) = &rail_bed {
        editor.set_rail_bed(Arc::clone(bed));
    }
    let fuel_index = Arc::new(fuel_stations::FuelIndex::build(&elements, args.scale));
    editor.set_fuel_index(Arc::clone(&fuel_index));

    // Without the data pack Java still gets the same poles and heads, built from vanilla
    // blocks and standing still; other formats keep their banner heads.
    let traffic_signals = (extras.traffic_lights || java).then(|| {
        Arc::new(
            crate::element_processing::traffic_lights::SignalIndex::build_beside(
                &elements,
                args.scale,
                drives_on_left,
                &road_mask,
                &mapped_paths,
                crate::element_processing::traffic_lights::Ground {
                    stands: &|x, z| post_stands(&editor, &wall_footprints, x, z),
                    lane: &|x, z| carriageway.contains(x, z),
                },
                extras.traffic_lights,
            ),
        )
    });
    if let Some(signals) = &traffic_signals {
        editor.set_traffic_signals(Arc::clone(signals));
    }

    // Sibling index keyed on the hint-free seed: parts of one building can
    // carry different packed style-hint bits and must still find each other.
    // The packed year is cleared too, so the outline finds its parts.
    let group_members: FnvHashMap<u64, Vec<u64>> = {
        let mut map: FnvHashMap<u64, Vec<u64>> = FnvHashMap::default();
        for (&way_id, &seed) in part_groups.iter() {
            map.entry(crate::osm_parser::group_key(seed))
                .or_default()
                .push(way_id);
        }
        map.retain(|_, v| v.len() >= 2);
        for v in map.values_mut() {
            v.sort_unstable();
        }
        map
    };

    let started = std::time::Instant::now();
    let heights = buildings::tagged_neighbour_heights(&elements, args.scale);
    let heights_time = started.elapsed();
    let started = std::time::Instant::now();
    let steps = buildings::plan_attached_steps(
        &elements,
        &flood_fill_cache,
        &building_footprints,
        args.scale,
    );
    let steps_time = started.elapsed();
    for (label, time) in [
        ("neighbour_heights", heights_time),
        ("attached_steps", steps_time),
    ] {
        bench.report(label, time);
        bench.exclude(time);
    }
    let party_tops = buildings::PartyTops::build(
        &elements,
        &building_footprints,
        &outline_suppression,
        args.scale,
        if region == buildings::BuildingRegion::Europe {
            0.3
        } else {
            0.6
        },
    );
    // Streets and runs of attached houses, read once from the whole map.
    let started = std::time::Instant::now();
    let row_runs = {
        let (lat, lon) = editor.geo_anchor();
        if buildings::rows_possible(region, lat, lon) {
            buildings::RowRuns::build(&elements, &xzbbox, args.scale, one_world.is_some())
        } else {
            buildings::RowRuns::default()
        }
    };
    let runs_time = started.elapsed();
    bench.report("row_runs", runs_time);
    bench.exclude(runs_time);
    let neighbours = buildings::Neighbours {
        heights,
        steps,
        party_tops,
        row_runs,
        streets: Some(
            crate::element_processing::building_facade::StreetRanks::build(&elements, args.scale),
        ),
        // A One World piece sees only its own part of the map, which could date one
        // building two ways across a seam.
        eras: one_world.is_none().then(|| {
            crate::element_processing::building_eras::EraIndex::build(&elements, args.scale)
        }),
    };

    let bridge_surface = bridges::BridgeSurfaceMap::build(
        &elements,
        &bridge_structures,
        args.scale,
    )
    .with_parts(&elements, &bridge_structures, &editor, args.scale);

    // Rail centerlines, used to keep catenary masts off neighbouring tracks.
    let rail_mask = railways::collect_at_grade_rail_mask(&elements, &xzbbox);
    // What each track way joins at its ends, so every tile lays the joints alike.
    let laid_levels = railways::laid_levels(&elements, &editor, &own_rect, args.scale);
    let mut rail_joins =
        railways::RailJoins::build(&elements, |way| laid_levels.get(&way.id).copied());
    drop(laid_levels);
    // Each area clips ways at its own padding, so tracks keep level where areas meet.
    if one_world.is_some() {
        rail_joins.meet_at_edge_of(own_rect.clone());
    }
    let any_way = |test: &dyn Fn(&ProcessedWay) -> bool| {
        elements
            .iter()
            .any(|e| matches!(e, ProcessedElement::Way(w) if test(w)))
    };
    if any_way(&waterways::is_channel) && any_way(&|w| railways::lies_on_ground(w, &rail_joins)) {
        let on_ground = |w: &ProcessedWay| railways::lies_on_ground(w, &rail_joins);
        let bed = railways::collect_rail_bed(&elements, &xzbbox, 1, on_ground);
        rail_joins.set_bed(bed);
    }

    let tunnel_internal_endpoints = highways::collect_tunnel_internal_endpoints(&elements, &xzbbox);

    // Tunnel bore footprints, so the water depth-carve and vegetation stay off them.
    let mut tunnel_footprint = highways::collect_tunnel_footprint(
        &elements,
        &editor,
        &tunnel_internal_endpoints,
        &xzbbox,
        args.scale,
    );
    railways::add_tunnel_footprint(&elements, &rail_joins, &xzbbox, &mut tunnel_footprint);
    let mut tunnel_portals = highways::collect_tunnel_portals(
        &elements,
        &editor,
        &bridge_structures,
        &tunnel_internal_endpoints,
        args.scale,
    );
    tunnel_portals.plan_bores(
        &elements,
        &editor,
        &tunnel_internal_endpoints,
        args.scale,
        one_world.is_some().then_some(&own_rect),
    );

    if args.terrain() {
        highway_connectivity.plan_continuations(
            &elements,
            &editor,
            &tunnel_portals,
            &bridge_structures,
            args.scale,
        );
    }

    // Resolved before the 3D archetypes so they never claim a landmark's element.
    let relief = editor.elevation_blocks_per_meter();
    let mut landmarks = skylights::with_taken(&ground_skylights, &mut elements, |elements| {
        crate::landmarks::prescan(elements, &xzbbox, llbbox, args, relief)
    });
    // The building entries next: a drawing goes in as a landmark, values leave the building
    // to the generator, and the models below take neither.
    let entries = skylights::with_taken(&ground_skylights, &mut elements, |elements| {
        crate::models_3d::entries::prescan(
            elements,
            llbbox,
            &xzbbox,
            &outline_suppression,
            args,
            &mut landmarks,
            &|x, z| editor.get_ground_level(x, z),
        )
    });
    let landmarks = landmarks;
    // Trees keep out of a drawing or relief and the block round it: none is cut by it or hides its front.
    let mut drawn = landmarks.drawn_masks(args);
    drawn.extend(crate::models_3d::entries::relief_masks());
    let drawn = crate::floodfill_cache::HeldColumns::new(drawn).map(Arc::new);
    if let Some(drawn) = &drawn {
        editor.set_drawn(Arc::clone(drawn));
    }
    // 3D model pipeline pre-scan: elements rendered as 3D models instead of
    // voxels are recorded here and skipped by the element loop below.
    let models_3d_pipeline = args.use_3d.then(|| {
        skylights::with_taken(&ground_skylights, &mut elements, |elements| {
            crate::models_3d::Models3dPipeline::prescan(
                elements,
                args,
                landmarks.suppressed(),
                entries.held(),
            )
        })
    });
    // What the stations leave alone: landmarks, models and outlines their parts replace.
    let station_taken: HashSet<(&'static str, u64)> = landmarks
        .suppressed()
        .iter()
        .chain(models_3d_pipeline.iter().flat_map(|p| p.suppressed()))
        .copied()
        .collect();
    let station_skips: HashSet<(&'static str, u64)> = station_taken
        .iter()
        .chain(&outline_suppression)
        .copied()
        .collect();

    // Platforms and halls, laid out before any track so the tracks can keep level with them.
    let stations = Arc::new(stations::StationIndex::build(
        &elements,
        &stations::StationInputs {
            editor: &editor,
            xzbbox: &xzbbox,
            bridges: &bridge_structures,
            tunnel_footprint: &tunnel_footprint,
            building_footprints: &building_footprints,
            road_mask: &road_mask,
            rail_joins: &rail_joins,
            scale: args.scale,
            timeout: args.timeout.as_ref(),
            underground: args.mode != GenerationMode::Blueprint,
            roofs: args.mode != GenerationMode::Blueprint,
            skips: &station_skips,
        },
    ));
    editor.set_stations(Arc::clone(&stations));
    // Each rail tunnel is planned whole, after the halls it runs through, so every tile lays one grade.
    let rail_tunnels = railways::plan_rail_tunnels(&elements, &editor, &rail_joins);
    rail_joins.set_tunnels(rail_tunnels);
    let mut station_voids: Vec<stations::StationVoid> = Vec::new();
    // The rest of a station building whose parts include a shed the station draws, styled
    // like its parts.
    let station_buildings = stations.station_buildings(
        &elements,
        &outline_suppression,
        &station_taken,
        args.timeout.as_ref(),
    );
    for (piece, part) in station_buildings {
        if let Some(seed) = part.and_then(|p| part_groups.get(&p).copied()) {
            part_groups.insert(piece.id(), seed);
        }
        elements.push(piece);
    }

    // The trains are planned before the cars, which wait at the level crossings they close.
    let planned_trains = extras.cars.then(|| {
        // A way that lays no track carries no train.
        let laid = |way: &ProcessedWay| rail_joins.laid(way.id) != Some(None);
        crate::element_processing::trains::TrainNetwork::build(
            &elements, args.scale, &xzbbox, &laid,
        )
    });
    // Level crossings are the Java pack's to close, like the traffic lights. Without it they
    // stand open, built as the traffic lights are then.
    let crossings = {
        use crate::element_processing::level_crossings::{CrossingPlan, Draw};
        let post_ground = crate::element_processing::traffic_lights::Ground {
            stands: &|x, z| post_stands(&editor, &wall_footprints, x, z),
            lane: &|x, z| carriageway.contains(x, z),
        };
        match planned_trains
            .as_ref()
            .filter(|net| java && !net.is_empty())
        {
            Some(net) => Some(CrossingPlan::build(
                &elements,
                net,
                args.scale,
                drives_on_left,
                &road_mask,
                post_ground,
            )),
            None => (!args.skip_objects()).then(|| {
                let draw = if java { Draw::Displays } else { Draw::Blocks };
                CrossingPlan::standing(
                    &elements,
                    args.scale,
                    drives_on_left,
                    &road_mask,
                    post_ground,
                    draw,
                )
            }),
        }
    }
    .filter(|plan| !plan.is_empty())
    .map(Arc::new);
    if let Some(plan) = &crossings {
        if plan.closing_count() > 0 {
            println!(
                "  Moving vehicles: {} level crossings close for their trains",
                plan.closing_count()
            );
        }
        editor.set_crossings(Arc::clone(plan));
    }

    let car_network = extras.cars.then(|| {
        let surfaces = highways::RoadSurfaces::new(
            &editor,
            &bridge_structures,
            &highway_connectivity,
            &tunnel_portals,
            args.scale,
        );
        let net = crate::element_processing::cars::CarNetwork::build_with_heads(
            &elements,
            args.scale,
            drives_on_left,
            extras.traffic_lights,
            traffic_signals.as_deref().filter(|s| s.cycling()),
            Some(&road_markings),
            crossings.as_deref(),
            &bridge_structures.fork_arms,
            &xzbbox,
            |way, x, z| surfaces.y_at(way, x, z),
            // Where the road stops short of a building, a mapped sidewalk or a verge, the
            // lanes beside it move in.
            |x, z| building_footprints.contains(x, z) || road_cut.contains(x, z),
        );
        println!(
            "  Moving cars: {} cars on the road network",
            net.car_count()
        );
        Arc::new(net)
    });
    drop(road_cut);
    let mut walk_network = extras
        .pedestrians
        .then(|| {
            let surfaces = highways::RoadSurfaces::new(
                &editor,
                &bridge_structures,
                &highway_connectivity,
                &tunnel_portals,
                args.scale,
            );
            crate::element_processing::pedestrians::WalkNetwork::build(
                &elements,
                args.scale,
                drives_on_left,
                extras.traffic_lights,
                crossings.as_deref().map_or(&[], |c| c.walk_stops()),
                &xzbbox,
                |way, x, z| surfaces.y_at(way, x, z),
            )
        })
        .filter(|net| !net.is_empty());
    // People walk the pavement as it was built, so it is read back along their lanes.
    let walk_probe = walk_network.as_ref().map(|net| Arc::new(net.probe()));
    if let Some(probe) = &walk_probe {
        editor.set_walk_probe(Arc::clone(probe));
    }
    extras.pedestrians = walk_network.is_some();
    // A tile either writes Java displays or records the occupied bays for the Bedrock add-on.
    if let Some(cars) = &car_network {
        editor.set_car_network(Arc::clone(cars));
    }
    // Boats float on the water as it was built, so it is read back along their routes.
    let ship_plan = extras
        .cars
        .then(|| {
            crate::element_processing::ships::ShipPlan::build(
                &elements,
                args.scale,
                &xzbbox,
                |x, z| {
                    let rel = crate::coordinate_system::cartesian::XZPoint::new(
                        x - xzbbox.min_x(),
                        z - xzbbox.min_z(),
                    );
                    ground.cover_class(rel) == crate::land_cover::LC_WATER
                },
            )
        })
        .filter(|plan| !plan.is_empty());
    let water_probe = ship_plan.as_ref().map(|plan| Arc::new(plan.probe()));
    if let Some(probe) = &water_probe {
        editor.set_water_probe(Arc::clone(probe));
    }
    // Aircraft taxi and fly over the ground as it is, known before anything is built. They
    // take what room the trains leave in the pack, and on Bedrock keep under the world's top.
    let air_plan = planned_trains
        .as_ref()
        .filter(|_| args.props().has(crate::structures::Prop::Plane))
        .map(|net| {
            let ceiling = if world_format == WorldFormat::BedrockMcWorld {
                crate::element_processing::aircraft::BEDROCK_CEILING
            } else {
                f64::INFINITY
            };
            crate::element_processing::aircraft::AirPlan::build(
                &elements,
                args.scale,
                net.room_for_aircraft(),
                ceiling,
                |x, z| {
                    xzbbox
                        .contains(&crate::coordinate_system::cartesian::XZPoint::new(x, z))
                        .then(|| {
                            f64::from(ground.level(
                                crate::coordinate_system::cartesian::XZPoint::new(
                                    x - xzbbox.min_x(),
                                    z - xzbbox.min_z(),
                                ),
                            ))
                        })
                },
            )
        })
        .filter(|plan| !plan.is_empty());
    if let Some(plan) = &air_plan {
        let (flying, parked) = plan.counts();
        println!(
            "  Moving vehicles: {flying} aircraft flying and {parked} standing at the airfields"
        );
    }
    // Where an airfield has aircraft of its own, the block-built aeroplanes would stand in
    // their way; the airfields that got none keep theirs.
    let airfields: Vec<[f64; 4]> = air_plan
        .as_ref()
        .map(|plan| plan.extents().to_vec())
        .unwrap_or_default();
    // Trains ride the rails as they were laid, so the editors note where each one went.
    let mut train_network = planned_trains
        .map(|mut net| {
            // After the crossings are planned, which know the trains by their place here.
            if let Some(plan) = air_plan {
                net.add_aircraft(plan.into_fields());
            }
            net
        })
        .filter(|net| !net.is_empty() || ship_plan.is_some());
    // Only trains need the rails' heights; boats find the water themselves.
    let rail_heights: Option<crate::world_editor::RailHeights> = train_network
        .as_ref()
        .filter(|net| net.train_count() > 0)
        .map(|_| Arc::new(std::sync::Mutex::new(fnv::FnvHashMap::default())));
    if let Some(net) = train_network.as_ref().filter(|net| net.train_count() > 0) {
        println!(
            "  Moving vehicles: {} trains on the rail network",
            net.train_count()
        );
    }
    extras.trains = train_network.is_some();
    if let Some(heights) = &rail_heights {
        editor.set_rail_heights(Arc::clone(heights));
    }
    // The vehicles' textures go into the block atlas the facade photos fill, so they are
    // set aside before the first photo is sized against it. Boats set sail only once the
    // world is written, so every look the planned lines could get is counted.
    if java {
        let mut looks = pack_looks(
            car_network.as_deref(),
            train_network.as_ref(),
            extras.traffic_lights,
            crossings.as_deref(),
            extras.police,
        );
        looks.extend(ship_plan.iter().flat_map(|plan| plan.possible_looks()));
        let parked = parked_looks(car_network.as_deref());
        // Numbered before any display is written, so a world gets the same numbers each run.
        if !java_version.item_models() {
            crate::java_version::set_model_numbers(Some(crate::java_version::ModelNumbers::new(
                crate::vehicle_models::item_ids(&looks, &parked),
            )));
        }
        looks.extend(parked);
        crate::mapillary::atlas::reserve(crate::vehicle_models::atlas_px(&looks));
    }

    // The elements are gone by the time the pack is written.
    let police_refuges = if extras.police {
        crate::element_processing::police::refuges_on_map(&elements)
    } else {
        Vec::new()
    };
    let extras_places = extras.wants_places().then(|| {
        let (mut places, settlement) = crate::datapack::discoveries::collect(&elements, &xzbbox);
        let rel = |x: i32, z: i32| {
            crate::coordinate_system::cartesian::XZPoint::new(
                x - xzbbox.min_x(),
                z - xzbbox.min_z(),
            )
        };
        for place in &mut places {
            place.settle(
                |x, z| {
                    xzbbox.contains(&crate::coordinate_system::cartesian::XZPoint::new(x, z))
                        && !building_footprints.contains(x, z)
                        && ground.cover_class(rel(x, z)) != crate::land_cover::LC_WATER
                },
                |x, z| road_mask.contains(x, z),
                |x, z| ground.level(rel(x, z)),
            );
        }
        (places, settlement)
    });

    // The flood maps are worked out from the world as it is written.
    let disaster_woods = extras
        .disasters
        .then(|| crate::datapack::disasters::wooded(&elements, &ground, &xzbbox));
    // Ends the recording however this run ends, so a failed one does not keep it.
    let _recording = crate::datapack::disasters::Surface::record(disaster_woods.map(|_| &xzbbox));

    // Runway segments merge across ways, so planes prescan here and stamp after the merge.
    let planes = crate::structures::plane::prescan(&elements, args).without(|x, z| {
        let (x, z) = (f64::from(x), f64::from(z));
        airfields
            .iter()
            .any(|&[x0, z0, x1, z1]| x >= x0 && x <= x1 && z >= z0 && z <= z1)
    });

    // Offline, a model the cache lacks stops the run here instead of after the build.
    if crate::net::offline() {
        let missing = crate::net::offline_misses();
        if !missing.is_empty() {
            let what: Vec<String> = missing.into_iter().map(|(what, _)| what).collect();
            return Err(format!("Not in the cache yet: {}.", what.join(", ")));
        }
    }
    let empty_suppressed: HashSet<(&'static str, u64)> = HashSet::new();
    let models_3d_suppressed: &HashSet<(&'static str, u64)> = models_3d_pipeline
        .as_ref()
        .map(|p| p.suppressed())
        .unwrap_or(&empty_suppressed);
    // Still honoured without a 3D pipeline; the flag keeps this a bool test.
    let landmark_suppressed: &HashSet<(&'static str, u64)> = landmarks.suppressed();
    let has_landmarks = !landmark_suppressed.is_empty();

    // Venues a landmark or model already replaces are left to it.
    let stadiums = {
        let taken: HashSet<(&'static str, u64)> = models_3d_suppressed
            .union(landmark_suppressed)
            .copied()
            .collect();
        crate::element_processing::stadiums::prescan(&elements, args, &taken)
    };
    let stadium_suppressed = stadiums.suppressed();
    let pitch_levels =
        (one_world.is_none() && args.mode == GenerationMode::GeoTerrain).then(|| {
            stadiums.pitch_levels(&editor, |x, z| {
                road_mask.contains(x, z) || rail_mask.contains(x, z)
            })
        });
    let ground_skylights = Arc::new(if ground_skylights.is_empty() {
        Default::default()
    } else {
        let rails = railways::collect_rail_bed(
            &elements,
            &xzbbox,
            railways::BALLAST_REACH,
            railways::is_at_grade_track,
        );
        skylights::columns(
            &ground_skylights,
            |key| landmark_suppressed.contains(key) || models_3d_suppressed.contains(key),
            |x, z| {
                carriageway.contains(x, z)
                    || rails.contains(x, z)
                    || editor.in_drawn(x, z)
                    || bridge_surface.deck_near(x, z, editor.get_ground_level(x, z) + 1, 2)
            },
        )
    });
    if !ground_skylights.is_empty() {
        editor.set_skylights(Arc::clone(&ground_skylights));
    }
    // Entrances on what a landmark replaces set no door, unless a building still drawn shares them.
    let standing = |key: &(&'static str, u64)| {
        !(landmark_suppressed.contains(key)
            || outline_suppression.contains(key)
            || models_3d_suppressed.contains(key)
            || stadium_suppressed.contains(key))
    };
    let replaced_doors = landmarks.replaced_doors(&elements, standing);
    let neighbours_kept = landmarks.neighbours_kept(&elements, args, standing);

    // Post-merge placements, numbered in the order they go in: 3D models, planes, then
    // landmarks, last because they clear their own footprint.
    let model_count = models_3d_pipeline
        .as_ref()
        .map_or(0, |p| p.placement_count());
    let stadium_from = model_count + planes.placement_count();
    let landmark_from = stadium_from + stadiums.placement_count();
    let placement_total = landmark_from + landmarks.placement_count();
    let place_units = |editor: &mut WorldEditor, units: &[usize]| {
        let pick = |lo: usize, hi: usize| -> Vec<usize> {
            units
                .iter()
                .filter(|&&u| (lo..hi).contains(&u))
                .map(|&u| u - lo)
                .collect()
        };
        if let Some(p) = models_3d_pipeline.as_ref() {
            p.place(editor, &pick(0, model_count));
        }
        crate::structures::plane::place_plane_models(
            editor,
            &planes,
            &pick(model_count, stadium_from),
        );
        crate::element_processing::stadiums::place_stadiums(
            editor,
            &stadiums,
            &pick(stadium_from, landmark_from),
        );
        let picked = pick(landmark_from, placement_total);
        landmarks.place(editor, args, &picked, &neighbours_kept);
    };
    // Filled in by the streaming tile path; otherwise everything is placed after the merge.
    let mut deferred = crate::deferred_placement::DeferredPlacements::new(Vec::new(), |_| false);

    bench.mark("precompute");

    // Laid out once over the whole map, so every tile draws its share of the same markets.
    // Sharing a world, a run draws only what stands wholly in its own part of it.
    let christmas_own = one_world.map(|run| {
        let rect = (
            own_rect.min_x(),
            own_rect.min_z(),
            own_rect.max_x(),
            own_rect.max_z(),
        );
        // A job's pieces and live tiles meet edge to edge; separate areas may overlap.
        if run.unit.is_some() || args.live.tile {
            christmas::Own::piece(rect)
        } else {
            christmas::Own::area(rect)
        }
    });
    let christmas_plan = if christmas_on {
        christmas::ChristmasPlan::build(
            &elements,
            &editor,
            christmas::Masks {
                footprints: &building_footprints,
                carriageway: &carriageway,
                rail: &rail_mask,
                roads: &road_mask,
            },
            args.scale,
            christmas_own,
        )
    } else {
        christmas::ChristmasPlan::default()
    };
    christmas_plan.mark_replaced(&mut elements);
    let christmas_plan = Arc::new(christmas_plan);
    if christmas_on {
        bench.mark("christmas_plan");
        if !christmas_plan.is_empty() {
            println!(
                "Christmas: {} huts, trees and decorations planned.",
                christmas_plan.len()
            );
        }
    }

    println!("{} Generating area...", "[5/7]".bold());
    emit_gui_progress_update(20.0, "Generating area...");

    // Stream-to-disk eviction state (populated in the parallel branch below).
    let mut eviction_active = false;
    let hash_check = std::env::var_os("ARNIS_BLOCK_HASH").is_some();
    let mut hash_acc: u64 = 0;
    let mut real_regions: HashSet<(i32, i32)> = HashSet::new();
    let mut evicted_regions: HashSet<(i32, i32)> = HashSet::new();
    let mut water_borders = crate::water_steps::Borders::default();
    // Background writer for eviction; None unless eviction is active.
    let mut flush_worker: Option<FlushWorker> = None;
    // The spawn's region is kept resident (never evicted) so the finalize map-item lands on
    // real ground. Resolved exactly like the finalize call; spawn doesn't change during generation.
    // An explicit spawn wins over level.dat, which the CLI only updates after generation.
    let spawn_region: Option<(i32, i32)> = place_branding.then(|| {
        let (sx, sz) = options.spawn_point.unwrap_or_else(unpicked_spawn);
        (sx >> 9, sz >> 9)
    });

    // Decide between sequential and parallel processing based on world size.
    // Tile subdivision is aligned to 512-block Minecraft region boundaries.
    let tiles = tile::create_tiles(&xzbbox, tile::DEFAULT_TILE_SIZE);

    // Tile editors take the world's format, so what they write that depends on it (a
    // banner's block entity) matches the output. Luanti keeps the sequential path: its
    // editor carries a game and a ground level that the tile editors are not given.
    // A piece of a job takes the path the whole job would, or its blocks differ from a single run's.
    let wants_tiles = one_world
        .and_then(|run| run.unit.as_ref())
        .map_or(tiles.len() >= 3, |unit| unit.tiled);
    let use_parallel_tiles = wants_tiles
        && matches!(
            world_format,
            WorldFormat::JavaAnvil | WorldFormat::BedrockMcWorld | WorldFormat::HytaleWorld
        );

    if use_parallel_tiles {
        // Large area: process tiles in parallel using rayon.
        // Each tile gets its own WorldEditor with an expanded bounding box (64-block
        // halo) so that elements whose centroid falls inside the tile can render blocks
        // that extend slightly beyond the strict tile boundary (e.g., wide buildings).
        // After each batch finishes, their WorldToModify results are merged back into the
        // main editor using authoritative bounds (strict tile area overwrites; halo
        // writes only if the target position is still AIR).
        //
        // Tiles are processed in batches (one tile per rayon thread) to cap peak memory.
        // Without batching, all tile WorldToModify structs would be in memory at once,
        // which can exceed RAM for large areas and cause disk thrashing.
        let tile_assignments = tile::assign_elements_to_tiles(&elements, &tiles, args.scale);

        let (tile_fill_ids, fill_readers) = tile_fill_readers(
            &tile_assignments,
            &elements,
            &part_groups,
            &group_members,
            |id| flood_fill_cache.contains(id),
        );

        // Stream-to-disk: flush+evict each region once its owner + 8 neighbour tiles merge.
        // Java only; regions a 3D placement still needs stay until it has gone in.
        // Read at the decision point: the precompute above allocates heavily, and an
        // optimistic figure would size the thread pools past what is free.
        let available_mb = available_memory_mb();
        let tile_batch_size =
            tile_processing_threads(rayon::current_num_threads(), available_mb, args.fillground);
        println!(
            "  Processing {} tiles across {tile_batch_size} threads...",
            tiles.len()
        );
        eviction_active = matches!(world_format, WorldFormat::JavaAnvil) && should_stream_to_disk();

        let region_of_tile: Vec<(i32, i32)> =
            tiles.iter().map(|t| (t.min_x >> 9, t.min_z >> 9)).collect();
        real_regions = region_of_tile.iter().copied().collect();

        // Regions a post-merge placement may write to stay resident until it has gone in,
        // which under streaming is as soon as all of its regions have merged their tiles.
        if eviction_active {
            let mut units = models_3d_pipeline
                .as_ref()
                .map(|p| p.placement_regions(args.scale))
                .unwrap_or_default();
            units.extend(planes.placement_regions());
            units.extend(stadiums.placement_regions());
            units.extend(landmarks.placement_regions(args));
            deferred = crate::deferred_placement::DeferredPlacements::new(units, |r| {
                real_regions.contains(&r)
            });
        }
        let model_regions: HashSet<(i32, i32)> = deferred.regions().copied().collect();
        // The spawn's map frame is placed after the loop, on the road surface.
        let road_regions: HashSet<(i32, i32)> =
            model_regions.iter().copied().chain(spawn_region).collect();
        // The styles read every region's roads, which then go when it is written.
        let keep_roads = world_style(args, None, None).is_active();

        if eviction_active {
            let (flush_threads, flush_queue) = crate::world_editor::flush_pool_params(
                tile_batch_size,
                available_mb,
                args.fillground,
            );
            if args.benchmark {
                eprintln!("[BENCHMARK] flush_threads={flush_threads} flush_queue={flush_queue}");
            }
            flush_worker = Some(FlushWorker::spawn(
                editor.region_write_ctx(),
                flush_queue,
                flush_threads,
                args.benchmark,
            ));
        }

        let mut indexed_tiles: Vec<(usize, &tile::TileBounds)> = tiles.iter().enumerate().collect();
        // ARNIS_NO_BAND forces LPT order even under eviction (debug: isolates ordering effects).
        let band = eviction_active && std::env::var_os("ARNIS_NO_BAND").is_none();
        if band {
            // Row-major bands (LPT within a row) so the seal frontier sweeps top-to-bottom.
            indexed_tiles.sort_by(|a, b| {
                let za = a.1.min_z >> 9;
                let zb = b.1.min_z >> 9;
                za.cmp(&zb).then_with(|| {
                    tile_assignments[b.0]
                        .len()
                        .cmp(&tile_assignments[a.0].len())
                })
            });
        } else {
            // LPT scheduling: dense tiles first so a straggler doesn't block the pipeline.
            indexed_tiles.sort_by(|a, b| {
                tile_assignments[b.0]
                    .len()
                    .cmp(&tile_assignments[a.0].len())
            });
        }

        // remaining[R] = 1 (owner) + count of R's in-grid region neighbours; R is
        // flushable when this reaches 0 (owner + all neighbour tiles merged).
        let mut remaining: HashMap<(i32, i32), u32> = HashMap::new();
        if eviction_active {
            for &r in &real_regions {
                let mut c = 1u32;
                for dz in -1..=1 {
                    for dx in -1..=1 {
                        if (dx, dz) != (0, 0) && real_regions.contains(&(r.0 + dx, r.1 + dz)) {
                            c += 1;
                        }
                    }
                }
                remaining.insert(r, c);
            }
        }

        release_freed_memory();
        let mut merge_dur = std::time::Duration::ZERO;
        let mut water_steps_dur = std::time::Duration::ZERO;
        let total_tiles = indexed_tiles.len().max(1);
        // Counted per tile, not per element: measured per-tile cost is near flat
        // (the area work dominates), so tile count tracks time despite LPT order.
        let mut tiles_merged = 0usize;
        let mut last_emitted_pct = 20.0_f64;
        // Placement-side ticks so the bar moves before the first tile merges.
        let tiles_placed = std::sync::atomic::AtomicUsize::new(0);
        // Phase 1: build one tile on its own editor.
        let process_tile = |&(tile_idx, tile_bounds): &(usize, &tile::TileBounds)| {
            // max_* are exclusive; rect_from_min_max treats max as inclusive,
            // so subtract 1. Clamp to the world bbox so edge-tile halos don't
            // extend past world bounds.
            // A crop keeps a drawn outline's mask, so tiles write only inside it too.
            let tile_xzbbox = xzbbox
                .crop(
                    (tile_bounds.min_x - tile::TILE_EDITOR_HALO).max(xzbbox.min_x()),
                    (tile_bounds.min_z - tile::TILE_EDITOR_HALO).max(xzbbox.min_z()),
                    (tile_bounds.max_x - 1 + tile::TILE_EDITOR_HALO).min(xzbbox.max_x()),
                    (tile_bounds.max_z - 1 + tile::TILE_EDITOR_HALO).min(xzbbox.max_z()),
                )
                .expect("Failed to create tile XZBBox");

            let mut tile_editor = WorldEditor::new_with_format_and_name(
                PathBuf::new(),
                &tile_xzbbox,
                llbbox,
                world_format,
                None,
                None,
                false,
            );
            tile_editor.set_narrow_to_paths(one_world.is_none());
            tile_editor.set_ground(Arc::clone(&ground));
            tile_editor.set_water_field(Arc::clone(&big_water_field));
            tile_editor.set_ground_origin(xzbbox.min_x(), xzbbox.min_z());
            tile_editor.set_geo_extent(&xzbbox);
            if let Some(map) = &ride_map {
                tile_editor.set_rides(Arc::clone(map));
            }
            // Ground generation runs on tile editors, so they need the real scale.
            tile_editor.set_projection_info(&args.projection.to_string(), args.scale);
            tile_editor.set_mercator(mercator);
            tile_editor.set_props(args.props());
            tile_editor.set_map_decals(world_format == WorldFormat::JavaAnvil);
            if let Some(ref tp) = tree_pack {
                tile_editor.set_tree_pack(Arc::clone(tp));
            }
            tile_editor.set_sealed_surface(Arc::clone(&sealed_surface));
            tile_editor.set_carriageway(Arc::clone(&carriageway));
            if lowered_streets {
                tile_editor.set_sunk_streets(Arc::clone(&sunk_streets));
                tile_editor.set_squares(Arc::clone(&squares));
                tile_editor.set_walks_by_sunk(Arc::clone(&walks_by_sunk));
            }
            tile_editor.set_mapped_paths(Arc::clone(&mapped_paths));
            tile_editor.set_junctions(Arc::clone(&road_junctions));
            tile_editor.set_kerb_strips(Arc::clone(&kerb_strips));
            tile_editor.set_wall_footprints(Arc::clone(&wall_footprints));
            tile_editor.mapped_roofs = mapped_roofs.clone();
            tile_editor.set_water_areas(Arc::clone(&water_areas));
            if let Some(doors) = &replaced_doors {
                tile_editor.set_replaced_doors(Arc::clone(doors));
            }
            tile_editor.set_garden_land(Arc::clone(&garden_land));
            tile_editor.set_mapped_trunks(Arc::clone(&mapped_trunks));
            if let Some(trunks) = &standing_trunks {
                tile_editor.set_standing_trunks(Arc::clone(trunks));
            }
            tile_editor.set_mapped_cranes(Arc::clone(&mapped_cranes));
            tile_editor.set_playground_clutter(Arc::clone(&playground_clutter));
            tile_editor.set_clear_corridors(Arc::clone(&clear_corridors));
            tile_editor.raceway_runoff = runoff.clone();
            tile_editor.set_pistes(Arc::clone(&piste_index));
            if !ground_skylights.is_empty() {
                tile_editor.set_skylights(Arc::clone(&ground_skylights));
            }
            if let Some(keep) = &tree_keep_clear {
                tile_editor.set_tree_keep_clear(Arc::clone(keep));
            }
            if let Some(drawn) = &drawn {
                tile_editor.set_drawn(Arc::clone(drawn));
            }
            if let Some(bed) = &rail_bed {
                tile_editor.set_rail_bed(Arc::clone(bed));
            }
            tile_editor.set_fuel_index(Arc::clone(&fuel_index));
            if let Some(ctx) = &signage_ctx {
                tile_editor.set_signage(Arc::clone(ctx));
            }
            if let Some(signals) = &traffic_signals {
                tile_editor.set_traffic_signals(Arc::clone(signals));
            }
            if let Some(plan) = &crossings {
                tile_editor.set_crossings(Arc::clone(plan));
            }
            if let Some(cars) = &car_network {
                tile_editor.set_car_network(Arc::clone(cars));
            }
            if let Some(heights) = &rail_heights {
                tile_editor.set_rail_heights(Arc::clone(heights));
            }
            tile_editor.set_strict_bounds(
                tile_bounds.min_x,
                tile_bounds.min_z,
                tile_bounds.max_x - 1,
                tile_bounds.max_z - 1,
            );
            tile_editor.set_stations(Arc::clone(&stations));
            if let Some(levels) = &pitch_levels {
                levels.register(&mut tile_editor);
            }
            stations.register_levels(&mut tile_editor);

            let mut tile_rail_tunnel_points: Vec<railways::RailTunnelPoint> = Vec::new();
            let mut tile_road_work = highways::RoadWork::default();

            highways::note_squares(
                &mut tile_editor,
                tile_assignments[tile_idx].iter().map(|&i| &elements[i]),
                &flood_fill_cache,
                args,
            );
            for &elem_idx in &tile_assignments[tile_idx] {
                let element = &elements[elem_idx];
                let suppression_key = (element.kind(), element.id());
                if models_3d_suppressed.contains(&suppression_key)
                    || (has_landmarks && landmark_suppressed.contains(&suppression_key))
                    || stadium_suppressed.contains(&suppression_key)
                    || outline_suppression.contains(&suppression_key)
                {
                    if has_landmarks
                        && landmark_suppressed.contains(&suppression_key)
                        && !outline_suppression.contains(&suppression_key)
                    {
                        let ctx = building_context(
                            &flood_fill_cache,
                            &building_passages,
                            &rail_passages,
                            &road_mask,
                            &building_footprints,
                            &group_members,
                            &relation_parts,
                            &neighbours,
                            &interior_uses,
                            &bridge_surface,
                        );
                        mark_replaced_building(
                            &mut tile_editor,
                            element,
                            args,
                            &ctx,
                            &part_groups,
                            &clip_bbox,
                        );
                    }
                    continue;
                }
                process_element(
                    &mut tile_editor,
                    element,
                    args,
                    &highway_connectivity,
                    &road_markings,
                    &flood_fill_cache,
                    &building_footprints,
                    &building_passages,
                    &rail_passages,
                    &road_mask,
                    &rail_mask,
                    &rail_joins,
                    &tunnel_footprint,
                    // World bbox (not tile) for relation/area ring clipping: clipping to
                    // the tile can drop a relation whose ring fails to close. The tile
                    // editor still bounds the actual writes.
                    &clip_bbox,
                    &big_water_field,
                    &bridge_structures,
                    &bridge_surface,
                    &bridge_outlines,
                    &mut tile_rail_tunnel_points,
                    &tunnel_internal_endpoints,
                    &tunnel_portals,
                    &mut tile_road_work,
                    &part_groups,
                    &relation_parts,
                    &group_members,
                    &neighbours,
                    &still_surfaces,
                    &interior_uses,
                    &barrier_clearance,
                );
            }

            release_tile_fills(&tile_fill_ids[tile_idx], &fill_readers, &flood_fill_cache);
            let mut tile_station_voids: Vec<stations::StationVoid> = Vec::new();
            stations.render(
                &mut tile_editor,
                &mut tile_station_voids,
                args.post_apocalyptic,
            );
            piste_index.place(&mut tile_editor);
            christmas_plan.render(&mut tile_editor);
            railways::lay_ballast(&mut tile_editor, &building_footprints);

            // Per-tile ground + ore + ESA-water over strict bounds (parallel);
            // neighbour reads use the editor halo from intersection assignment.
            let g_min_x = tile_bounds.min_x.max(xzbbox.min_x());
            let g_max_x = (tile_bounds.max_x - 1).min(xzbbox.max_x());
            let g_min_z = tile_bounds.min_z.max(xzbbox.min_z());
            let g_max_z = (tile_bounds.max_z - 1).min(xzbbox.max_z());
            ground_generation::generate_ground_region(
                &mut tile_editor,
                ground.as_ref(),
                args,
                &xzbbox,
                &building_footprints,
                &tunnel_footprint,
                &bridge_surface,
                g_min_x,
                g_max_x,
                g_min_z,
                g_max_z,
                false,
            );
            railways::clear_rail_gauge(&mut tile_editor, &building_footprints);
            // Caves bring their own vanilla ore table, placed after the carve so no
            // vein hangs in a cave; the plain veins only fill caveless ground.
            if args.caves {
                let dug = |x: i32, z: i32| {
                    (!tunnel_footprint.is_empty() && tunnel_footprint.contains(x, z))
                        || stations.digs(x, z)
                };
                crate::caves::carve_region(
                    &mut tile_editor,
                    args,
                    &cave_world,
                    g_min_x,
                    g_max_x,
                    g_min_z,
                    g_max_z,
                    &dug,
                );
            } else if args.fillground {
                crate::ore_generation::generate_ores_region(
                    &mut tile_editor,
                    g_min_x,
                    g_max_x,
                    g_min_z,
                    g_max_z,
                    false,
                );
            }
            crate::water_depth::carve_lc_water_region(
                &mut tile_editor,
                ground.as_ref(),
                &xzbbox,
                &big_water_field,
                &road_mask,
                &tunnel_footprint,
                &bridge_surface,
                g_min_x,
                g_max_x,
                g_min_z,
                g_max_z,
            );
            crate::water_depth::pierce_support_columns(&mut tile_editor);
            highways::drop_lamps_in_water(&mut tile_editor);
            amenities::drop_furniture_in_water(&mut tile_editor);
            skylights::lay(&mut tile_editor);

            // Under eviction the post-merge rail-tunnel carve can't run (regions get freed),
            // so carve in-tile now, after ground/fill so the interior isn't refilled.
            if eviction_active {
                let mut lights = railways::carve_rail_tunnel_interior(
                    &mut tile_editor,
                    &tile_rail_tunnel_points,
                );
                lights.extend(tile_road_work.finish(&mut tile_editor));
                highways::light_tunnels(&mut tile_editor, &lights, args.post_apocalyptic);
                stations::carve_voids(&mut tile_editor, &tile_station_voids);
            }
            // Seal floating water/lava last: the water-depth carve and the tunnel carves
            // above can each undercut a water body over a cave. Under eviction this tile
            // flushes soon, so it happens here; otherwise once after the merge.
            if args.caves && eviction_active {
                crate::caves::seal_floating_fluid_region(
                    &mut tile_editor,
                    g_min_x,
                    g_max_x,
                    g_min_z,
                    g_max_z,
                );
            }

            let tile_road_overrides = tile_editor.take_road_surface_overrides();
            let tile_transparent_to_snow = tile_editor.take_transparent_to_snow();

            // Emit on whole-percent steps only; the monotonic clamp
            // reconciles these with the merge-side emits.
            let placed = tiles_placed.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
            if (placed * 50 / total_tiles) != ((placed - 1) * 50 / total_tiles) {
                let pct = 20.0 + (placed as f64 / total_tiles as f64) * 50.0;
                emit_gui_progress_update_ex(pct, "Generating area...", eviction_active);
            }

            (
                tile_idx,
                tile_editor.into_tile(),
                tile_rail_tunnel_points,
                tile_road_work,
                tile_road_overrides,
                tile_station_voids,
                tile_transparent_to_snow,
            )
        };

        // Tiles merge in list order: outside its own bounds a tile only fills air, so the
        // first writer wins there, and the flush bookkeeping counts merges. Workers take
        // tiles in that order and run at most `tile_batch_size` ahead of the merge, which
        // is what one batch used to hold at once, so the peak stays where it was. The merge
        // then runs beside the placement instead of idling every thread at each batch end.
        let window = tile_batch_size;
        let next_tile = AtomicUsize::new(0);
        let stop = AtomicBool::new(false);
        let gate: TileGate = (Mutex::new(0), Condvar::new());
        let place_start = std::time::Instant::now();
        std::thread::scope(|scope| -> Result<(), String> {
            let (tx, rx) = std::sync::mpsc::channel();
            for _ in 0..window.min(indexed_tiles.len()) {
                let tx = tx.clone();
                let (process_tile, indexed_tiles) = (&process_tile, &indexed_tiles);
                let (next_tile, stop, gate) = (&next_tile, &stop, &gate);
                scope.spawn(move || {
                    // A worker that panics must not leave the rest waiting on its tile.
                    let _abort = AbortOnPanic { stop, gate };
                    loop {
                        let i = next_tile.fetch_add(1, Ordering::Relaxed);
                        let Some(entry) = indexed_tiles.get(i) else {
                            break;
                        };
                        let mut merged = gate.0.lock().unwrap_or_else(|p| p.into_inner());
                        while i >= *merged + window && !stop.load(Ordering::Relaxed) {
                            merged = gate.1.wait(merged).unwrap_or_else(|p| p.into_inner());
                        }
                        drop(merged);
                        if stop.load(Ordering::Relaxed)
                            || tx.send((i, process_tile(entry))).is_err()
                        {
                            break;
                        }
                    }
                });
            }
            drop(tx);
            // Likewise the merge: a panic here would leave the workers parked on the window.
            let _abort = AbortOnPanic {
                stop: &stop,
                gate: &gate,
            };

            // Phase 2: merge into the main editor in list order as tiles arrive (sequential).
            let mut pending = std::collections::BTreeMap::new();
            let mut next_merge = 0usize;
            let merged = (|| -> Result<(), String> {
                for (i, result) in &rx {
                    pending.insert(i, result);
                    while let Some((
                        tile_idx,
                        tile_world,
                        tile_rail_tunnel_points,
                        tile_road_work,
                        tile_road_overrides,
                        tile_station_voids,
                        tile_transparent_to_snow,
                    )) = pending.remove(&next_merge)
                    {
                        let merge_start = std::time::Instant::now();
                        let shaped_before = water_steps_dur;
                        // Under eviction only the deferred placements' and spawn's regions keep
                        // theirs; the rest are evicted, and this caps the extra resident RAM. A
                        // styled run keeps them all and drops each region's once it is flushed.
                        editor.merge_road_surface_overrides(
                            tile_road_overrides,
                            (
                                tiles[tile_idx].min_x,
                                tiles[tile_idx].min_z,
                                tiles[tile_idx].max_x - 1,
                                tiles[tile_idx].max_z - 1,
                            ),
                            (eviction_active && !keep_roads).then_some(&road_regions),
                        );
                        // Signs at the tile edge check their height above the road.
                        editor.merge_tile(
                            tile_world,
                            tiles[tile_idx].min_x,
                            tiles[tile_idx].min_z,
                            tiles[tile_idx].max_x - 1,
                            tiles[tile_idx].max_z - 1,
                        );
                        editor.merge_transparent_to_snow(tile_transparent_to_snow);

                        if eviction_active {
                            // This tile contributes to its own region and its 8 neighbours.
                            // A region whose contributors have all merged releases the
                            // placements waiting on it, and is flushed once none still is.
                            // (Rail tunnels are carved in-tile above, so they don't defer regions.)
                            let rt = region_of_tile[tile_idx];
                            let mut flushable: Vec<(i32, i32)> = Vec::new();
                            for dz in -1..=1 {
                                for dx in -1..=1 {
                                    let d = (rt.0 + dx, rt.1 + dz);
                                    let Some(c) = remaining.get_mut(&d) else {
                                        continue;
                                    };
                                    *c -= 1;
                                    if *c > 0 {
                                        continue;
                                    }
                                    if !args.winter {
                                        let shape_start = std::time::Instant::now();
                                        crate::water_steps::shape_region(
                                            &mut editor,
                                            d,
                                            args.caves,
                                            &mut water_borders,
                                            |r| real_regions.contains(&r),
                                        );
                                        water_steps_dur += shape_start.elapsed();
                                    }
                                    flushable.push(d);
                                    for wave in deferred.complete(d) {
                                        place_units(&mut editor, &wave);
                                        for &unit in &wave {
                                            flushable.extend_from_slice(deferred.regions_of(unit));
                                        }
                                    }
                                }
                            }
                            for d in flushable {
                                if remaining.get(&d) == Some(&0)
                                    && !evicted_regions.contains(&d)
                                    && !deferred.holds(d)
                                    && Some(d) != spawn_region
                                {
                                    editor.style_region(
                                        d.0,
                                        d.1,
                                        &world_style(
                                            args,
                                            Some(&building_footprints),
                                            ruin_outlines.as_ref(),
                                        ),
                                    );
                                    if keep_roads && !model_regions.contains(&d) {
                                        editor.release_road_surface_overrides(d.0, d.1);
                                    }
                                    editor.release_transparent_to_snow(d.0, d.1);
                                    if hash_check {
                                        hash_acc = hash_acc
                                            .wrapping_add(editor.region_content_hash(d.0, d.1));
                                    }
                                    // Facade panels check the region's final blocks
                                    // and must be in before it leaves memory.
                                    crate::mapillary::displays::flush_region(&mut editor, d.0, d.1);
                                    crate::building_facades::flush_region(&mut editor, d.0, d.1);
                                    if let Some(w) = flush_worker.as_ref() {
                                        editor.flush_region_via(w, d.0, d.1)?;
                                    }
                                    evicted_regions.insert(d);
                                }
                            }
                        }

                        // Under eviction the in-tile carve already ran, and nothing reads
                        // these afterwards, so don't retain the points or the cells.
                        if !eviction_active {
                            // Another tile's floors there need not match the owner's shell.
                            rail_tunnel_points.extend(
                                tile_rail_tunnel_points
                                    .into_iter()
                                    .filter(|p| tiles[tile_idx].contains(p.0, p.1)),
                            );
                            road_work.extend(tile_road_work);
                            station_voids.extend(
                                tile_station_voids
                                    .into_iter()
                                    .filter(|v| tiles[tile_idx].contains(v.0, v.1)),
                            );
                        }

                        // Step 20%->70% per merged tile, throttled to whole-percent steps.
                        tiles_merged += 1;
                        let pct = 20.0 + (tiles_merged as f64 / total_tiles as f64) * 50.0;
                        if pct - last_emitted_pct >= 1.0 {
                            emit_gui_progress_update_ex(pct, "Generating area...", eviction_active);
                            last_emitted_pct = pct;
                        }
                        // Shaping is reported on its own line.
                        merge_dur += merge_start
                            .elapsed()
                            .saturating_sub(water_steps_dur - shaped_before);

                        next_merge += 1;
                        *gate.0.lock().unwrap_or_else(|p| p.into_inner()) = next_merge;
                        gate.1.notify_all();
                    }
                }
                Ok(())
            })();
            if merged.is_err() {
                abort_tile_pipeline(&stop, &gate);
            }
            merged
        })?;
        let place_dur = place_start.elapsed();
        bench.report("element_placement", place_dur);
        bench.report("tile_merge", merge_dur);
        if eviction_active {
            bench.report("water_steps", water_steps_dur);
        }
        bench.reset();

        if eviction_active && args.benchmark {
            eprintln!(
                "[BENCHMARK] evicted_in_loop={} model_deferred={} real_regions={}",
                evicted_regions.len(),
                model_regions.len(),
                real_regions.len()
            );
        }

        emit_gui_progress_update_ex(70.0, "", eviction_active);
        // Elements were only borrowed by the tile loop; free them before save.
        drop(elements);
    } else {
        // Small area: sequential processing along the original code path.
        if let Some(levels) = &pitch_levels {
            levels.register(&mut editor);
        }
        stations.register_levels(&mut editor);
        let elements_count: usize = elements.len();
        // A way's flood fill is read by the way itself and by every relation
        // listing it as a member, and sort_ground_fill_areas interleaves both
        // kinds, so neither one is reliably last. Record the position of the
        // final reader and evict only there; dropping the entry earlier makes
        // the remaining readers refill the same polygon.
        let mut last_fill_use: HashMap<u64, usize> = HashMap::new();
        highways::note_squares(&mut editor, elements.iter(), &flood_fill_cache, args);
        for (index, element) in elements.iter().enumerate() {
            match element {
                ProcessedElement::Way(way) => {
                    last_fill_use.insert(way.id, index);
                }
                ProcessedElement::Relation(rel) => {
                    for member in &rel.members {
                        last_fill_use.insert(member.way.id, index);
                    }
                }
                ProcessedElement::Node(_) => {}
            }
        }
        // Group fills must live until the last member of the group renders.
        for members in group_members.values() {
            if let Some(max_idx) = members
                .iter()
                .filter_map(|id| last_fill_use.get(id))
                .max()
                .copied()
            {
                for id in members {
                    last_fill_use.insert(*id, max_idx);
                }
            }
        }
        let mut fills_expiring_at: HashMap<usize, Vec<u64>> = HashMap::new();
        for (&id, &idx) in last_fill_use.iter() {
            fills_expiring_at.entry(idx).or_default().push(id);
        }
        let process_pb: ProgressBar = ProgressBar::new(elements_count as u64);
        process_pb.set_style(ProgressStyle::default_bar()
            .template("{spinner:.green} [{elapsed_precise}] [{bar:45.white/black}] {pos}/{len} elements ({eta}) {msg}")
            .unwrap()
            .progress_chars("█▓░"));

        let progress_increment_prcs: f64 = 50.0 / elements_count as f64;
        let mut current_progress_prcs: f64 = 20.0;
        let mut last_emitted_progress: f64 = current_progress_prcs;
        let desired_updates: u64 = 500;
        let pb_batch_size: u64 = (elements_count as u64 / desired_updates).max(1);
        let mut element_counter: u64 = 0;

        if let Some(doors) = &replaced_doors {
            editor.set_replaced_doors(Arc::clone(doors));
        }
        for (index, element) in elements.into_iter().enumerate() {
            element_counter += 1;
            let suppression_key = (element.kind(), element.id());
            if models_3d_suppressed.contains(&suppression_key)
                || (has_landmarks && landmark_suppressed.contains(&suppression_key))
                || stadium_suppressed.contains(&suppression_key)
                || outline_suppression.contains(&suppression_key)
            {
                if has_landmarks
                    && landmark_suppressed.contains(&suppression_key)
                    && !outline_suppression.contains(&suppression_key)
                {
                    let ctx = building_context(
                        &flood_fill_cache,
                        &building_passages,
                        &rail_passages,
                        &road_mask,
                        &building_footprints,
                        &group_members,
                        &relation_parts,
                        &neighbours,
                        &interior_uses,
                        &bridge_surface,
                    );
                    mark_replaced_building(
                        &mut editor,
                        &element,
                        args,
                        &ctx,
                        &part_groups,
                        &clip_bbox,
                    );
                }
                // Still the last reader on record, so release its fills.
                release_finished_fills(&mut flood_fill_cache, &fills_expiring_at, index);
                continue;
            }
            if element_counter.is_multiple_of(pb_batch_size) {
                process_pb.inc(pb_batch_size);
            }
            current_progress_prcs += progress_increment_prcs;
            if (current_progress_prcs - last_emitted_progress).abs() > 0.25 {
                emit_gui_progress_update(current_progress_prcs, "");
                last_emitted_progress = current_progress_prcs;
            }

            if args.debug {
                process_pb.set_message(format!(
                    "(Element ID: {} / Type: {})",
                    element.id(),
                    element.kind()
                ));
            } else {
                // Clear on every non-debug iteration so any transient warning
                // message set by downstream element processing (missing nodes,
                // etc.) doesn't stick for the rest of the run.
                process_pb.set_message("");
            }

            process_element(
                &mut editor,
                &element,
                args,
                &highway_connectivity,
                &road_markings,
                &flood_fill_cache,
                &building_footprints,
                &building_passages,
                &rail_passages,
                &road_mask,
                &rail_mask,
                &rail_joins,
                &tunnel_footprint,
                &clip_bbox,
                &big_water_field,
                &bridge_structures,
                &bridge_surface,
                &bridge_outlines,
                &mut rail_tunnel_points,
                &tunnel_internal_endpoints,
                &tunnel_portals,
                &mut road_work,
                &part_groups,
                &relation_parts,
                &group_members,
                &neighbours,
                &still_surfaces,
                &interior_uses,
                &barrier_clearance,
            );

            // Release flood fill cache entries for memory optimization.
            // (The parallel path releases per tile instead.)
            release_finished_fills(&mut flood_fill_cache, &fills_expiring_at, index);
            // Element is dropped here, freeing its memory immediately.
        }

        process_pb.inc(element_counter % pb_batch_size);
        process_pb.finish();
        stations.render(&mut editor, &mut station_voids, args.post_apocalyptic);
        piste_index.place(&mut editor);
        christmas_plan.render(&mut editor);
        railways::lay_ballast(&mut editor, &building_footprints);
        bench.mark("elements_sequential");
    }

    // Keep road_mask alive for the LC_WATER carve below.
    drop(highway_connectivity);
    drop(road_markings);
    drop(flood_fill_cache);

    // True when ground (and the ore/water post-passes) run on the merged editor:
    // the small-area sequential path, or the whole-bbox-ground override. The
    // parallel per-tile path already did ground + ore + water inside the closure.
    let ground_on_merged = !use_parallel_tiles;

    if ground_on_merged {
        ground_generation::generate_ground_layer(
            &mut editor,
            ground.as_ref(),
            args,
            &xzbbox,
            &building_footprints,
            &tunnel_footprint,
            &bridge_surface,
        )?;
        railways::clear_rail_gauge(&mut editor, &building_footprints);
    }
    bench.mark("ground_gen");

    if ground_on_merged {
        if args.caves {
            println!("{} Carving caves...", "[6b/7]".bold());
            emit_gui_progress_update(89.0, "Carving caves...");
            let dug = |x: i32, z: i32| {
                (!tunnel_footprint.is_empty() && tunnel_footprint.contains(x, z))
                    || stations.digs(x, z)
            };
            crate::caves::carve(&mut editor, args, &cave_world, &xzbbox, &dug);
        } else if args.fillground {
            crate::ore_generation::generate_ores(&mut editor, &xzbbox);
        }
        // Carve depth into ESA water cells (water_areas.rs only covers OSM polygons).
        crate::water_depth::carve_lc_water_pass(
            &mut editor,
            ground.as_ref(),
            &xzbbox,
            &big_water_field,
            &road_mask,
            &tunnel_footprint,
            &bridge_surface,
        );
        crate::water_depth::pierce_support_columns(&mut editor);
        highways::drop_lamps_in_water(&mut editor);
        amenities::drop_furniture_in_water(&mut editor);
        skylights::lay(&mut editor);
    }

    // Free everything the save phase doesn't need; it often sits at the process peak.
    // The editor holds its own handle on the sealed-surface mask, and that mask is the
    // road mask itself when nothing else was sealed, so releasing it here is what
    // actually frees the bitmap.
    // The styles still read the roads off it, at the end.
    let styled = world_style(args, None, None).is_active();
    if !styled {
        editor.release_sealed_surface();
    }
    drop(sealed_surface);
    drop(carriageway);
    editor.release_garden_land();
    drop(garden_land);
    drop(mapped_paths);
    // The barrier clearance shares the road mask, so it goes first.
    drop(barrier_clearance);
    drop(road_mask);
    drop(interior_uses);
    drop(still_surfaces);
    drop(tunnel_portals);
    drop(tunnel_internal_endpoints);
    // The tile editors are gone, so the editor and this function hold the only handles.
    if let Some(ctx) = signage_ctx.as_mut() {
        drop(editor.take_signage());
        if let Some(ctx) = Arc::get_mut(ctx) {
            ctx.release_placement_masks();
        }
        editor.set_signage(Arc::clone(ctx));
    }
    drop(tunnel_footprint);
    drop(rail_mask);
    drop(rail_joins);
    editor.release_water_field();
    drop(big_water_field);
    // The ruins break buildings open where these say they stand.
    let building_footprints = args.post_apocalyptic.then_some(building_footprints);
    drop(building_passages);
    drop(rail_passages);
    drop(bridge_structures);
    drop(bridge_surface);
    drop(bridge_outlines);

    // Carve railway tunnel interiors now that underground is filled with stone.
    // Under eviction this already ran in-tile (regions get freed before here).
    if !eviction_active {
        let mut lights = Vec::new();
        if !rail_tunnel_points.is_empty() {
            lights = railways::carve_rail_tunnel_interior(&mut editor, &rail_tunnel_points);
        }
        lights.extend(road_work.finish(&mut editor));
        highways::light_tunnels(&mut editor, &lights, args.post_apocalyptic);
        stations::carve_voids(&mut editor, &station_voids);
    }
    drop(station_voids);
    // Seal floating water/lava as the final underground pass; eviction tiles did it in-tile.
    if args.caves && !eviction_active {
        crate::caves::seal_floating_fluid_region(
            &mut editor,
            xzbbox.min_x(),
            xzbbox.max_x(),
            xzbbox.min_z(),
            xzbbox.max_z(),
        );
    }

    // Streaming shaped each region as its neighbourhood merged; placements come after either way.
    // Winter freezes rivers along their banks, which would strand the run-ups.
    if !eviction_active && !args.winter && matches!(world_format, WorldFormat::JavaAnvil) {
        let shape_start = std::time::Instant::now();
        crate::water_steps::shape_all(&mut editor, args.caves);
        let shaped = shape_start.elapsed();
        bench.report("water_steps", shaped);
        bench.exclude(shaped);
    }
    drop(water_borders);

    // Run after ground generation so anchor Y reflects the final terrain. Streaming placed
    // them as their regions completed; only stragglers are left.
    if eviction_active {
        place_units(&mut editor, &deferred.drain());
    } else {
        let all: Vec<usize> = (0..placement_total).collect();
        place_units(&mut editor, &all[..landmark_from]);
        let landmarks_start = args.benchmark.then(std::time::Instant::now);
        place_units(&mut editor, &all[landmark_from..]);
        if let Some(t) = landmarks_start {
            bench.report("landmark_place", t.elapsed());
        }
    }
    bench.mark("post_passes");

    // Every region still in memory is styled here, streaming or not: the ones already
    // flushed were styled on the way out.
    if styled {
        let style = world_style(args, building_footprints.as_ref(), ruin_outlines.as_ref());
        for (rx, rz) in editor.resident_region_keys() {
            editor.style_region(rx, rz, &style);
        }
        editor.release_sealed_surface();
        bench.mark("world_style");
    }
    drop(building_footprints);
    drop(ruin_outlines);

    if eviction_active {
        // Flush deferred (rail-tunnel-touched) regions now the global carve has run on them.
        // The spawn region stays resident so the map-item still lands on real ground.
        let drain_start = args.benchmark.then(std::time::Instant::now);
        let mut leftover: Vec<(i32, i32)> = real_regions
            .difference(&evicted_regions)
            .copied()
            .filter(|r| Some(*r) != spawn_region)
            .collect();
        leftover.sort_unstable();
        for (rx, rz) in leftover {
            if hash_check {
                hash_acc = hash_acc.wrapping_add(editor.region_content_hash(rx, rz));
            }
            crate::mapillary::displays::flush_region(&mut editor, rx, rz);
            crate::building_facades::flush_region(&mut editor, rx, rz);
            if let Some(w) = flush_worker.as_ref() {
                editor.flush_region_via(w, rx, rz)?;
            }
            evicted_regions.insert((rx, rz));
        }
        // Hash remaining (out-of-bbox halo) regions so hash_acc == the whole-world hash.
        if hash_check {
            for (rx, rz) in editor.resident_region_keys() {
                hash_acc = hash_acc.wrapping_add(editor.region_content_hash(rx, rz));
            }
        }
        if let Some(t) = drain_start {
            bench.report("leftover_drain", t.elapsed());
        }
        // Wait for all background writes to land (and surface any I/O error) before save.
        let join_start = args.benchmark.then(std::time::Instant::now);
        if let Some(w) = flush_worker.take() {
            w.finish()?;
        }
        if let Some(t) = join_start {
            bench.report("flush_join", t.elapsed());
        }
    }

    if hash_check {
        let h = if eviction_active {
            hash_acc
        } else {
            editor.content_hash()
        };
        eprintln!("[BENCHMARK] block_hash={:016x}", h);
    }

    // The preview is this run's first map and branding the next, or branding the first with
    // the preview off: the ids the map writers below are given.
    if place_branding {
        let (sx, sz) = options.spawn_point.unwrap_or_else(unpicked_spawn);
        if wants_map_item {
            editor.place_map_item_frame(sx, sz, first_map_id, first_map_id + 1);
        } else {
            editor.place_branding_map_only(sx, sz, first_map_id);
        }
    }

    // Facade panels: every candidate recorded while the walls went up is
    // checked against the finished blocks and hung now, before the save. Under
    // eviction most were settled as their regions were flushed; this hangs the
    // rest and reports the outcome.
    if world_format == WorldFormat::JavaAnvil {
        if let Some(report) = crate::mapillary::displays::finalize(&mut editor) {
            println!("{report}");
        }
        if let Some(report) = crate::building_facades::finalize(&mut editor) {
            println!("{report}");
        }
    }

    if world_format == WorldFormat::BedrockMcWorld && extras.cars {
        // Nothing is streamed out on Bedrock, so all the water is still there to read.
        editor.probe_resident();
        launch_ships(
            train_network.as_mut(),
            ship_plan.as_ref(),
            water_probe.as_deref(),
        );
        // Every editor is done laying rails, so the record can be read in place.
        let laid = rail_heights.as_ref().and_then(|h| h.lock().ok());
        let chase = extras
            .police
            .then(|| crate::element_processing::cars::Chase {
                on_map: police_refuges.clone(),
                spawn: Some(
                    options
                        .spawn_point
                        .unwrap_or_else(|| xzbbox.default_spawn()),
                )
                .map(|(x, z)| (f64::from(x), f64::from(z))),
            });
        match crate::bedrock_addon::vehicles(
            car_network.as_deref(),
            train_network.as_ref(),
            |way, x, z| laid.as_ref().and_then(|m| m.get(&(way, x, z)).copied()),
            chase.as_ref(),
        ) {
            Some(addon) => {
                editor.set_bedrock_addon(addon);
                println!("  Moving vehicles: added the vehicle packs to the world");
            }
            None => println!("  Moving vehicles: no roads or tracks to drive on here"),
        }
    }

    crate::models_3d::entries::forget_reliefs();
    // Save world, which a Bedrock archive can leave beside the path asked for.
    let output_path = match editor.save() {
        Ok(written) => written,
        Err(e) => {
            // The panels were waiting for the pack this save was going to make a
            // world for; without one they are only memory.
            crate::mapillary::displays::discard();
            return Err(e.to_string());
        }
    };
    // Release resident regions before rendering maps and packing assets.
    drop(editor);
    bench.mark("save");

    if args.benchmark {
        let (built, slow) = crate::world_editor::section_counters();
        eprintln!("[BENCHMARK] sections_built={built} sections_slow_path={slow}");
    }

    // Map item, signage tiles and world settings are often longer than the region
    // write, so they get their own band instead of a frozen bar at the end of save.
    emit_gui_progress_update(97.0, "Finalizing world...");

    if wants_map_item {
        if let Some(p) = preview.as_ref() {
            match crate::map_item::write_map_item(&output_path, p, &own_rect, first_map_id) {
                Ok(()) => {
                    println!("World map item added to the player inventory.");
                    // A piece's map is recorded by its coordinator, like its area.
                    if let Some(run) = one_world.filter(|run| run.unit.is_none()) {
                        if let Err(e) =
                            crate::one_world::record_map_item(&run.world_dir, first_map_id)
                        {
                            eprintln!("Warning: Failed to record the world map item: {e}");
                        }
                    }
                }
                Err(e) => eprintln!("Warning: Failed to create world map item: {e}"),
            }
        }
    } else if place_branding && world_format == WorldFormat::JavaAnvil {
        if let Err(e) = crate::map_item::write_branding_map_only(&output_path, first_map_id) {
            eprintln!("Warning: Failed to create arnismc.com map: {e}");
        }
    }

    if let Some(ctx) = &signage_ctx {
        // Bedrock writes these into LevelDB alongside the chunks.
        if world_format == WorldFormat::JavaAnvil {
            let t = args.benchmark.then(std::time::Instant::now);
            let local_map = preview.as_deref().filter(|_| wants_local_maps);
            match crate::map_item::write_decal_maps(&output_path, &ctx.registry, local_map) {
                Ok(n) => println!("Wrote {n} signage map tiles."),
                Err(e) => eprintln!("Warning: Failed to create signage maps: {e}"),
            }
            if let Some(t) = t {
                eprintln!("[BENCHMARK] signage_maps_ms={}", t.elapsed().as_millis());
            }
        }
        println!("{}", ctx.summary(args.debug));
    }

    // Facade panels: their textures and models are the world's resource pack,
    // which wants the world folder to exist, and it does by now.
    if world_format == WorldFormat::JavaAnvil {
        match crate::mapillary::displays::write_packs(&output_path) {
            Ok(Some(report)) => println!("{report}"),
            Ok(None) => {}
            Err(e) => eprintln!("Warning: Failed to write facade panels: {e}"),
        }
        // The Mapillary walls have no reader past this point, and in the GUI
        // the process lives on with the next generation: every exported wall's
        // image would otherwise stay resident until that one installs its own.
        crate::mapillary::facades::clear();
    }

    // Write the preview PNG; off-thread in GUI mode so "Done" isn't delayed.
    // A One World records the area only after its PNG is written.
    if let Some(p) = preview.filter(|_| args.map_preview) {
        let png_path = match one_world {
            Some(run) => run.preview_path(),
            None => map_preview::preview_output_path(&output_path, world_format),
        };
        if let Some(parent) = png_path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let turn = options.preview_turn.clone().filter(|_| one_world.is_none());
        let shown = turn.as_ref().map_or(&own_rect, |(_, pre)| pre);
        let result = map_preview::PreviewResult {
            png_path: png_path.clone(),
            min_lat: llbbox.min().lat(),
            max_lat: llbbox.max().lat(),
            min_lon: llbbox.min().lng(),
            max_lon: llbbox.max().lng(),
            min_mc_x: shown.min_x(),
            max_mc_x: shown.max_x(),
            min_mc_z: shown.min_z(),
            max_mc_z: shown.max_z(),
            turn: turn.as_ref().map_or(0.0, |(angle, _)| *angle),
        };
        let finalize = move || {
            // Skip if a newer generation already started.
            if !map_preview::epoch_is_current(preview_epoch) {
                return;
            }
            let written = match &turn {
                Some((angle, pre)) => p.finalize_turned(&png_path, *angle, pre),
                None => p.finalize(&png_path),
            };
            match written {
                Ok(path) => {
                    if map_preview::record_preview_result(preview_epoch, result) {
                        println!("Map preview saved to: {}", path.display());
                        emit_map_preview_ready();
                    }
                }
                Err(e) => eprintln!("Warning: Failed to generate map preview: {e}"),
            }
        };
        if crate::progress::is_running_with_gui() && one_world.is_none() {
            std::thread::spawn(finalize);
        } else {
            finalize();
        }
    }
    bench.mark("map_preview");

    // A piece of a job is recorded by its coordinator, once it has seen the piece succeed.
    if let Some(run) = one_world.filter(|run| run.unit.is_none()) {
        let png = run.preview_path();
        let preview_path = png.is_file().then_some(png.as_path());
        crate::one_world::record_area(
            run,
            &llbbox,
            &xzbbox,
            ground.elevation_affine(),
            preview_path,
        )
        .map_err(|e| format!("The area was written but could not be recorded: {e}"))?;
        println!("One World: area #{} recorded.", run.area_id);
        if let Err(e) = crate::world_utils::touch_last_played(&run.world_dir) {
            eprintln!("Warning: Failed to update LastPlayed: {e}");
        }
    }

    if let Some(start) = generation_start {
        let gen_ms = start.elapsed().as_millis();
        eprintln!("[BENCHMARK] generation_time_ms={gen_ms}");
    }

    emit_gui_progress_update(99.5, "Finalizing world...");

    if world_format == WorldFormat::JavaAnvil && !extending {
        if let Err(e) = crate::world_utils::apply_java_world_settings(
            &output_path,
            args.gamemode,
            args.world_time,
            args.world_type,
            args.mob_spawning,
        ) {
            eprintln!("Warning: Failed to apply world settings: {e}");
        }
    }

    // After the area is recorded, so a One World's border holds all its areas. A piece leaves it
    // to the coordinator.
    if args.world_border
        && world_format == WorldFormat::JavaAnvil
        && one_world.is_none_or(|run| run.unit.is_none())
    {
        crate::one_world::apply_world_border(&output_path, &xzbbox);
    }

    // A clipped lift or an obstructed ride can leave a selection with no
    // moving parts. Decide before installing even the core of the data pack.
    let mut ride_assets = Vec::new();
    let ride_functions = ride_map
        .as_ref()
        .map(|map| map.finish(&mut ride_assets))
        .unwrap_or_default();
    extras.rides = !ride_functions.is_empty();
    if world_format == WorldFormat::JavaAnvil && extras.any() {
        // The save read the water and the pavement of every region it wrote.
        launch_ships(
            train_network.as_mut(),
            ship_plan.as_ref(),
            water_probe.as_deref(),
        );
        // Kept for its boats, it may have ended up with none.
        train_network = train_network.filter(|net| !net.is_empty());
        extras.trains = train_network.is_some();
        if let (Some(net), Some(probe)) = (walk_network.as_mut(), walk_probe.as_deref()) {
            net.finish(probe);
            println!("  Pedestrians: {} footway lanes to walk", net.lane_count());
        }
        walk_network = walk_network.filter(|net| !net.is_empty());
        extras.pedestrians = walk_network.is_some();
        let (places, settlement) = extras_places.unwrap_or_default();
        let surface = crate::datapack::disasters::Surface::finish();
        let disasters = disaster_woods.map(|wooded| {
            let plan = crate::datapack::disasters::Plan::build(
                surface.as_deref(),
                &ground,
                &xzbbox,
                args.body,
                wooded,
            );
            println!("  Disasters: {}", plan.summary());
            plan
        });
        // Every editor is done laying rails, so the record is read in place, by the trains
        // and by the crossings.
        let laid = rail_heights.as_ref().and_then(|h| h.lock().ok());
        let rail_y =
            |way: u64, x: i32, z: i32| laid.as_ref().and_then(|m| m.get(&(way, x, z)).copied());
        // Each crossing closes for the trains that turned out to run: their rails were laid.
        // A service is asked about once, however many roads cross its track.
        let crossing_functions = match (crossings.as_deref(), train_network.as_ref()) {
            (Some(plan), Some(net)) => {
                let ran: std::cell::RefCell<fnv::FnvHashMap<usize, bool>> = Default::default();
                plan.pack_functions(net, |service| {
                    *ran.borrow_mut()
                        .entry(service)
                        .or_insert_with(|| net.runs(service, rail_y))
                })
            }
            _ => Vec::new(),
        };
        extras.crossings = !crossing_functions.is_empty();
        // The boats are on the train network by now.
        let mut vehicle_pack = crate::vehicle_models::java_pack(
            &pack_looks(
                car_network.as_deref(),
                train_network.as_ref(),
                extras.traffic_lights,
                crossings.as_deref(),
                extras.police,
            ),
            &parked_looks(car_network.as_deref()),
        );
        if extras.police {
            vehicle_pack.extend(crate::element_processing::police::sound_files());
        }
        vehicle_pack.extend(ride_assets);
        // Where a caught player is brought when the map has no police station or town hall.
        let chase = extras
            .police
            .then(|| crate::element_processing::cars::Chase {
                on_map: police_refuges,
                spawn: Some(
                    options
                        .spawn_point
                        .or_else(|| crate::map_item::read_spawn_xz(&output_path))
                        .unwrap_or_else(|| xzbbox.default_spawn()),
                )
                .map(|(x, z)| (f64::from(x), f64::from(z))),
            });
        let legacy = (!java_version.item_models()).then(|| {
            let mut numbers = crate::java_version::model_numbers();
            let car_numbers = car_network
                .as_ref()
                .map(|net| net.model_numbers_storage(&mut |id| numbers.number(id)));
            crate::datapack::Legacy {
                version: java_version,
                numbers,
                car_numbers,
            }
        });
        let ctx = crate::datapack::PackContext {
            extras,
            area: extras_area_name(&output_path, args, llbbox, settlement),
            body: args.body,
            destinations: crate::datapack::PackContext::destinations_from(
                &places,
                options
                    .spawn_point
                    .or_else(|| crate::map_item::read_spawn_xz(&output_path))
                    .map(|(x, z)| {
                        let rel = crate::coordinate_system::cartesian::XZPoint::new(
                            x - xzbbox.min_x(),
                            z - xzbbox.min_z(),
                        );
                        (x, z, Some(ground.level(rel)))
                    }),
            ),
            places,
            credits: crate::datapack::Credits::from_args(args),
            red_amber: matches!(
                sign_region,
                crate::decals::region::SignRegion::Germanic
                    | crate::decals::region::SignRegion::UkIreland
            ),
            car_functions: car_network
                .as_ref()
                .map(|net| {
                    let mut functions = net.look_functions(extras.pedestrians);
                    functions.extend(net.body_functions());
                    functions.push(net.kind_function());
                    functions.push(net.seat_function());
                    functions.extend(net.driving_files(chase.as_ref()));
                    functions.push((
                        "data/arnis/function/cars/network.mcfunction".to_string(),
                        net.storage_function(),
                    ));
                    functions
                })
                .unwrap_or_default(),
            walk_functions: walk_network
                .as_ref()
                .map(|net| net.pack_functions())
                .unwrap_or_default(),
            train_functions: train_network
                .as_ref()
                .map(|net| net.pack_functions(rail_y))
                .unwrap_or_default(),
            crossing_functions,
            ride_functions,
            disasters,
            vehicle_pack,
            legacy,
        };
        match crate::datapack::install(&output_path, &ctx) {
            Ok(()) => println!("Installed the {} data pack.", crate::datapack::PACK_NAME),
            Err(e) => eprintln!("Warning: Failed to install the extras data pack: {e}"),
        }
    }

    // An extended One World moves the spawn only to a marker inside this area.
    if extending {
        if let Some((sx, sz)) = options.spawn_point.filter(|&(x, z)| {
            xzbbox.contains(&crate::coordinate_system::cartesian::XZPoint::new(x, z))
        }) {
            let rel = crate::coordinate_system::cartesian::XZPoint::new(
                sx - xzbbox.min_x(),
                sz - xzbbox.min_z(),
            );
            let sy = ground.level(rel) + 3;
            match crate::world_utils::set_spawn_in_level_dat(&output_path, sx, sy, sz) {
                Ok(()) => println!("Spawn point moved to {sx}, {sy}, {sz}."),
                Err(e) => eprintln!("Warning: Failed to move the spawn point: {e}"),
            }
        }
    }

    // Update player spawn Y coordinate based on terrain height after generation
    #[cfg(feature = "gui")]
    if world_format == WorldFormat::JavaAnvil && !extending {
        use crate::gui::update_player_spawn_y_after_generation;

        // Always update spawn Y since we now always set a spawn point (user-selected or default).
        // Use output_path (the actual "Arnis World N" folder holding level.dat), not args.path —
        // for CLI runs args.path is the parent --output-dir, so level.dat sits one level deeper.
        // `xzbbox` is post-rotation, which is what `ground` is indexed against.
        if let Err(e) =
            update_player_spawn_y_after_generation(&output_path, &xzbbox, ground.as_ref())
        {
            let warning_msg = format!("Failed to update spawn point Y coordinate: {}", e);
            eprintln!("Warning: {}", warning_msg);
            #[cfg(feature = "gui")]
            send_log(LogLevel::Warning, &warning_msg);
        }
    }

    if reveals_on_its_own(&output_path, world_format) {
        if let Some(path_str) = output_path.to_str() {
            emit_show_in_folder(path_str);
        }
    }

    Ok(output_path)
}

/// Whether a finished run shows its world in the file manager by itself: a Bedrock .mcworld,
/// and a Java world saved to the Desktop, where the GUI falls back when .minecraft/saves is
/// missing and the user would not know to look.
pub fn reveals_on_its_own(output_path: &std::path::Path, world_format: WorldFormat) -> bool {
    match world_format {
        WorldFormat::BedrockMcWorld => true,
        WorldFormat::JavaAnvil => {
            dirs::desktop_dir().is_some_and(|desktop| output_path.starts_with(desktop))
        }
        _ => false,
    }
}

/// Every look the cars, the train network (with the boats on it, once launched) and the
/// signal heads can show on Java: what the resource pack draws and the atlas makes room
/// for.
fn pack_looks(
    cars: Option<&crate::element_processing::cars::CarNetwork>,
    trains: Option<&crate::element_processing::trains::TrainNetwork>,
    signals: bool,
    crossings: Option<&crate::element_processing::level_crossings::CrossingPlan>,
    police: bool,
) -> Vec<crate::vehicle_models::Look> {
    let police = police
        .then(crate::element_processing::police::looks)
        .unwrap_or_default();
    cars.iter()
        .flat_map(|net| net.java_looks())
        .chain(trains.iter().flat_map(|net| net.java_looks()))
        .chain(
            signals
                .then(crate::element_processing::traffic_lights::signal_looks)
                .into_iter()
                .flatten(),
        )
        .chain(crossings.iter().flat_map(|plan| plan.looks()))
        .chain(police)
        .collect()
}

/// Every look a parked car can have, when parked cars are models.
fn parked_looks(
    net: Option<&crate::element_processing::cars::CarNetwork>,
) -> Vec<crate::vehicle_models::Look> {
    net.map_or_else(Vec::new, |cars| cars.parked_looks())
}

/// Puts the boats on the routes whose water turned out to carry them.
fn launch_ships(
    trains: Option<&mut crate::element_processing::trains::TrainNetwork>,
    plan: Option<&crate::element_processing::ships::ShipPlan>,
    probe: Option<&crate::water_probe::WaterProbe>,
) {
    let (Some(trains), Some(plan), Some(probe)) = (trains, plan, probe) else {
        return;
    };
    trains.add_ships(plan.finish(probe));
    let boats = trains.ship_count();
    if boats > 0 {
        println!("  Moving vehicles: {boats} ferries, ships and boats on the water");
    }
}

/// The area's name for titles and dialogs: the one the GUI already put in the world's
/// name, else the reverse-geocoded place, else the most important settlement mapped in it.
fn extras_area_name(
    world: &std::path::Path,
    args: &Args,
    llbbox: LLBBox,
    settlement: Option<String>,
) -> String {
    if !args.body.is_earth() {
        return args.body.display_name().to_string();
    }
    if let Some(named) = crate::world_utils::level_name(world)
        .and_then(|n| n.split_once(": ").map(|(_, area)| area.trim().to_string()))
        .filter(|a| !a.is_empty())
    {
        return named;
    }
    let (lat, lng) = (
        (llbbox.min().lat() + llbbox.max().lat()) / 2.0,
        (llbbox.min().lng() + llbbox.max().lng()) / 2.0,
    );
    crate::retrieve_data::fetch_area_name(lat, lng)
        .ok()
        .flatten()
        .or(settlement)
        .unwrap_or_else(|| "this area".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::osm_parser::ProcessedMember;

    /// What a finished run opens by itself, so the GUI's "Open Folder When Done" does not
    /// open the same world a second time.
    #[test]
    fn runs_reveal_mcworlds_and_desktop_java_worlds_only() {
        let saves = std::path::Path::new("/nowhere/.minecraft/saves/Arnis World 1");
        assert!(reveals_on_its_own(
            std::path::Path::new("/nowhere/Arnis World 1.mcworld"),
            WorldFormat::BedrockMcWorld
        ));
        assert!(!reveals_on_its_own(saves, WorldFormat::JavaAnvil));
        assert!(!reveals_on_its_own(saves, WorldFormat::LuantiWorld));
        assert!(!reveals_on_its_own(saves, WorldFormat::HytaleWorld));
        if let Some(desktop) = dirs::desktop_dir() {
            let world = desktop.join("Arnis World 1");
            assert!(reveals_on_its_own(&world, WorldFormat::JavaAnvil));
            assert!(!reveals_on_its_own(&world, WorldFormat::LuantiWorld));
        }
    }

    #[test]
    fn tile_threads_capped_by_free_ram() {
        let per_tile = crate::world_editor::per_region_estimate_mb(false) * 2;
        // Unknown memory or plenty of headroom keeps the pool size.
        assert_eq!(tile_processing_threads(16, 0, false), 16);
        assert_eq!(tile_processing_threads(16, 64_000, false), 16);
        // Tight memory caps it, but never below one worker.
        assert_eq!(tile_processing_threads(16, per_tile * 5 * 4, false), 4);
        assert_eq!(tile_processing_threads(16, 1, false), 1);
        assert_eq!(tile_processing_threads(0, 64_000, false), 1);
    }

    fn square(id: u64, size: i32, tags: &[(&str, &str)]) -> ProcessedWay {
        let corners = [(0, 0), (size, 0), (size, size), (0, size)];
        ProcessedWay {
            id,
            nodes: corners
                .iter()
                .map(|&(x, z)| ProcessedNode {
                    id: 0,
                    tags: Default::default(),
                    x,
                    z,
                })
                .collect(),
            tags: tags
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
        }
    }

    fn way(id: u64, size: i32, tags: &[(&str, &str)]) -> ProcessedElement {
        ProcessedElement::Way(square(id, size, tags))
    }

    fn relation(id: u64, size: i32, tags: &[(&str, &str)]) -> ProcessedElement {
        ProcessedElement::Relation(ProcessedRelation {
            id,
            tags: tags
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
            members: vec![ProcessedMember {
                role: ProcessedMemberRole::Outer,
                way: Arc::new(square(id + 1000, size, &[])),
            }],
        })
    }

    fn building(id: u64) -> ProcessedElement {
        way(id, 10, &[("building", "yes")])
    }

    /// Releases tiles in order and reports, after each, which of `watch` are still cached.
    fn release_in_order(
        elements: &[ProcessedElement],
        assignments: &[Vec<usize>],
        part_groups: &PartGroups,
        group_members: &FnvHashMap<u64, Vec<u64>>,
        watch: &[u64],
    ) -> Vec<Vec<bool>> {
        let cache = FloodFillCache::precompute(elements, None);
        let (tile_ids, readers) =
            tile_fill_readers(assignments, elements, part_groups, group_members, |id| {
                cache.contains(id)
            });
        (0..assignments.len())
            .map(|t| {
                release_tile_fills(&tile_ids[t], &readers, &cache);
                watch
                    .iter()
                    .map(|&id| cache.get_cached(id).is_some())
                    .collect()
            })
            .collect()
    }

    #[test]
    fn fill_shared_by_tiles_survives_until_last_tile() {
        let elements = vec![building(1), building(2)];
        let states = release_in_order(
            &elements,
            &[vec![0, 1], vec![0], vec![]],
            &PartGroups::new(),
            &FnvHashMap::default(),
            &[1, 2],
        );
        assert_eq!(
            states,
            vec![vec![true, false], vec![false, false], vec![false, false]]
        );
    }

    #[test]
    fn relation_member_fill_counts_the_relation_tile() {
        // Way 1001 is both its own element and the relation's outer member.
        let mut member = building(1001);
        let rel = relation(1, 10, &[("type", "multipolygon"), ("landuse", "grass")]);
        if let (ProcessedElement::Way(w), ProcessedElement::Relation(r)) = (&mut member, &rel) {
            w.nodes = r.members[0].way.nodes.clone();
        }
        let elements = vec![member, rel];
        let states = release_in_order(
            &elements,
            &[vec![0], vec![1]],
            &PartGroups::new(),
            &FnvHashMap::default(),
            &[1001],
        );
        assert_eq!(states, vec![vec![true], vec![false]]);
    }

    #[test]
    fn part_sibling_fill_waits_for_every_sibling_tile() {
        // Parts 10 and 11 of one building in different tiles each read the other's fill.
        let seed = 77u64;
        let part_groups: PartGroups = [(10, seed), (11, seed)].into_iter().collect();
        let mut group_members: FnvHashMap<u64, Vec<u64>> = FnvHashMap::default();
        group_members.insert(crate::osm_parser::group_key(seed), vec![10, 11]);
        let elements = vec![building(10), building(11)];
        let states = release_in_order(
            &elements,
            &[vec![0], vec![1]],
            &part_groups,
            &group_members,
            &[10, 11],
        );
        assert_eq!(states, vec![vec![true, true], vec![false, false]]);
    }

    fn ids(elements: &[ProcessedElement]) -> Vec<u64> {
        elements.iter().map(|e| e.id()).collect()
    }

    #[test]
    fn ring_area_of_square_is_side_squared() {
        assert_eq!(ring_area(&square(1, 10, &[]).nodes), 100.0);
    }

    #[test]
    fn ring_area_is_orientation_independent() {
        let mut w = square(1, 10, &[]);
        w.nodes.reverse();
        assert_eq!(ring_area(&w.nodes), 100.0);
    }

    #[test]
    fn degenerate_ring_has_zero_area() {
        let mut w = square(1, 10, &[]);
        w.nodes.truncate(2);
        assert_eq!(ring_area(&w.nodes), 0.0);
    }

    #[test]
    fn buildings_and_highways_are_not_ground_fill() {
        assert!(ground_fill_area(&way(1, 10, &[("building", "yes")])).is_none());
        assert!(ground_fill_area(&way(2, 10, &[("highway", "pedestrian")])).is_none());
        assert!(
            ground_fill_area(&way(3, 10, &[("landuse", "grass"), ("building", "yes")])).is_none()
        );
    }

    #[test]
    fn amenity_shadows_leisure_but_not_landuse_or_natural() {
        // Dispatch checks landuse and natural before amenity, and leisure after it.
        assert!(
            ground_fill_area(&way(1, 10, &[("leisure", "park"), ("amenity", "parking")])).is_none()
        );
        assert!(
            ground_fill_area(&way(2, 10, &[("landuse", "grass"), ("amenity", "parking")]))
                .is_some()
        );
        assert!(
            ground_fill_area(&way(3, 10, &[("natural", "scrub"), ("amenity", "parking")]))
                .is_some()
        );
        // natural + amenity=fountain falls through to the fountain handler.
        assert!(ground_fill_area(&way(
            4,
            10,
            &[("natural", "water"), ("amenity", "fountain")]
        ))
        .is_none());
    }

    #[test]
    fn water_relations_are_excluded() {
        assert!(ground_fill_area(&relation(1, 10, &[("natural", "water")])).is_none());
        assert!(ground_fill_area(&relation(2, 10, &[("water", "lake")])).is_none());
        assert!(ground_fill_area(&relation(3, 10, &[("natural", "wood")])).is_some());
        // Only leisure=park relations reach a ground-fill handler.
        assert!(ground_fill_area(&relation(4, 10, &[("leisure", "garden")])).is_none());
        assert!(ground_fill_area(&relation(5, 10, &[("leisure", "park")])).is_some());
    }

    #[test]
    fn landuse_values_that_paint_nothing_are_excluded() {
        // generate_landuse returns early for these, and they are usually the largest polygons.
        assert!(ground_fill_area(&way(1, 10, &[("landuse", "residential")])).is_none());
        assert!(ground_fill_area(&way(2, 10, &[("landuse", "commercial")])).is_none());
        assert!(ground_fill_area(&relation(3, 10, &[("landuse", "residential")])).is_none());
        assert!(ground_fill_area(&way(4, 10, &[("landuse", "grass")])).is_some());
    }

    #[test]
    fn no_op_landuse_does_not_displace_real_areas() {
        // The residential polygon is the largest, but must not take the last area slot.
        let mut elements = vec![
            way(1, 100, &[("leisure", "park")]),
            way(2, 500, &[("landuse", "residential")]),
            way(3, 10, &[("leisure", "pitch")]),
        ];
        sort_ground_fill_areas(&mut elements);
        assert_eq!(ids(&elements), vec![3, 2, 1]);
    }

    #[test]
    fn degenerate_area_is_not_treated_as_smallest() {
        let mut w = square(1, 10, &[("landuse", "grass")]);
        w.nodes.truncate(2);
        assert!(ground_fill_area(&ProcessedElement::Way(w)).is_none());
    }

    #[test]
    fn smaller_area_renders_before_larger_one() {
        let mut elements = vec![
            way(1, 100, &[("landuse", "forest")]),
            way(2, 10, &[("leisure", "park")]),
        ];
        sort_ground_fill_areas(&mut elements);
        assert_eq!(ids(&elements), vec![2, 1]);
    }

    #[test]
    fn a_square_yields_to_the_lawns_inside_it() {
        // Parse order puts the older square first; the lawn must still claim its ground.
        let mut elements = vec![
            way(1, 60, &[("place", "square")]),
            way(2, 10, &[("landuse", "grass")]),
        ];
        sort_ground_fill_areas(&mut elements);
        assert_eq!(ids(&elements), vec![2, 1]);
        assert!(ground_fill_area(&way(3, 10, &[("place", "neighbourhood")])).is_none());
    }

    #[test]
    fn tree_rows_are_not_ground_fill() {
        assert!(ground_fill_area(&way(1, 10, &[("natural", "tree_row")])).is_none());
    }

    #[test]
    fn non_area_elements_keep_their_slots() {
        let mut elements = vec![
            way(1, 10, &[("leisure", "park")]),
            way(2, 50, &[("building", "yes")]),
            way(3, 100, &[("landuse", "forest")]),
            way(4, 50, &[("highway", "residential")]),
            way(5, 30, &[("natural", "wood")]),
        ];
        sort_ground_fill_areas(&mut elements);
        // Slots 0, 2, 4 held areas; 1 and 3 must not move.
        assert_eq!(ids(&elements), vec![1, 2, 5, 4, 3]);
    }

    #[test]
    fn relations_participate_in_the_ordering() {
        // A small relation must go ahead of a big way even though relations parse last.
        let mut elements = vec![
            way(1, 100, &[("landuse", "forest")]),
            relation(2, 10, &[("landuse", "meadow")]),
        ];
        sort_ground_fill_areas(&mut elements);
        assert_eq!(ids(&elements), vec![2, 1]);
    }

    #[test]
    fn a_ring_relation_sorts_by_the_land_between_its_rings() {
        // A railway corridor round a park covers a thin ring, not the whole park.
        let mut ring = relation(2, 100, &[("landuse", "railway")]);
        if let ProcessedElement::Relation(rel) = &mut ring {
            rel.members.push(ProcessedMember {
                role: ProcessedMemberRole::Inner,
                way: Arc::new(square(3000, 95, &[])),
            });
        }
        let mut elements = vec![way(1, 40, &[("landuse", "grass")]), ring];
        sort_ground_fill_areas(&mut elements);
        assert_eq!(ids(&elements), vec![2, 1]);
    }

    #[test]
    fn equal_areas_break_ties_by_id() {
        let mut elements = vec![
            way(9, 10, &[("landuse", "grass")]),
            way(4, 10, &[("landuse", "meadow")]),
        ];
        sort_ground_fill_areas(&mut elements);
        assert_eq!(ids(&elements), vec![4, 9]);
    }

    #[test]
    fn sorting_is_idempotent() {
        let mut elements = vec![
            way(1, 10, &[("leisure", "park")]),
            way(2, 100, &[("landuse", "residential")]),
            way(3, 30, &[("natural", "wood")]),
        ];
        sort_ground_fill_areas(&mut elements);
        let once = ids(&elements);
        sort_ground_fill_areas(&mut elements);
        assert_eq!(ids(&elements), once);
    }
}
