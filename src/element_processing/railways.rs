use crate::block_definitions::*;
use crate::bresenham::bresenham_line;
use crate::coordinate_system::cartesian::{XZBBox, XZPoint};
use crate::element_processing::bridge_styles::{
    decorate_rail_bridge_above_deck, place_arch_below_deck, place_pier_bent, place_pillar,
    resolve_bridge_style_with_outline, BridgeOutlineIndex, BridgePathSample, BridgeStyle,
};
use crate::element_processing::bridges::{
    BridgeStructureMap, BridgeSurfaceMap, RailDeck, ARCH_MIN_CLEARANCE,
};
use crate::element_processing::connected_blocks::{
    cross_cells, four_connected_line, place_connected, stair_steps,
};
use crate::element_processing::highways::{
    beyond_portal, faces_near, secure_paving, step_towards, PortalFace, TunnelLight,
};
pub use crate::element_processing::rail_track::RailJoins;
use crate::element_processing::rail_track::{
    rail_profile, rail_shapes, straight_cells, track_cells, TrackEnd, TrackLevel, TunnelBore,
};
use crate::element_processing::tunnel_grade::{
    chains, grade_line, pin_area_edges, planning_order, portal_cuttings, Beside, Bore, CUTTING_GAP,
};
use crate::floodfill_cache::CoordinateBitmap;
use crate::osm_parser::{ProcessedElement, ProcessedWay};
use crate::world_editor::WorldEditor;
use fnv::{FnvHashMap, FnvHashSet};
use std::collections::{HashMap, HashSet};

const CATENARY_MAST_INTERVAL: usize = 16;
const CATENARY_MAST_OFFSET: i32 = 3;
const CATENARY_WIRE_HEIGHT: i32 = 6;

/// Vertical offset in blocks from the terrain surface to the tunnel ceiling.
const RAIL_TUNNEL_DEPTH: i32 = 3;
/// Surface to the floor of a rail tunnel.
pub(crate) const RAIL_TUNNEL_FLOOR_DEPTH: i32 = RAIL_TUNNEL_DEPTH + INTERIOR_HEIGHT + 1;

pub(crate) const RAIL_BRIDGE_FLAT_CLEARANCE: i32 = 4;
pub(crate) const RAIL_BRIDGE_DIP_THRESHOLD: i32 = 4;
const RAIL_BRIDGE_RAMP_MIN: usize = 8;
const RAIL_BRIDGE_RAMP_MAX: usize = 30;
const RAIL_BRIDGE_RAMP_FRACTION: f32 = 0.25;
/// Half width of a rail deck: ballast beside the track, then the curb.
pub(crate) const RAIL_DECK_HALF_WIDTH: i32 = 2;
/// Widest gap between side-by-side rail decks that gets decked over.
pub(crate) const RAIL_DECK_GAP_FILL: i32 = 4;
/// Deck rows above the terrain up to which a rail deck rests on solid masonry.
const RAIL_ABUTMENT_MAX_HEIGHT: i32 = 3;
/// Height step between neighbouring rail decks still joined without a railing.
const RAIL_DECK_MAX_STEP: i32 = 2;

const RAIL_TRACK_TYPES: &[&str] = &[
    "rail",
    "light_rail",
    "subway",
    "tram",
    "narrow_gauge",
    "monorail",
    "funicular",
    "miniature",
    "preserved",
    "disused",
];

/// Half-width of the outer stone shell (total footprint = 2 * WALL_RADIUS + 1 = 5).
const WALL_RADIUS: i32 = 2;

/// Half-width of the interior air space (total air width = 2 * AIR_RADIUS + 1 = 3).
const AIR_RADIUS: i32 = 1;

/// Number of interior Y-levels (rail + 3 air = 4 blocks for minecart clearance).
const INTERIOR_HEIGHT: i32 = 4;

/// Interval in centerline points between ceiling lights.
const LIGHT_INTERVAL: usize = 8;

/// Rail-tunnel centerline point, its floor Y and whether it carries a ceiling lantern.
pub type RailTunnelPoint = (i32, i32, i32, bool);

/// Leaves a rail goes through, where a tree hangs over the track.
const RAIL_CLEARS: &[Block] = &[
    OAK_LEAVES,
    BIRCH_LEAVES,
    SPRUCE_LEAVES,
    DARK_OAK_LEAVES,
    JUNGLE_LEAVES,
    ACACIA_LEAVES,
    CHERRY_LEAVES,
    MANGROVE_LEAVES,
    AZALEA_LEAVES,
    FLOWERING_AZALEA_LEAVES,
];

/// What a rail profile pays for each change of level, against a block of cut or fill.
const RAIL_STEP_COST: f64 = 2.5;
/// How far a rail bed may leave the ground to keep its slopes on straight track.
const RAIL_BED_REACH: i32 = 10;
/// What a rail pays per cell it sits a block into or onto a road, against a block of cut.
const ROAD_SHIFT_COST: f64 = 4.0;
/// Cells the steepest tunnel ramp runs for each block it drops from a portal.
const TUNNEL_RAMP_RUN: i32 = 4;
// The terrain fit leaves `BORE_ROOM` between the deepest bed and the lowest a bed can lie,
// which is the lowest a floor can lie, `RAIL_TUNNEL_DEPTH + INTERIOR_HEIGHT + 1` under it.
const _: () = assert!(RAIL_TUNNEL_DEPTH + INTERIOR_HEIGHT < crate::water_depth::BORE_ROOM);

/// Deterministic spatial hash for tunnel wall/ceiling block variety.
/// Returns CRACKED_STONE_BRICKS (~15%), MOSSY_STONE_BRICKS (~3%),
/// or STONE_BRICKS (~82%).
fn rail_tunnel_shell_block(x: i32, y: i32, z: i32) -> Block {
    let h = (x as u32)
        .wrapping_mul(73856093)
        .wrapping_add((y as u32).wrapping_mul(19349663))
        .wrapping_add((z as u32).wrapping_mul(83492791));
    let v = h % 100;
    if v < 15 {
        CRACKED_STONE_BRICKS
    } else if v < 18 {
        MOSSY_STONE_BRICKS
    } else {
        STONE_BRICKS
    }
}

#[allow(clippy::too_many_arguments)]
pub fn generate_railways(
    editor: &mut WorldEditor,
    element: &ProcessedWay,
    rail_tunnel_points: &mut Vec<RailTunnelPoint>,
    bridge_outlines: &BridgeOutlineIndex,
    bridge_structures: &BridgeStructureMap,
    bridge_surface: &BridgeSurfaceMap,
    road_mask: &CoordinateBitmap,
    building_footprints: &CoordinateBitmap,
    rail_mask: &CoordinateBitmap,
    rail_joins: &RailJoins,
) {
    let Some(level) = level_in(element, rail_joins) else {
        return;
    };
    if level == TrackLevel::Tunnel {
        generate_rail_tunnel_shell(editor, element, rail_tunnel_points, rail_joins);
        return;
    }

    // A tunnel laid at grade for want of room is neither a bridge nor wired.
    let surfaced = track_level(element) == Some(TrackLevel::Tunnel);
    if is_rail_bridge(element) && !surfaced {
        generate_rail_bridge(
            editor,
            element,
            bridge_outlines,
            bridge_structures,
            bridge_surface,
            rail_joins,
        );
    } else {
        generate_at_grade_rail(editor, element, rail_joins, bridge_structures);
        if catenary_wanted(element) && !surfaced {
            let points = build_smoothed_centerline(element);
            if points.len() >= 2 {
                generate_catenary(editor, &points, road_mask, building_footprints, rail_mask);
            }
        }
    }
}

#[cfg(test)]
fn renders_as_rail_tunnel(way: &ProcessedWay) -> bool {
    let Some(railway_type) = way.tags.get("railway").map(String::as_str) else {
        return false;
    };
    if way.nodes.len() < 2
        || !RAIL_TRACK_TYPES.contains(&railway_type)
        || way.tags.get("area").map(String::as_str) == Some("yes")
    {
        return false;
    }
    wants_rail_tunnel(way)
}

fn wants_rail_tunnel(way: &ProcessedWay) -> bool {
    way.tags.get("tunnel").map(String::as_str) == Some("yes")
        || (subway_under_ground(&way.tags) && !is_rail_bridge(way))
}

/// Whether the tags of a track make it a subway under the ground. One with no word on it
/// lies in the open like any railway: the map marks its tunnels.
pub(crate) fn subway_under_ground(tags: &HashMap<String, String>) -> bool {
    let tag = |k: &str| tags.get(k).map(String::as_str);
    (tag("railway") == Some("subway") || tag("subway") == Some("yes"))
        && tag("tunnel") != Some("no")
        && mapped_under_ground(tags)
}

fn is_rail_bridge(way: &ProcessedWay) -> bool {
    if way.tags.get("indoor").map(|v| v.as_str()) == Some("yes") {
        return false;
    }
    way.tags
        .get("bridge")
        .map(|v| v.as_str())
        .is_some_and(|v| v != "no")
}

/// Whether a way lays track, and whether in a tunnel or on the surface.
pub(crate) fn track_level(way: &ProcessedWay) -> Option<TrackLevel> {
    let railway = way.tags.get("railway")?.as_str();
    if way.nodes.len() < 2
        || !RAIL_TRACK_TYPES.contains(&railway)
        || way.tags.get("area").map(String::as_str) == Some("yes")
    {
        return None;
    }
    Some(if wants_rail_tunnel(way) {
        TrackLevel::Tunnel
    } else {
        TrackLevel::Surface
    })
}

/// Whether a bore of `way` gets its roof under the ground anywhere along it.
fn rail_bore_fits(editor: &WorldEditor, way: &ProcessedWay) -> bool {
    let roof = crate::world_editor::min_y() + 1 + INTERIOR_HEIGHT + 1;
    // Raw terrain, which every tile reads alike.
    let terrain = |x: i32, z: i32| {
        editor
            .terrain_level(x, z)
            .unwrap_or_else(|| editor.get_ground_level(x, z))
    };
    track_cells(way).0.iter().any(|&(x, z)| {
        (-WALL_RADIUS..=WALL_RADIUS)
            .flat_map(|dx| (-WALL_RADIUS..=WALL_RADIUS).map(move |dz| (dx, dz)))
            .all(|(dx, dz)| terrain(x + dx, z + dz) > roof)
    })
}

/// Whether the tags put a track under the ground and not in a cutting or on an embankment.
fn mapped_under_ground(tags: &HashMap<String, String>) -> bool {
    let tag = |k: &str| tags.get(k).map(String::as_str);
    let open = ["cutting", "embankment"]
        .iter()
        .any(|k| tag(k).is_some_and(|v| v != "no"));
    !open
        && (tag("tunnel") == Some("yes")
            || tag("location") == Some("underground")
            || crate::element_processing::stations::depth_key(tags).is_some_and(|d| d < 0))
}

/// Longest run of tunnel taken for an underpass when it cannot be bored, in metres.
const UNDERPASS_MAX_M: f64 = 256.0;

/// Sets of ways joined at a node, as lists of indices into `nodes`.
fn joined_at_nodes(nodes: &[Vec<u64>]) -> Vec<Vec<usize>> {
    fn find(parent: &mut [usize], mut i: usize) -> usize {
        while parent[i] != i {
            parent[i] = parent[parent[i]];
            i = parent[i];
        }
        i
    }
    let mut parent: Vec<usize> = (0..nodes.len()).collect();
    let mut first: FnvHashMap<u64, usize> = FnvHashMap::default();
    for (i, ids) in nodes.iter().enumerate() {
        for id in ids {
            let j = *first.entry(*id).or_insert(i);
            let (a, b) = (find(&mut parent, i), find(&mut parent, j));
            parent[a.max(b)] = a.min(b);
        }
    }
    let mut sets: FnvHashMap<usize, Vec<usize>> = FnvHashMap::default();
    for i in 0..nodes.len() {
        sets.entry(find(&mut parent, i)).or_default().push(i);
    }
    let mut sets: Vec<Vec<usize>> = sets.into_values().collect();
    sets.sort_unstable();
    sets
}

/// What every track way lays: its mapped level, but for tunnel runs with no room to be bored.
pub fn laid_levels(
    elements: &[ProcessedElement],
    editor: &WorldEditor,
    area: &XZBBox,
    scale: f64,
) -> FnvHashMap<u64, TrackLevel> {
    let mut laid: FnvHashMap<u64, TrackLevel> = FnvHashMap::default();
    let mut tunnels: Vec<&ProcessedWay> = Vec::new();
    let mut open_nodes: FnvHashSet<u64> = FnvHashSet::default();
    for element in elements {
        let ProcessedElement::Way(way) = element else {
            continue;
        };
        match track_level(way) {
            Some(TrackLevel::Tunnel) => tunnels.push(way),
            Some(TrackLevel::Surface) => {
                laid.insert(way.id, TrackLevel::Surface);
                open_nodes.extend(way.nodes.iter().map(|n| n.id));
            }
            None => {}
        }
    }
    let node_ids = |ways: &[&ProcessedWay]| -> Vec<Vec<u64>> {
        ways.iter()
            .map(|w| w.nodes.iter().map(|n| n.id).collect())
            .collect()
    };
    let mut cramped: Vec<&ProcessedWay> = Vec::new();
    for run in joined_at_nodes(&node_ids(&tunnels)) {
        if run.iter().any(|&i| rail_bore_fits(editor, tunnels[i])) {
            laid.extend(run.iter().map(|&i| (tunnels[i].id, TrackLevel::Tunnel)));
            continue;
        }
        for way in run.into_iter().map(|i| tunnels[i]) {
            if mapped_under_ground(&way.tags) {
                cramped.push(way);
            } else {
                laid.insert(way.id, TrackLevel::Surface);
                open_nodes.extend(way.nodes.iter().map(|n| n.id));
            }
        }
    }
    for run in joined_at_nodes(&node_ids(&cramped)) {
        let ways: Vec<&ProcessedWay> = run.into_iter().map(|i| cramped[i]).collect();
        let mut uses: FnvHashMap<u64, usize> = FnvHashMap::default();
        for id in ways.iter().flat_map(|w| w.nodes.iter().map(|n| n.id)) {
            *uses.entry(id).or_default() += 1;
        }
        let ends: Vec<u64> = ways
            .iter()
            .flat_map(|w| [w.nodes[0].id, w.nodes[w.nodes.len() - 1].id])
            .filter(|id| uses[id] == 1)
            .collect();
        let cells: FnvHashSet<(i32, i32)> = ways.iter().flat_map(|w| track_cells(w).0).collect();
        // Whole inside the area's own box, so the area next door, which sees it cut, agrees.
        let underpass = ends.len() >= 2
            && ends.iter().all(|id| open_nodes.contains(id))
            && cells.len() as f64 <= UNDERPASS_MAX_M * scale
            && cells
                .iter()
                .all(|&(x, z)| area.contains(&XZPoint::new(x, z)));
        if underpass {
            laid.extend(ways.iter().map(|w| (w.id, TrackLevel::Surface)));
        }
    }
    laid
}

/// What a way lays here: by its tags until the area's tracks are worked out.
pub(crate) fn level_in(way: &ProcessedWay, joins: &RailJoins) -> Option<TrackLevel> {
    joins.laid(way.id).unwrap_or_else(|| track_level(way))
}

/// Track laid on the ground.
pub(crate) fn is_at_grade_track(way: &ProcessedWay) -> bool {
    let Some(railway_type) = way.tags.get("railway").map(String::as_str) else {
        return false;
    };
    way.nodes.len() >= 2
        && RAIL_TRACK_TYPES.contains(&railway_type)
        && way.tags.get("area").map(String::as_str) != Some("yes")
        && !is_rail_bridge(way)
        && !wants_rail_tunnel(way)
}

/// Track `generate_railways` lays on the ground here, with the tunnels that are laid open.
pub(crate) fn lies_on_ground(way: &ProcessedWay, joins: &RailJoins) -> bool {
    level_in(way, joins) == Some(TrackLevel::Surface)
        && (!is_rail_bridge(way) || track_level(way) == Some(TrackLevel::Tunnel))
}

// Mirrors generate_railways' dispatch so the internal-endpoint set only counts rendered bridges.
pub(crate) fn renders_as_rail_bridge(way: &ProcessedWay) -> bool {
    let Some(railway_type) = way.tags.get("railway") else {
        return false;
    };
    if way.nodes.len() < 2 || !is_rail_bridge(way) || wants_rail_tunnel(way) {
        return false;
    }
    if [
        "proposed",
        "abandoned",
        "construction",
        "razed",
        "turntable",
    ]
    .contains(&railway_type.as_str())
    {
        return false;
    }
    true
}

/// Endpoints shared by 2+ rail-bridge ways, where a way runs on without a ramp.
pub(crate) fn rail_bridge_internal_endpoints(ways: &[&ProcessedWay]) -> HashSet<(i32, i32)> {
    let mut counts: HashMap<(i32, i32), u32> = HashMap::new();
    for w in ways {
        let s = &w.nodes[0];
        let e = &w.nodes[w.nodes.len() - 1];
        *counts.entry((s.x, s.z)).or_default() += 1;
        if (e.x, e.z) != (s.x, s.z) {
            *counts.entry((e.x, e.z)).or_default() += 1;
        }
    }
    counts
        .into_iter()
        .filter_map(|(k, c)| (c > 1).then_some(k))
        .collect()
}

fn generate_at_grade_rail(
    editor: &mut WorldEditor,
    element: &ProcessedWay,
    rail_joins: &RailJoins,
    bridge_structures: &BridgeStructureMap,
) {
    let cells = track_cells(element).0;
    let n = cells.len();
    if n == 0 {
        return;
    }
    let ends = rail_joins.ends(element.id);
    let ground: Vec<i32> = cells
        .iter()
        .map(|&(x, z)| editor.get_ground_level(x, z))
        .collect();
    // What already holds each cell at a height: a road the rail lies on, or another track
    // or a block it has to keep to.
    let held: Vec<Held> = cells
        .iter()
        .zip(&ground)
        .map(|(&(x, z), &g)| {
            let rail_at = |y: i32| {
                editor
                    .get_block_absolute(x, y, z)
                    .is_some_and(is_rail_block)
            };
            match editor.surface_override(x, z) {
                // Another track lies on this cell, on its surface or sunk into a road.
                Some(r) if rail_at(r + 1) => Held::Fixed(r),
                Some(r) if rail_at(r) => Held::Fixed(r - 1),
                Some(r) => Held::Road(r),
                None if editor.get_block_absolute(x, g, z).is_some() => Held::Fixed(g),
                None => Held::Free,
            }
        })
        .collect();
    let mut pins: Vec<Option<i32>> = vec![None; n];
    for (e, end) in ends.iter().enumerate() {
        let level = end
            .into
            .and_then(|(way, cell, _)| deck_y(bridge_structures, way, cell));
        pin_end(&mut pins, e, end, level.unwrap_or(ground[end_cell(n, e)]));
    }
    pin_area_edge(&mut pins, rail_joins, &cells, |i| ground[i]);
    // Along a platform the rail lies level with it.
    if let Some(stations) = editor.stations() {
        for (i, &(x, z)) in cells.iter().enumerate() {
            if let Some(bed) = stations.track_bed(element.id, x, z) {
                pins[i] = Some(bed);
            }
        }
    }
    let straight = straight_cells(
        &cells,
        ends[0].beyond.first().copied(),
        ends[1].beyond.first().copied(),
    );
    // On a road the rail may sit a block into it or on it, to take a step on straight track.
    let beds = rail_profile(
        &straight,
        |i| match (held[i], pins[i]) {
            (Held::Fixed(p), _) | (Held::Free, Some(p)) => (p, p),
            (Held::Road(r), _) => (r - 1, r + 1),
            (Held::Free, None) => (ground[i] - RAIL_BED_REACH, ground[i] + RAIL_BED_REACH),
        },
        |i, y| match held[i] {
            Held::Road(r) => ROAD_SHIFT_COST * (y - r).abs() as f64,
            _ => (y - ground[i]).abs() as f64,
        },
        RAIL_STEP_COST,
    );
    let shapes = rail_shapes(
        &cells,
        &beds,
        beyond(&ends[0], beds[0], bridge_structures),
        beyond(&ends[1], beds[n - 1], bridge_structures),
    );

    let ballasted = has_ballast(&element.tags);
    for (i, &(x, z)) in cells.iter().enumerate() {
        let bed = beds[i];
        let lays = lays_cell(&ends, n, i);
        if ballasted && editor.in_bounds(x, z) && !matches!(held[i], Held::Road(_)) {
            editor.register_ballast(x, z, bed);
        }
        match held[i] {
            Held::Free => {
                // The ground pass then cuts or fills the terrain to the bed.
                editor.register_road_surface_y(x, z, bed);
                editor.set_block_absolute(GRAVEL, x, bed, z, None, None);
            }
            // Sunk into the road: the rail takes the place of its surface.
            Held::Road(r) if bed < r => {
                if lays {
                    editor.set_block_absolute(shapes[i], x, r, z, None, Some(&[]));
                }
                editor.register_rail(element.id, x, z, r);
                continue;
            }
            // Raised over it: the road's own surface carries on up under the rail.
            Held::Road(r) if bed > r => {
                let surface = editor.get_block_absolute(x, r, z).unwrap_or(GRAVEL);
                editor.set_block_absolute(surface, x, bed, z, None, None);
            }
            _ => editor.set_block_absolute(GRAVEL, x, bed, z, None, None),
        }
        if lays {
            editor.set_block_absolute(shapes[i], x, bed + 1, z, Some(RAIL_CLEARS), None);
        }
        editor.register_rail(element.id, x, z, bed + 1);
    }
}

/// What holds a track cell at a height before its rail goes in.
#[derive(Clone, Copy)]
enum Held {
    /// Open ground, which the rail bed cuts or fills.
    Free,
    /// A road at this surface height.
    Road(i32),
    /// Another track, or a block at ground level: the rail keeps to it.
    Fixed(i32),
}

pub(super) fn is_rail_block(block: Block) -> bool {
    [
        RAIL,
        RAIL_NORTH_SOUTH,
        RAIL_EAST_WEST,
        RAIL_ASCENDING_EAST,
        RAIL_ASCENDING_WEST,
        RAIL_ASCENDING_NORTH,
        RAIL_ASCENDING_SOUTH,
        RAIL_NORTH_EAST,
        RAIL_NORTH_WEST,
        RAIL_SOUTH_EAST,
        RAIL_SOUTH_WEST,
    ]
    .iter()
    .any(|r| r.id() == block.id())
}

/// The cell at the start (0) or end (1) of a run of `n`.
fn end_cell(n: usize, e: usize) -> usize {
    if e == 0 {
        0
    } else {
        n - 1
    }
}

/// Holds a shared end and the cell next to it at `level`, so the track it joins, which
/// does the same, shapes the rail on the joint alike.
fn pin_end(pins: &mut [Option<i32>], e: usize, end: &TrackEnd, level: i32) {
    let n = pins.len();
    if !end.shared || n == 0 {
        return;
    }
    let at = end_cell(n, e);
    let next = if e == 0 {
        1.min(n - 1)
    } else {
        n.saturating_sub(2)
    };
    for i in [at, next] {
        pins[i].get_or_insert(level);
    }
}

/// Holds both cells across One World's area edge at the lower cell's level, as the next area does.
fn pin_area_edge(
    pins: &mut [Option<i32>],
    rail_joins: &RailJoins,
    cells: &[(i32, i32)],
    level: impl Fn(usize) -> i32,
) {
    pin_area_edges(pins, cells, rail_joins.area(), level);
}

/// The first cell past an end and its height: a bridge's deck there, or level with the end.
fn beyond(
    end: &TrackEnd,
    own: i32,
    bridge_structures: &BridgeStructureMap,
) -> Option<((i32, i32), i32)> {
    let cell = *end.beyond.first()?;
    let y = end
        .into
        .and_then(|(way, node, dir)| deck_y(bridge_structures, way, (node as isize + dir) as usize))
        .unwrap_or(own);
    Some((cell, y))
}

/// Whether a way lays the rail on cell `i` of `n`: an end cell only if it owns the joint.
fn lays_cell(ends: &[TrackEnd; 2], n: usize, i: usize) -> bool {
    (i != 0 || ends[0].owns) && (i + 1 != n || ends[1].owns)
}

/// The deck a rail bridge's track lies on at one of its cells.
fn deck_y(bridge_structures: &BridgeStructureMap, way: u64, cell: usize) -> Option<i32> {
    match bridge_structures.rail_deck(way)? {
        RailDeck::Own(deck) => deck.ys.get(cell).copied(),
        RailDeck::Carried(ys) => ys.get(cell).or(ys.last()).copied(),
    }
}

// Overhead line only for real catenary: contact_line, or a best-guess yes on a
// main/branch line. Never for third rail.
fn catenary_wanted(way: &ProcessedWay) -> bool {
    if way.tags.get("railway").map(String::as_str) != Some("rail") {
        return false;
    }
    match way.tags.get("electrified").map(String::as_str) {
        Some("contact_line") => true,
        Some("yes") => matches!(
            way.tags.get("usage").map(String::as_str),
            Some("main") | Some("branch")
        ),
        _ => false,
    }
}

pub(crate) fn build_smoothed_centerline(way: &ProcessedWay) -> Vec<(i32, i32)> {
    track_cells(way).0
}

fn travel_dir(points: &[(i32, i32)], i: usize) -> (i32, i32) {
    let (cx, cz) = points[i];
    if i + 1 < points.len() {
        let (nx, nz) = points[i + 1];
        ((nx - cx).signum(), (nz - cz).signum())
    } else if i > 0 {
        let (px, pz) = points[i - 1];
        ((cx - px).signum(), (cz - pz).signum())
    } else {
        (1, 0)
    }
}

fn rail_within(mask: &CoordinateBitmap, cx: i32, cz: i32, dx: i32, dz: i32, max_dist: i32) -> bool {
    (1..=max_dist).any(|d| mask.contains(cx + dx * d, cz + dz * d))
}

// Rejects a side blocked by a road, building, or a parallel track within the mast footprint.
fn mast_base_clear(
    cx: i32,
    cz: i32,
    dx: i32,
    dz: i32,
    road_mask: &CoordinateBitmap,
    building_footprints: &CoordinateBitmap,
    rail_mask: &CoordinateBitmap,
) -> bool {
    let (x, z) = (
        cx + dx * CATENARY_MAST_OFFSET,
        cz + dz * CATENARY_MAST_OFFSET,
    );
    if road_mask.contains(x, z) || building_footprints.contains(x, z) {
        return false;
    }
    !rail_within(rail_mask, cx, cz, dx, dz, CATENARY_MAST_OFFSET + 2)
}

/// Whether a station platform covers the mast's spot.
fn on_platform(editor: &WorldEditor, x: i32, z: i32) -> bool {
    editor.stations().is_some_and(|s| s.is_platform(x, z))
}

#[allow(clippy::too_many_arguments)]
fn place_catenary_mast(
    editor: &mut WorldEditor,
    cx: i32,
    cz: i32,
    px: i32,
    pz: i32,
    wire_abs: i32,
    road_mask: &CoordinateBitmap,
    building_footprints: &CoordinateBitmap,
    rail_mask: &CoordinateBitmap,
) {
    // one consistent side, flipped if that side is blocked
    let clear = |sx: i32, sz: i32| {
        mast_base_clear(cx, cz, sx, sz, road_mask, building_footprints, rail_mask)
            && !on_platform(
                editor,
                cx + sx * CATENARY_MAST_OFFSET,
                cz + sz * CATENARY_MAST_OFFSET,
            )
    };
    let side = if clear(px, pz) {
        (px, pz)
    } else if clear(-px, -pz) {
        (-px, -pz)
    } else {
        return;
    };
    let (sx, sz) = side;
    let (mx, mz) = (
        cx + sx * CATENARY_MAST_OFFSET,
        cz + sz * CATENARY_MAST_OFFSET,
    );

    let mast_ground = editor.get_ground_level(mx, mz);
    editor.set_block_absolute(GRAY_CONCRETE, mx, mast_ground, mz, None, None);
    for y in (mast_ground + 1)..=wire_abs {
        editor.set_block_absolute(COBBLESTONE_WALL, mx, y, mz, None, None);
    }

    let arm = if sx != 0 { CHAIN_X } else { CHAIN_Z };
    for d in 1..CATENARY_MAST_OFFSET {
        editor.set_block_absolute(arm, cx + sx * d, wire_abs, cz + sz * d, None, None);
    }
}

/// Links two consecutive wire cells that are diagonal neighbours (a step up or down, or a
/// corner), so the wire stays one 6-connected piece instead of one floating piece per level.
pub(crate) fn join_wire(editor: &mut WorldEditor, prev: (i32, i32, i32), cur: (i32, i32, i32)) {
    let ((px, py, pz), (cx, cy, cz)) = (prev, cur);
    if px != cx && pz != cz {
        editor.set_block_absolute(CHAIN_X, cx, py, pz, None, None);
    }
    for y in py.min(cy)..=py.max(cy) {
        if y != cy {
            editor.set_block_absolute(CHAIN_Y, cx, y, cz, None, None);
        }
    }
}

// Contact wire over the centreline plus cantilever masts at intervals.
fn generate_catenary(
    editor: &mut WorldEditor,
    points: &[(i32, i32)],
    road_mask: &CoordinateBitmap,
    building_footprints: &CoordinateBitmap,
    rail_mask: &CoordinateBitmap,
) {
    let n = points.len();
    if n < 2 {
        return;
    }

    let mut prev: Option<(i32, i32, i32)> = None;
    for i in 0..n {
        let (cx, cz) = points[i];
        let (dx, dz) = travel_dir(points, i);
        let (px, pz) = (-dz, dx);
        let wire_abs = editor.get_ground_level(cx, cz) + CATENARY_WIRE_HEIGHT;

        let wire = if dx != 0 { CHAIN_X } else { CHAIN_Z };
        editor.set_block_absolute(wire, cx, wire_abs, cz, None, None);
        if let Some(p) = prev {
            join_wire(editor, p, (cx, wire_abs, cz));
        }
        prev = Some((cx, wire_abs, cz));

        if i.is_multiple_of(CATENARY_MAST_INTERVAL) {
            place_catenary_mast(
                editor,
                cx,
                cz,
                px,
                pz,
                wire_abs,
                road_mask,
                building_footprints,
                rail_mask,
            );
        }
    }
}

/// How far the ballast of track laid at grade reaches either side of its
/// centreline, in blocks: a sleeper's length and the shoulder beyond.
pub const BALLAST_REACH: i32 = 3;

/// Whether a track lies in ballast: a railway, unless it is mapped as laid on a slab or in paving.
fn has_ballast(tags: &HashMap<String, String>) -> bool {
    let tag = |key: &str| tags.get(key).map(String::as_str);
    matches!(
        tag("railway"),
        Some("rail" | "light_rail" | "subway" | "narrow_gauge" | "preserved" | "disused")
    ) && tag("railway:ballastless").is_none_or(|v| v == "no")
        && tag("embedded_rails").is_none_or(|v| v == "no")
        && tag("surface").is_none_or(|s| matches!(s, "gravel" | "ballast" | "fine_gravel"))
}

/// Open ground a track's ballast is laid over.
const BALLAST_GROUND: &[Block] = &[
    // A railway landuse can already have laid gravel at the terrain
    // height. The shoulder should still follow the adjacent track.
    GRAVEL,
    GRASS_BLOCK,
    DIRT,
    COARSE_DIRT,
    PODZOL,
    MOSS_BLOCK,
    FARMLAND,
    SAND,
    STONE,
    ANDESITE,
    COBBLESTONE,
    STONE_BRICKS,
    SMOOTH_STONE,
];

/// Lays the ballast either side of the open tracks, over open ground only.
pub fn lay_ballast(editor: &mut WorldEditor, building_footprints: &CoordinateBitmap) {
    let beds = editor.take_ballast();
    // Visit offsets by squared distance so a diagonal neighbour cannot claim
    // a nearer cell on a bend. Two blocks each side, with rounded corners.
    let mut seen: fnv::FnvHashSet<(i32, i32)> = beds.iter().map(|&(x, z, _)| (x, z)).collect();
    for distance in [1, 2, 4, 5] {
        let ring: Vec<(i32, i32)> = (-2..=2i32)
            .flat_map(|dx| (-2..=2i32).map(move |dz| (dx, dz)))
            .filter(|&(dx, dz)| dx * dx + dz * dz == distance)
            .collect();
        for &(x, z, bed) in &beds {
            for &(dx, dz) in &ring {
                if seen.insert((x + dx, z + dz)) {
                    ballast_cell(
                        editor,
                        building_footprints,
                        x + dx,
                        z + dz,
                        bed,
                        distance <= 2,
                    );
                }
            }
        }
    }
}

fn ballast_cell(
    editor: &mut WorldEditor,
    building_footprints: &CoordinateBitmap,
    x: i32,
    z: i32,
    bed: i32,
    near: bool,
) {
    if !editor.in_bounds(x, z)
        || editor.surface_override(x, z).is_some()
        || editor.surface_is_sealed(x, z)
        || editor.is_mapped_water(x, z)
        || building_footprints.contains(x, z)
    {
        return;
    }
    let ground = editor.get_absolute_y(x, 0, z);
    let laid = editor.get_block_absolute(x, ground, z);
    if laid.is_some_and(|b| !BALLAST_GROUND.contains(&b)) || (ground - bed).abs() > 2 {
        return;
    }
    if laid == Some(GRAVEL) && (editor.on_mapped_path(x, z) || editor.on_carriageway(x, z)) {
        return;
    }
    // Blend an existing gravel yard into the bed by a single step on the
    // outer shoulder. Elsewhere leave a falling bank and its plants alone.
    let level = if near {
        bed
    } else if laid == Some(GRAVEL) {
        ground + (bed - ground).signum()
    } else if ground < bed {
        return;
    } else {
        ground
    };
    // A cut must not open a buried structure or displace a bore below the surface.
    if (level..ground).any(|y| editor.block_exists_absolute(x, y, z)) {
        return;
    }
    let plants = crate::ground_decoration::LOOSE_PLANTS;
    if (1..=3).any(|dy| {
        editor
            .get_block_absolute(x, ground + dy, z)
            .is_some_and(|b| b != AIR && !(dy <= 2 && plants.contains(&b)))
    }) {
        return;
    }
    // Both halves of a tall plant.
    for y in [ground + 1, ground + 2] {
        editor.set_block_absolute(AIR, x, y, z, Some(plants), None);
    }
    if near || level != ground {
        // Move only the known surface. The terrain pass fills underneath
        // the raised bed, including the spot an old layer of gravel occupied.
        if (ground > level && laid.is_some()) || (ground < level && laid == Some(GRAVEL)) {
            editor.clear_block_absolute(x, ground, z);
        }
        editor.register_road_surface_y(x, z, level);
    }
    editor.set_block_absolute(GRAVEL, x, level, z, Some(BALLAST_GROUND), None);
}

/// The bed of every track laid at grade, as `at_grade` tells: its centreline and `reach`
/// blocks either side, so parallel tracks share one bed.
pub fn collect_rail_bed(
    elements: &[ProcessedElement],
    xzbbox: &XZBBox,
    reach: i32,
    at_grade: impl Fn(&ProcessedWay) -> bool,
) -> CoordinateBitmap {
    let mut bed = CoordinateBitmap::new(xzbbox);
    for element in elements {
        let ProcessedElement::Way(way) = element else {
            continue;
        };
        if !at_grade(way) {
            continue;
        }
        for (x, z) in build_smoothed_centerline(way) {
            for dx in -reach..=reach {
                for dz in -reach..=reach {
                    bed.set(x + dx, z + dz);
                }
            }
        }
    }
    bed
}

// At-grade rail centerlines, used only to keep catenary masts off other tracks.
pub fn collect_at_grade_rail_mask(
    elements: &[ProcessedElement],
    xzbbox: &XZBBox,
) -> CoordinateBitmap {
    // No catenary anywhere means nothing reads the mask, so skip the allocation.
    if !elements
        .iter()
        .any(|e| matches!(e, ProcessedElement::Way(w) if catenary_wanted(w)))
    {
        return CoordinateBitmap::new_empty();
    }
    let mut bitmap = CoordinateBitmap::new(xzbbox);
    for element in elements {
        let ProcessedElement::Way(way) = element else {
            continue;
        };
        let railway = way.tags.get("railway").map(String::as_str);
        if !matches!(railway, Some("rail" | "subway")) || !is_at_grade_track(way) {
            continue;
        }
        for (bx, bz) in build_smoothed_centerline(way) {
            bitmap.set(bx, bz);
        }
    }
    bitmap
}

/// Height a train takes over the floor where it runs through a building, and how far it
/// reaches either side of the track, in metres.
const TRAIN_HEADROOM_M: f64 = 5.5;
const TRAIN_REACH_M: f64 = 2.0;
/// Track a building has to hold, in metres, to count as running into it rather than
/// clipping a corner.
const RUNS_IN_M: f64 = 8.0;

/// What track at ground level does in a building.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum RailThrough {
    None,
    /// Takes a corner or an edge of it.
    Clips,
    /// Runs into it: a depot, a shed, a station hall.
    Into,
    /// Is mapped as passing underneath it, the building going on above.
    Under,
}

/// Where track at ground level runs into or through buildings: the cells a train takes
/// inside them, which the buildings leave open, and among those the cells of track mapped
/// as passing under a building (`tunnel=building_passage`, `covered=yes`, a lower layer).
pub struct RailPassages {
    pub cells: CoordinateBitmap,
    under: CoordinateBitmap,
    /// The track itself, inside buildings.
    track: CoordinateBitmap,
    /// Rows a train needs over the floor.
    pub height: i32,
    /// Least cells of track inside a building for it to run into it.
    runs_in: usize,
}

#[cfg(test)]
static NO_RAIL_PASSAGES: RailPassages = RailPassages {
    cells: CoordinateBitmap::new_empty(),
    under: CoordinateBitmap::new_empty(),
    track: CoordinateBitmap::new_empty(),
    height: 0,
    runs_in: usize::MAX,
};

impl RailPassages {
    /// No track in any building, for tests that build a context by hand.
    #[cfg(test)]
    pub fn none() -> &'static Self {
        &NO_RAIL_PASSAGES
    }

    /// What the track does in a building of the cells `area`.
    pub fn through(&self, area: &[(i32, i32)]) -> RailThrough {
        if self.cells.is_empty() {
            return RailThrough::None;
        }
        let taken = self.cells.count_contained(area.iter());
        if taken == 0 {
            RailThrough::None
        } else if area.iter().any(|&(x, z)| self.under.contains(x, z)) {
            RailThrough::Under
        } else if self.track.count_contained(area.iter()) >= self.runs_in {
            RailThrough::Into
        } else {
            RailThrough::Clips
        }
    }
}

/// The cells inside buildings a train on track at ground level takes, for the buildings
/// to open their walls and floors over, as they do for a road's `tunnel=building_passage`.
pub fn collect_rail_passages(
    elements: &[ProcessedElement],
    xzbbox: &XZBBox,
    scale: f64,
    building_footprints: &CoordinateBitmap,
) -> RailPassages {
    let reach = ((TRAIN_REACH_M * scale).round() as i32).max(1);
    // The footprints hold what is inside the walls; the walls are the ring round them.
    let near_building = |x: i32, z: i32, by: i32| {
        (-by..=by).any(|dx| (-by..=by).any(|dz| building_footprints.contains(x + dx, z + dz)))
    };
    let mut cells: Option<CoordinateBitmap> = None;
    let mut under: Option<CoordinateBitmap> = None;
    let mut track: Option<CoordinateBitmap> = None;
    if !building_footprints.is_empty() {
        for element in elements {
            let ProcessedElement::Way(way) = element else {
                continue;
            };
            // Disused track a building has since been put over runs nowhere.
            if !is_at_grade_track(way)
                || matches!(
                    way.tags.get("railway").map(String::as_str),
                    Some("disused" | "miniature")
                )
            {
                continue;
            }
            let tag = |key: &str| way.tags.get(key).map(String::as_str);
            let passes_under = tag("tunnel") == Some("building_passage")
                || tag("covered") == Some("yes")
                || tag("layer")
                    .and_then(|l| l.trim().parse::<i32>().ok())
                    .is_some_and(|l| l < 0);
            for (cx, cz) in build_smoothed_centerline(way) {
                if building_footprints.contains(cx, cz) {
                    track
                        .get_or_insert_with(|| CoordinateBitmap::new(xzbbox))
                        .set(cx, cz);
                }
                // Only where the train would touch the wall: track running past a building
                // a block or more clear of its wall leaves it shut.
                if !near_building(cx, cz, 2) {
                    continue;
                }
                for dx in -reach..=reach {
                    for dz in -reach..=reach {
                        let (x, z) = (cx + dx, cz + dz);
                        if !near_building(x, z, 1) {
                            continue;
                        }
                        cells
                            .get_or_insert_with(|| CoordinateBitmap::new(xzbbox))
                            .set(x, z);
                        if passes_under {
                            under
                                .get_or_insert_with(|| CoordinateBitmap::new(xzbbox))
                                .set(x, z);
                        }
                    }
                }
            }
        }
    }
    RailPassages {
        cells: cells.unwrap_or_else(CoordinateBitmap::new_empty),
        under: under.unwrap_or_else(CoordinateBitmap::new_empty),
        track: track.unwrap_or_else(CoordinateBitmap::new_empty),
        height: ((TRAIN_HEADROOM_M * scale).ceil() as i32)
            .max(crate::element_processing::buildings::BUILDING_PASSAGE_HEIGHT),
        runs_in: (RUNS_IN_M * scale).max(3.0) as usize,
    }
}

/// Adds every rendered rail-tunnel shell coordinate to the shared tunnel footprint.
pub fn add_tunnel_footprint(
    elements: &[ProcessedElement],
    joins: &RailJoins,
    xzbbox: &XZBBox,
    footprint: &mut CoordinateBitmap,
) {
    let bored = |w: &ProcessedWay| level_in(w, joins) == Some(TrackLevel::Tunnel);
    if !elements
        .iter()
        .any(|e| matches!(e, ProcessedElement::Way(w) if bored(w)))
    {
        return;
    }
    if footprint.is_empty() {
        *footprint = CoordinateBitmap::new(xzbbox);
    }
    for element in elements {
        let ProcessedElement::Way(way) = element else {
            continue;
        };
        if !bored(way) {
            continue;
        }
        for (bx, bz) in build_smoothed_centerline(way) {
            for dx in -WALL_RADIUS..=WALL_RADIUS {
                for dz in -WALL_RADIUS..=WALL_RADIUS {
                    footprint.set(bx + dx, bz + dz);
                }
            }
        }
    }
}

/// Deck Y per centerline cell, ramping from loose ends up to `level`.
pub(crate) fn rail_bridge_profile(
    terrain: &[i32],
    level: i32,
    start_internal: bool,
    end_internal: bool,
) -> Vec<i32> {
    let total = terrain.len();
    if total == 0 {
        return Vec::new();
    }
    let last_idx = total - 1;
    let start_ground = terrain[0];
    let end_ground = terrain[last_idx];

    // Ramp length sized so per-cell linear delta stays <= 1 (rail step limit). No horizontal cap:
    // when needed > total/2 the start/end ramps overlap and min(start, end) below produces a pyramid.
    let mut needed = 0usize;
    if !start_internal {
        needed = needed.max((level - start_ground).max(0) as usize);
    }
    if !end_internal {
        needed = needed.max((level - end_ground).max(0) as usize);
    }
    let needed = needed + 1;

    let raw_ramp = (total as f32 * RAIL_BRIDGE_RAMP_FRACTION) as usize;
    let ramp_length = raw_ramp
        .clamp(RAIL_BRIDGE_RAMP_MIN, RAIL_BRIDGE_RAMP_MAX)
        .max(needed);
    let denom = ramp_length.saturating_sub(1).max(1) as f32;

    (0..total)
        .map(|tds| {
            // Two rising ramps from each endpoint, capped at the level. min combines them: trapezoid
            // for long bridges (both ramps reach the level mid-span), pyramid for short ones.
            let start_ramp_y = if start_internal {
                level
            } else {
                let t = (tds as f32 / denom).min(1.0);
                let span = (level - start_ground) as f32;
                (start_ground as f32 + span * t).round() as i32
            };
            let end_ramp_y = if end_internal {
                level
            } else {
                let dist_from_end = last_idx.saturating_sub(tds);
                let t = (dist_from_end as f32 / denom).min(1.0);
                let span = (level - end_ground) as f32;
                (end_ground as f32 + span * t).round() as i32
            };
            // Clamp to local terrain so a mid-ramp hillside doesn't bury the deck.
            start_ramp_y.min(end_ramp_y).max(terrain[tds])
        })
        .collect()
}

/// Moves a deck's ramp steps onto straight track, where the rails on them stay joined:
/// level for a cell at a loose end, as the track it meets is, within a few blocks of the
/// ramp elsewhere and never into the ground under it.
pub(crate) fn fit_rail_deck(
    cells: &[(i32, i32)],
    terrain: &[i32],
    ys: Vec<i32>,
    internal: [bool; 2],
) -> Vec<i32> {
    let n = ys.len().min(cells.len()).min(terrain.len());
    if n < 3 {
        return ys;
    }
    let mut pins = vec![None; n];
    for (e, &inner) in internal.iter().enumerate() {
        let at = end_cell(n, e);
        pins[at] = Some(ys[at]);
        if !inner {
            let next = if e == 0 { 1 } else { n - 2 };
            pins[next].get_or_insert(ys[at]);
        }
    }
    let straight = straight_cells(&cells[..n], None, None);
    let mut fitted = rail_profile(
        &straight,
        |i| pins[i].map_or((terrain[i].max(ys[i] - 3), ys[i] + 3), |p| (p, p)),
        |i, y| 3.0 * (y - ys[i]).abs() as f64,
        0.5,
    );
    fitted.extend_from_slice(&ys[n..]);
    fitted
}

/// What lies beside one side of a rail deck.
#[derive(Clone, Copy, PartialEq, Debug)]
enum RailDeckSide {
    /// Nothing: a curb and a railing.
    Open,
    /// Another track's deck close in height, decked over up to this far from the track.
    Joined(f32),
    /// A road deck alongside: no railing.
    Closed,
}

impl RailDeckSide {
    fn reach(self) -> f32 {
        match self {
            RailDeckSide::Joined(reach) => reach.max(RAIL_BALLAST_REACH),
            _ => RAIL_BALLAST_REACH,
        }
    }
}

/// Ballast reaches this far either side of the track; the curb comes after it.
const RAIL_BALLAST_REACH: f32 = RAIL_DECK_HALF_WIDTH as f32 - 0.5;

fn probe_rail_deck_side(
    surface: &BridgeSurfaceMap,
    way_id: u64,
    (x, z): (i32, i32),
    y: i32,
    out: (f32, f32),
) -> RailDeckSide {
    let half = RAIL_DECK_HALF_WIDTH;
    for (cx, cz) in cross_cells(x, z, out, 1, 2 * half + 1 + RAIL_DECK_GAP_FILL) {
        let Some((id, other_y)) = surface.rail_track_at(cx, cz) else {
            continue;
        };
        if id == way_id {
            continue;
        }
        let dist = (cx - x) as f32 * out.0 + (cz - z) as f32 * out.1;
        if other_y == y {
            // Up to and including its curb.
            return RailDeckSide::Joined(dist - half as f32 + 0.5);
        }
        // Ramps out of step: each deck takes its half of the gap.
        if (other_y - y).abs() <= RAIL_DECK_MAX_STEP {
            return RailDeckSide::Joined(dist / 2.0 + 0.25);
        }
        break;
    }
    let road_alongside = cross_cells(x, z, out, half, half + 1)
        .into_iter()
        .any(|(cx, cz)| surface.deck_near(cx, cz, y, 1));
    if road_alongside {
        RailDeckSide::Closed
    } else {
        RailDeckSide::Open
    }
}

/// Cells either side used to steady the direction across stair-stepped centerlines.
const RAIL_HEADING_REACH: usize = 4;

/// Unit perpendicular from the centerline a few cells either side.
fn centerline_perp(points: &[(i32, i32)], i: usize) -> (f32, f32) {
    let prev = points[i.saturating_sub(RAIL_HEADING_REACH)];
    let next = points[(i + RAIL_HEADING_REACH).min(points.len() - 1)];
    let dx = (next.0 - prev.0) as f32;
    let dz = (next.1 - prev.1) as f32;
    let mag = (dx * dx + dz * dz).sqrt().max(1e-6);
    (-dz / mag, dx / mag)
}

/// Deck cells beside the track, each with the centerline cell whose Y it takes.
fn rail_deck_cells(
    points: &[(i32, i32)],
    perps: &[(f32, f32)],
    sides: &[[RailDeckSide; 2]],
) -> Vec<((i32, i32), usize)> {
    // Nearest centerline cell, so a column on a ramp gets one deck height.
    let mut nearest: FnvHashMap<(i32, i32), (i32, usize)> = FnvHashMap::default();
    for (i, &(x, z)) in points.iter().enumerate() {
        let r = sides[i][0].reach().max(sides[i][1].reach()).ceil() as i32;
        for dx in -r..=r {
            for dz in -r..=r {
                let d2 = dx * dx + dz * dz;
                nearest
                    .entry((x + dx, z + dz))
                    .and_modify(|e| {
                        if d2 < e.0 {
                            *e = (d2, i);
                        }
                    })
                    .or_insert((d2, i));
            }
        }
    }
    let mut cells: Vec<((i32, i32), usize)> = nearest
        .into_iter()
        .filter_map(|(cell, (d2, i))| {
            if d2 == 0 {
                return None;
            }
            let (perp, (x, z)) = (perps[i], points[i]);
            let (dx, dz) = ((cell.0 - x) as f32, (cell.1 - z) as f32);
            let across = dx * perp.0 + dz * perp.1;
            let along = dx * perp.1 - dz * perp.0;
            // Nothing past the bridge ends.
            if (i == 0 || i + 1 == points.len()) && along.abs() >= 0.75 {
                return None;
            }
            let side = sides[i][usize::from(across < 0.0)];
            (across.abs() <= side.reach()).then_some((cell, i))
        })
        .collect();
    cells.sort_unstable();
    cells
}

/// Where a rail deck's columns go, shared by the renderer and the prescan footprint.
struct RailDeckLayout {
    perps: Vec<(f32, f32)>,
    sides: Vec<[RailDeckSide; 2]>,
    /// Curb cells per centerline cell and open side, stair-stepped from the previous ones.
    curbs: Vec<[Vec<(i32, i32)>; 2]>,
    /// Ballast and gap cells with the centerline cell whose Y they take.
    ballast: Vec<((i32, i32), usize)>,
}

fn rail_deck_layout(
    surface: &BridgeSurfaceMap,
    way_id: u64,
    points: &[(i32, i32)],
    ys: &[i32],
) -> RailDeckLayout {
    let perps: Vec<(f32, f32)> = (0..points.len())
        .map(|i| centerline_perp(points, i))
        .collect();
    let sides: Vec<[RailDeckSide; 2]> = (0..points.len())
        .map(|i| {
            let (px, pz) = perps[i];
            [(px, pz), (-px, -pz)]
                .map(|out| probe_rail_deck_side(surface, way_id, points[i], ys[i], out))
        })
        .collect();
    let mut prev: [Option<(i32, i32)>; 2] = [None, None];
    let curbs = (0..points.len())
        .map(|i| {
            let (bx, bz) = points[i];
            let (px, pz) = perps[i];
            let edge_dist = (RAIL_DECK_HALF_WIDTH - 1) as f32 * (px.abs() + pz.abs()) + 1.0;
            [(0, 1.0f32), (1, -1.0)].map(|(s, sign)| {
                if sides[i][s] != RailDeckSide::Open {
                    prev[s] = None;
                    return Vec::new();
                }
                let cell = (
                    (bx as f32 + px * sign * edge_dist).round() as i32,
                    (bz as f32 + pz * sign * edge_dist).round() as i32,
                );
                let run = match prev[s] {
                    Some(p) if p != cell => stair_steps(p, cell),
                    _ => vec![cell],
                };
                prev[s] = Some(cell);
                run
            })
        })
        .collect();
    let ballast = rail_deck_cells(points, &perps, &sides);
    RailDeckLayout {
        perps,
        sides,
        curbs,
        ballast,
    }
}

/// Every column of a rail bridge's own deck with its deck Y, as the renderer lays it.
pub(crate) fn rail_deck_footprint(
    surface: &BridgeSurfaceMap,
    way: &ProcessedWay,
    ys: &[i32],
) -> Vec<((i32, i32), i32)> {
    let mut points = build_smoothed_centerline(way);
    points.truncate(ys.len());
    let layout = rail_deck_layout(surface, way.id, &points, ys);
    let curbs = layout
        .curbs
        .iter()
        .enumerate()
        .flat_map(|(i, sides)| sides.iter().flatten().map(move |&c| (c, ys[i])));
    points
        .iter()
        .zip(ys.iter().copied())
        .map(|(&c, y)| (c, y))
        .chain(curbs)
        .chain(layout.ballast.iter().map(|&(c, i)| (c, ys[i])))
        .collect()
}

/// Deck slab and surface at `y`; low enough over the terrain, solid masonry underneath.
fn lay_rail_deck_column(
    editor: &mut WorldEditor,
    surface: &BridgeSurfaceMap,
    (x, z): (i32, i32),
    y: i32,
    slab: Block,
    top: Block,
) {
    editor.set_block_absolute(top, x, y, z, None, None);
    editor.set_block_absolute(slab, x, y - 1, z, None, None);
    let ground = editor.get_ground_level(x, z);
    if y - ground <= RAIL_ABUTMENT_MAX_HEIGHT && !surface.support_blocked(x, z, y) {
        for fy in (ground + 1)..(y - 1) {
            editor.set_block_absolute(slab, x, fy, z, None, None);
        }
    }
}

/// Curb block and railing for a rail deck's open edges.
fn rail_deck_edge(style: BridgeStyle) -> (Block, Option<Block>) {
    match style {
        BridgeStyle::Boardwalk => (OAK_PLANKS, Some(OAK_FENCE)),
        // The truss or the walls stand on the edge.
        BridgeStyle::Truss | BridgeStyle::Covered => (STONE_BRICKS, None),
        BridgeStyle::Arch => (STONE_BRICKS, Some(STONE_BRICK_WALL)),
        _ => (STONE_BRICKS, Some(IRON_BARS)),
    }
}

fn generate_rail_bridge(
    editor: &mut WorldEditor,
    way: &ProcessedWay,
    bridge_outlines: &BridgeOutlineIndex,
    bridge_structures: &BridgeStructureMap,
    bridge_surface: &BridgeSurfaceMap,
    rail_joins: &RailJoins,
) {
    let all_points = build_smoothed_centerline(way);
    if all_points.is_empty() {
        return;
    }
    let ends = rail_joins.ends(way.id);

    let deck = match bridge_structures.rail_deck(way.id) {
        // Track on a road deck; the road bridge brings the supports.
        Some(RailDeck::Carried(ys)) => {
            let n = all_points.len();
            let ys: Vec<i32> = (0..n)
                .map(|i| ys.get(i).or(ys.last()).copied().unwrap_or_default())
                .collect();
            let shapes = rail_shapes(
                &all_points,
                &ys,
                beyond(&ends[0], ys[0], bridge_structures),
                beyond(&ends[1], ys[n - 1], bridge_structures),
            );
            for (i, &(bx, bz)) in all_points.iter().enumerate() {
                let y = ys[i];
                editor.set_block_absolute(GRAVEL, bx, y, bz, None, None);
                if lays_cell(&ends, n, i) {
                    editor.set_block_absolute(shapes[i], bx, y + 1, bz, Some(RAIL_CLEARS), None);
                }
                editor.register_rail(way.id, bx, bz, y + 1);
            }
            return;
        }
        Some(RailDeck::Own(deck)) => deck,
        None => return,
    };

    let style = resolve_bridge_style_with_outline(way, bridge_outlines);
    let total = all_points.len().min(deck.ys.len());
    let points = &all_points[..total];
    let ys = &deck.ys[..total];
    let layout = rail_deck_layout(bridge_surface, way.id, points, ys);
    let (perps, sides) = (&layout.perps, &layout.sides);
    let slab = style.foundation_block();
    // Every deck column with its centerline index, for the arch pass.
    let mut deck_cells: Vec<((i32, i32), usize)> = Vec::new();

    // The track goes first: later writes only fill empty cells.
    let whole = total == all_points.len();
    let after = if whole {
        beyond(&ends[1], ys[total - 1], bridge_structures)
    } else {
        Some((all_points[total], ys[total - 1]))
    };
    let shapes = rail_shapes(
        points,
        ys,
        beyond(&ends[0], ys[0], bridge_structures),
        after,
    );
    for (i, &(bx, bz)) in points.iter().enumerate() {
        let y = ys[i];
        if (i > 0 && (i + 1 < total || !whole)) || lays_cell(&ends, total, i) {
            editor.set_block_absolute(shapes[i], bx, y + 1, bz, Some(RAIL_CLEARS), None);
        }
        editor.register_rail(way.id, bx, bz, y + 1);
        let bed = if i % 4 == 0 { OAK_LOG } else { GRAVEL };
        lay_rail_deck_column(editor, bridge_surface, (bx, bz), y, slab, bed);
        deck_cells.push(((bx, bz), i));
    }

    if catenary_wanted(way) {
        place_bridge_catenary(editor, points, ys, perps, sides);
    }

    let open_share = |s: usize| {
        sides
            .iter()
            .filter(|side| side[s] == RailDeckSide::Open)
            .count()
    };
    let open = [0, 1].map(|s| open_share(s) * 2 >= total);
    let path: Vec<BridgePathSample> = (0..total)
        .map(|i| (points[i].0, ys[i], points[i].1, perps[i]))
        .collect();
    // Where it runs with a road hanging from mapped towers, their cables carry it too.
    let hung = |i: usize| deck.hung.get(i).copied().unwrap_or(false);
    let under_cables = (0..total).filter(|&i| hung(i)).count() * 4 >= total;
    if !under_cables {
        decorate_rail_bridge_above_deck(
            editor,
            style,
            &path,
            RAIL_DECK_HALF_WIDTH - 1,
            open,
            deck.start_is_boundary,
            deck.end_is_boundary,
        );
    }

    // Curbs and railings on the open sides, stepped so the railing stays joined.
    let (curb, railing) = rail_deck_edge(style);
    // Another track whose bed or rail a deck column at `y` would cut through.
    let other_track = |x: i32, z: i32, y: i32| {
        bridge_surface
            .rail_track_at(x, z)
            .is_some_and(|(id, other_y)| id != way.id && (y - 3..=y + 2).contains(&other_y))
    };
    let mut prev_tops: [Option<((i32, i32), i32)>; 2] = [None, None];
    for (i, (&y, curbs)) in ys.iter().zip(&layout.curbs).enumerate() {
        for (s, run) in curbs.iter().enumerate() {
            if run.is_empty() {
                prev_tops[s] = None;
            }
            for &(cx, cz) in run {
                if other_track(cx, cz, y) {
                    continue;
                }
                let ground = editor.get_ground_level(cx, cz);
                lay_rail_deck_column(editor, bridge_surface, (cx, cz), y, slab, curb);
                deck_cells.push(((cx, cz), i));
                // Edge girder, so the deck reads thicker than the slab.
                if y - 2 > ground && style != BridgeStyle::Boardwalk {
                    editor.set_block_absolute(slab, cx, y - 2, cz, None, None);
                }
                let Some(railing) = railing else {
                    continue;
                };
                // No railing where the ramp is nearly back on the ground, nor along a platform.
                let by_platform = [(0, 0), (1, 0), (-1, 0), (0, 1), (0, -1)]
                    .iter()
                    .any(|&(dx, dz)| on_platform(editor, cx + dx, cz + dz));
                if y - ground < 2 || by_platform {
                    prev_tops[s] = None;
                    continue;
                }
                let top = y + 1;
                place_connected(editor, railing, cx, top, cz);
                // Step the railing where the deck changes height.
                if let Some(((qx, qz), prev_top)) = prev_tops[s] {
                    let adjacent = (qx - cx).abs() + (qz - cz).abs() == 1;
                    if adjacent && prev_top == top - 1 {
                        place_connected(editor, railing, qx, top, qz);
                    } else if adjacent && prev_top == top + 1 {
                        place_connected(editor, railing, cx, prev_top, cz);
                    }
                }
                prev_tops[s] = Some(((cx, cz), top));
            }
        }
    }

    // Ballast, and the gap over to a joined deck.
    let ballast = if style == BridgeStyle::Boardwalk {
        OAK_PLANKS
    } else {
        GRAVEL
    };
    for &((cx, cz), i) in &layout.ballast {
        if other_track(cx, cz, ys[i]) {
            continue;
        }
        lay_rail_deck_column(editor, bridge_surface, (cx, cz), ys[i], slab, ballast);
        deck_cells.push(((cx, cz), i));
    }

    // Arches need room to read; a deck that never gets it stands on piers.
    let arch_room = points
        .iter()
        .zip(ys)
        .any(|(&(x, z), &y)| y - editor.get_ground_level(x, z) >= ARCH_MIN_CLEARANCE);
    let support = if style == BridgeStyle::Arch && !arch_room {
        BridgeStyle::Beam
    } else {
        style
    };
    if support == BridgeStyle::Arch {
        for &((cx, cz), i) in &deck_cells {
            if !bridge_surface.support_blocked(cx, cz, ys[i]) {
                let (bx, bz) = points[i];
                let ground = editor.get_ground_level(bx, bz);
                let centre = (cx, cz) == (bx, bz);
                place_arch_below_deck(editor, cx, ys[i], cz, ground, i, total, true, centre);
            }
        }
    }

    // Piers on a world grid, so the piers of parallel tracks line up.
    let cables_carry_deck = !under_cables
        && support.cables_carry_deck(total, deck.start_is_boundary, deck.end_is_boundary);
    let interval = if cables_carry_deck {
        0
    } else {
        support.pier_interval(RAIL_DECK_HALF_WIDTH) as i32
    };
    for i in (0..total).filter(|_| interval > 0) {
        let (bx, bz) = points[i];
        let y = ys[i];
        let perp = perps[i];
        let along_x = perp.1.abs() >= perp.0.abs();
        let key = |(x, z): (i32, i32)| if along_x { x } else { z };
        if key(points[i]).rem_euclid(interval) != 0
            || (i > 0 && key(points[i - 1]) == key(points[i]))
            || hung(i)
        {
            continue;
        }
        if style == BridgeStyle::Boardwalk {
            place_pier_bent(
                editor,
                bridge_surface,
                style,
                bx,
                bz,
                y,
                perp,
                RAIL_DECK_HALF_WIDTH,
            );
            continue;
        }
        for (cx, cz) in cross_cells(bx, bz, perp, -1, 1) {
            if !bridge_surface.support_blocked(cx, cz, y) {
                place_pillar(editor, cx, y - 1, cz, STONE_BRICKS, true);
            }
        }
    }
}

/// Contact wire over a bridge track, with masts standing on an open edge.
fn place_bridge_catenary(
    editor: &mut WorldEditor,
    points: &[(i32, i32)],
    ys: &[i32],
    perps: &[(f32, f32)],
    sides: &[[RailDeckSide; 2]],
) {
    let mut prev: Option<(i32, i32, i32)> = None;
    for (i, &(cx, cz)) in points.iter().enumerate() {
        let (dx, _) = travel_dir(points, i);
        let wire_y = ys[i] + CATENARY_WIRE_HEIGHT;
        let wire = if dx != 0 { CHAIN_X } else { CHAIN_Z };
        editor.set_block_absolute(wire, cx, wire_y, cz, None, None);
        if let Some(p) = prev {
            join_wire(editor, p, (cx, wire_y, cz));
        }
        prev = Some((cx, wire_y, cz));

        if !i.is_multiple_of(CATENARY_MAST_INTERVAL) {
            continue;
        }
        let Some(s) = (0..2).find(|&s| sides[i][s] == RailDeckSide::Open) else {
            continue;
        };
        let sign = if s == 0 { 1.0 } else { -1.0 };
        let out = (perps[i].0 * sign, perps[i].1 * sign);
        let edge_dist = (RAIL_DECK_HALF_WIDTH - 1) as f32 * (out.0.abs() + out.1.abs()) + 1.0;
        let mast = (
            (cx as f32 + out.0 * edge_dist).round() as i32,
            (cz as f32 + out.1 * edge_dist).round() as i32,
        );
        for y in (ys[i] + 1)..=wire_y {
            place_connected(editor, COBBLESTONE_WALL, mast.0, y, mast.1);
        }
        let arm = if out.0.abs() >= out.1.abs() {
            CHAIN_X
        } else {
            CHAIN_Z
        };
        let line: Vec<(i32, i32)> = bresenham_line(cx, 0, cz, mast.0, 0, mast.1)
            .into_iter()
            .map(|(x, _, z)| (x, z))
            .collect();
        let line = four_connected_line(&line);
        for &(ax, az) in line.iter().filter(|&&c| c != (cx, cz) && c != mast) {
            editor.set_block_absolute(arm, ax, wire_y, az, None, None);
        }
    }
}

/// Choose between a flat or ascending rail block based on the ground-level
/// difference between the previous, current, and next track points.
pub(crate) fn determine_rail_with_slope(
    current: (i32, i32),
    prev: Option<(i32, i32)>,
    next: Option<(i32, i32)>,
    prev_ground: i32,
    current_ground: i32,
    next_ground: i32,
) -> Block {
    // Ascending toward the *higher* neighbour.
    if next_ground > current_ground {
        if let Some((nx, nz)) = next {
            return ascending_toward(current, (nx, nz));
        }
    }
    if prev_ground > current_ground {
        if let Some((px, pz)) = prev {
            return ascending_toward(current, (px, pz));
        }
    }
    // Flat section – fall back to standard direction logic.
    determine_rail_direction(current, prev, next)
}

/// Return the ascending rail variant that climbs from `from` toward `to`.
fn ascending_toward(from: (i32, i32), to: (i32, i32)) -> Block {
    let (fx, fz) = from;
    let (tx, tz) = to;
    let dx = tx - fx;
    let dz = tz - fz;
    if dx.abs() >= dz.abs() {
        if dx > 0 {
            RAIL_ASCENDING_EAST
        } else {
            RAIL_ASCENDING_WEST
        }
    } else if dz < 0 {
        RAIL_ASCENDING_NORTH
    } else {
        RAIL_ASCENDING_SOUTH
    }
}

pub(crate) fn smooth_diagonal_rails(points: &[(i32, i32, i32)]) -> Vec<(i32, i32, i32)> {
    let mut smoothed = Vec::new();

    for i in 0..points.len() {
        let current = points[i];
        smoothed.push(current);

        if i + 1 >= points.len() {
            continue;
        }

        let next = points[i + 1];
        let (x1, y1, z1) = current;
        let (x2, _, z2) = next;

        // If points are diagonally adjacent
        if (x2 - x1).abs() == 1 && (z2 - z1).abs() == 1 {
            // Look ahead to determine best intermediate point
            let look_ahead = if i + 2 < points.len() {
                Some(points[i + 2])
            } else {
                None
            };

            // Look behind
            let look_behind = if i > 0 { Some(points[i - 1]) } else { None };

            // Choose intermediate point based on the overall curve direction
            let intermediate = if let Some((prev_x, _, _prev_z)) = look_behind {
                if prev_x == x1 {
                    // Coming from vertical, keep x constant
                    (x1, y1, z2)
                } else {
                    // Coming from horizontal, keep z constant
                    (x2, y1, z1)
                }
            } else if let Some((next_x, _, _next_z)) = look_ahead {
                if next_x == x2 {
                    // Going to vertical, keep x constant
                    (x2, y1, z1)
                } else {
                    // Going to horizontal, keep z constant
                    (x1, y1, z2)
                }
            } else {
                // Default to horizontal first if no context
                (x2, y1, z1)
            };

            smoothed.push(intermediate);
        }
    }

    smoothed
}

fn determine_rail_direction(
    current: (i32, i32),
    prev: Option<(i32, i32)>,
    next: Option<(i32, i32)>,
) -> Block {
    let (x, z) = current;

    match (prev, next) {
        (Some((px, pz)), Some((nx, nz))) => {
            if px == nx {
                RAIL_NORTH_SOUTH
            } else if pz == nz {
                RAIL_EAST_WEST
            } else {
                // Calculate relative movements
                let from_prev = (px - x, pz - z);
                let to_next = (nx - x, nz - z);

                match (from_prev, to_next) {
                    // East to North or North to East
                    ((-1, 0), (0, -1)) | ((0, -1), (-1, 0)) => RAIL_NORTH_WEST,
                    // West to North or North to West
                    ((1, 0), (0, -1)) | ((0, -1), (1, 0)) => RAIL_NORTH_EAST,
                    // East to South or South to East
                    ((-1, 0), (0, 1)) | ((0, 1), (-1, 0)) => RAIL_SOUTH_WEST,
                    // West to South or South to West
                    ((1, 0), (0, 1)) | ((0, 1), (1, 0)) => RAIL_SOUTH_EAST,
                    _ => {
                        if (px - x).abs() > (pz - z).abs() {
                            RAIL_EAST_WEST
                        } else {
                            RAIL_NORTH_SOUTH
                        }
                    }
                }
            }
        }
        (Some((px, pz)), None) | (None, Some((px, pz))) => {
            if px == x {
                RAIL_NORTH_SOUTH
            } else if pz == z {
                RAIL_EAST_WEST
            } else {
                RAIL_NORTH_SOUTH
            }
        }
        (None, None) => RAIL_NORTH_SOUTH,
    }
}

pub fn generate_roller_coaster(editor: &mut WorldEditor, element: &ProcessedWay) {
    if let Some(roller_coaster) = element.tags.get("roller_coaster") {
        if roller_coaster == "track" {
            // Check if it's indoor (skip if yes)
            if let Some(indoor) = element.tags.get("indoor") {
                if indoor == "yes" {
                    return;
                }
            }

            // Check if layer is negative (skip if yes)
            if let Some(layer) = element.tags.get("layer") {
                if let Ok(layer_value) = layer.parse::<i32>() {
                    if layer_value < 0 {
                        return;
                    }
                }
            }

            let elevation_height = 4; // 4 blocks in the air
            let pillar_interval = 6; // Support pillars every 6 blocks

            for i in 1..element.nodes.len() {
                let prev_node = element.nodes[i - 1].xz();
                let cur_node = element.nodes[i].xz();

                let points = bresenham_line(prev_node.x, 0, prev_node.z, cur_node.x, 0, cur_node.z);
                let smoothed_points = smooth_diagonal_rails(&points);

                for j in 0..smoothed_points.len() {
                    let (bx, _, bz) = smoothed_points[j];

                    // Place track foundation at elevation height
                    editor.set_block(IRON_BLOCK, bx, elevation_height, bz, None, None);

                    let prev = if j > 0 {
                        Some(smoothed_points[j - 1])
                    } else {
                        None
                    };
                    let next = if j < smoothed_points.len() - 1 {
                        Some(smoothed_points[j + 1])
                    } else {
                        None
                    };

                    let rail_block = determine_rail_direction(
                        (bx, bz),
                        prev.map(|(x, _, z)| (x, z)),
                        next.map(|(x, _, z)| (x, z)),
                    );

                    // Place rail on top of the foundation
                    editor.set_block(rail_block, bx, elevation_height + 1, bz, None, None);

                    // Place support pillars every pillar_interval blocks
                    if bx % pillar_interval == 0 && bz % pillar_interval == 0 {
                        // Create a pillar from ground level up to the track
                        for y in 1..elevation_height {
                            editor.set_block(IRON_BLOCK, bx, y, bz, None, None);
                        }
                    }
                }
            }
        }
    }
}

/// Plans the floor of every rail tunnel a run of joined ways at a time, so a tunnel split
/// into several ways or built over several tiles keeps one grade from portal to portal.
pub fn plan_rail_tunnels(
    elements: &[ProcessedElement],
    editor: &WorldEditor,
    joins: &RailJoins,
) -> FnvHashMap<u64, TunnelBore> {
    let ways: Vec<&ProcessedWay> = elements
        .iter()
        .filter_map(|e| match e {
            ProcessedElement::Way(w) if level_in(w, joins) == Some(TrackLevel::Tunnel) => Some(w),
            _ => None,
        })
        .collect();
    let cells: Vec<WayCells> = ways.iter().map(|w| track_cells(w)).collect();
    let index: FnvHashMap<u64, usize> = ways.iter().enumerate().map(|(i, w)| (w.id, i)).collect();
    let ends: Vec<[TrackEnd; 2]> = ways.iter().map(|w| joins.ends(w.id)).collect();
    let last = |w: usize| cells[w].0.len().saturating_sub(1);
    // Two tunnel ways carry on into each other where each end picks the other.
    let partner = |w: usize, e: usize| -> Option<(usize, usize)> {
        let (other, at, dir) = ends[w][e].into?;
        let o = *index.get(&other)?;
        let eo = match dir {
            1 if at == 0 => 0,
            -1 if at == last(o) => 1,
            _ => return None,
        };
        let back = if e == 0 { (0, 1) } else { (last(w), -1) };
        (o != w && ends[o][eo].into == Some((ways[w].id, back.0, back.1))).then_some((o, eo))
    };
    let runs = chains(ways.len(), partner);
    let size: Vec<(usize, u64)> = runs
        .iter()
        .map(|run| {
            let len = run.iter().map(|&(w, _)| cells[w].0.len()).sum();
            (len, run.iter().map(|&(w, _)| ways[w].id).min().unwrap_or(0))
        })
        .collect();
    let nodes: Vec<Vec<u64>> = runs
        .iter()
        .map(|run| {
            run.iter()
                .flat_map(|&(w, _)| ways[w].nodes.iter().map(|n| n.id))
                .collect()
        })
        .collect();
    let mut solved: FnvHashMap<u64, i32> = FnvHashMap::default();
    let mut beside = Beside::default();
    let mut out = FnvHashMap::default();
    for r in planning_order(&size, &nodes) {
        let run = RailRun::new(&runs[r], &ways, &cells);
        run.plan(&ends, editor, joins, &mut solved, &mut beside, &mut out);
    }
    out
}

/// What a long rail tunnel's grade is held to, in blocks per cell.
const RAIL_TUNNEL_GRADE: f64 = 0.04;

/// A way's track cells and the cell each of its nodes falls on.
type WayCells = (Vec<(i32, i32)>, Vec<usize>);

/// Tunnel ways joined end to end, as one line of cells.
struct RailRun<'a> {
    path: Vec<(i32, i32)>,
    /// Each way: its index, where it starts in `path`, and whether it runs backwards.
    pieces: Vec<(usize, usize, bool)>,
    ways: &'a [&'a ProcessedWay],
    cells: &'a [WayCells],
}

impl<'a> RailRun<'a> {
    fn new(run: &[(usize, bool)], ways: &'a [&'a ProcessedWay], cells: &'a [WayCells]) -> Self {
        let mut path: Vec<(i32, i32)> = Vec::new();
        let mut pieces = Vec::new();
        for &(w, back) in run {
            let mut own = cells[w].0.clone();
            if back {
                own.reverse();
            }
            // The joint is one cell of both ways.
            let skip = usize::from(path.last().is_some_and(|c| own.first() == Some(c)));
            pieces.push((w, path.len() - skip, back));
            path.extend_from_slice(&own[skip..]);
        }
        Self {
            path,
            pieces,
            ways,
            cells,
        }
    }

    /// Where cell `j` of a piece's way lies in the path.
    fn at(&self, &(w, start, back): &(usize, usize, bool), j: usize) -> usize {
        if back {
            start + self.cells[w].0.len() - 1 - j
        } else {
            start + j
        }
    }

    fn plan(
        &self,
        ends: &[[TrackEnd; 2]],
        editor: &WorldEditor,
        joins: &RailJoins,
        solved: &mut FnvHashMap<u64, i32>,
        beside: &mut Beside,
        out: &mut FnvHashMap<u64, TunnelBore>,
    ) {
        let path = &self.path;
        let n = path.len();
        if n == 0 {
            return;
        }
        let (first, last) = (self.pieces[0], self.pieces[self.pieces.len() - 1]);
        let outer = [
            &ends[first.0][usize::from(first.2)],
            &ends[last.0][usize::from(!last.2)],
        ];
        let depth = RAIL_TUNNEL_FLOOR_DEPTH;
        let lowest = crate::world_editor::min_y() + 1;
        let ground: Vec<i32> = path
            .iter()
            .map(|&(x, z)| editor.get_ground_level(x, z))
            .collect();
        let low_ground: Vec<i32> = path
            .iter()
            .map(|&(x, z)| {
                (-WALL_RADIUS..=WALL_RADIUS)
                    .flat_map(|dx| (-WALL_RADIUS..=WALL_RADIUS).map(move |dz| (dx, dz)))
                    .map(|(dx, dz)| editor.get_ground_level(x + dx, z + dz))
                    .min()
                    .unwrap_or(0)
            })
            .collect();
        // Under water the bore keeps its cover under the deepest bed across the shell, or the
        // bed is laid on it and the shell stands up in the water.
        let bed: Vec<Option<i32>> = path
            .iter()
            .zip(&ground)
            .map(|(&(x, z), &g)| {
                editor
                    .lowest_carved_bed(x, z, WALL_RADIUS)
                    .filter(|&b| b < g)
            })
            .collect();
        let ceiling: Vec<f64> = (0..n)
            .map(|i| f64::from(bed[i].map_or(low_ground[i], |b| b.min(low_ground[i])) - depth))
            .collect();
        let stations = editor.stations();
        let mut pins: Vec<Option<i32>> = vec![None; n];
        let next_in = |i: usize| {
            if i == 0 {
                1.min(n - 1)
            } else {
                n.saturating_sub(2)
            }
        };
        // At a portal the floor comes up to the track outside, or to its bed along a platform.
        let portal = outer.map(|end| end.meets_surface);
        for (e, end) in outer.iter().enumerate().filter(|(e, _)| portal[*e]) {
            let i = end_cell(n, e);
            let bed = end.into.and_then(|(way, ..)| {
                stations
                    .as_ref()
                    .and_then(|s| s.track_bed(way, path[i].0, path[i].1))
            });
            pin_end(&mut pins, e, end, bed.unwrap_or(ground[i]).max(lowest));
        }
        for piece in &self.pieces {
            let w = piece.0;
            let len = self.cells[w].0.len();
            // Next to a deep hall a joint lies lower, so the ways either side share the climb.
            for (e, end) in ends[w].iter().enumerate() {
                let i = self.at(piece, if e == 0 { 0 } else { len - 1 });
                if end.shared && !end.meets_surface {
                    if let Some(j) = stations
                        .as_ref()
                        .and_then(|s| s.joint_floor(path[i].0, path[i].1))
                    {
                        for k in [i.saturating_sub(1), i, (i + 1).min(n - 1)] {
                            pins[k].get_or_insert(j.max(lowest));
                        }
                    }
                }
            }
            // A tunnel already planned through a node of this one holds its level there.
            for (node, &c) in self.ways[w].nodes.iter().zip(&self.cells[w].1) {
                if let Some(&level) = solved.get(&node.id) {
                    let i = self.at(piece, c);
                    pins[i] = Some(level);
                    if i == 0 || i == n - 1 {
                        pins[next_in(i)].get_or_insert(level);
                    }
                }
            }
        }
        // Not the bed: each area carves its own water, so only the terrain reads alike from
        // both sides.
        pin_area_edge(&mut pins, joins, path, |i| (ground[i] - depth).max(lowest));
        // Through a station hall the track keeps the hall's floor, and goes under another's.
        for piece in &self.pieces {
            let way = self.ways[piece.0].id;
            for (j, &(x, z)) in self.cells[piece.0].0.iter().enumerate() {
                if let Some(h) = stations.as_ref().and_then(|s| s.tunnel_pin(way, x, z)) {
                    pins[self.at(piece, j)] = Some(h.floor);
                }
            }
        }

        let bore = Bore::new(
            n,
            depth,
            RAIL_TUNNEL_GRADE,
            1.0 / f64::from(TUNNEL_RAMP_RUN),
            lowest,
        );
        // A subway with no surface portal has to stay below the street,
        // even where it drops steeply away from a station. Leave one block
        // over the roof across the full width of the bore. The grade solver
        // keeps the pinned station floors and shared joints.
        let underground = !portal.contains(&true)
            && self
                .pieces
                .iter()
                .all(|&(w, _, _)| subway_under_ground(&self.ways[w].tags));
        let top: Vec<f64> = (0..n)
            .map(|i| match bed[i] {
                Some(_) => ceiling[i],
                None if underground => f64::from(low_ground[i] - INTERIOR_HEIGHT - 2),
                None => f64::from(ground[i]),
            })
            .collect();
        let fixed: Vec<Option<f64>> = pins.iter().map(|p| p.map(f64::from)).collect();
        let target = grade_line(&ceiling, &top, &fixed, portal, &bore);
        // Beside a track already planned in the same bore, it keeps to that track's levels.
        let shared = beside.pins(path, &target, 2 * WALL_RADIUS, portal);
        let target = if shared.iter().any(Option::is_some) {
            let fixed: Vec<Option<f64>> =
                fixed.iter().zip(&shared).map(|(p, s)| p.or(*s)).collect();
            grade_line(&ceiling, &top, &fixed, portal, &bore)
        } else {
            target
        };
        let straight = straight_cells(
            path,
            outer[0].beyond.first().copied(),
            outer[1].beyond.first().copied(),
        );
        let floors = rail_profile(
            &straight,
            |i| match pins[i] {
                Some(p) => (p, p),
                None => {
                    let aim = target[i].round() as i32;
                    let hi = ground[i].min(aim + RAIL_BED_REACH).max(lowest);
                    ((aim - RAIL_BED_REACH).max(lowest).min(hi), hi)
                }
            },
            |i, y| (f64::from(y) - target[i]).abs(),
            RAIL_STEP_COST,
        );
        let bare: Vec<bool> = (0..n)
            .map(|i| floors[i] + INTERIOR_HEIGHT + 1 >= low_ground[i])
            .collect();
        let open = portal_cuttings(&bare, portal, CUTTING_GAP);
        let levels: Vec<f64> = floors.iter().map(|&f| f64::from(f)).collect();
        beside.add(path, &levels);

        for piece in &self.pieces {
            let (w, _, back) = *piece;
            let len = self.cells[w].0.len();
            for (node, &c) in self.ways[w].nodes.iter().zip(&self.cells[w].1) {
                solved.insert(node.id, floors[self.at(piece, c)]);
            }
            // The cell past an end, where the run goes on in the next way.
            let past = |e: usize| {
                let i = self.at(piece, if e == 0 { 0 } else { len - 1 });
                let k = if (e == 0) != back {
                    i.checked_sub(1)
                } else {
                    Some(i + 1)
                };
                k.filter(|&k| k < n).map(|k| floors[k])
            };
            out.insert(
                self.ways[w].id,
                TunnelBore {
                    floors: (0..len).map(|j| floors[self.at(piece, j)]).collect(),
                    open: (0..len).map(|j| open[self.at(piece, j)]).collect(),
                    shut: (0..len)
                        .map(|j| bare[self.at(piece, j)] && !open[self.at(piece, j)])
                        .collect(),
                    beyond: [past(0), past(1)],
                },
            );
        }
    }
}

/// Phase 1 of underground railway generation: place the structural tunnel shell and rail
/// track.  Called during element processing (step 4) so that all non-AIR
/// blocks survive the underground stone fill in step 6.
///
/// Centerline points are collected into `rail_tunnel_points` for phase 2.
fn generate_rail_tunnel_shell(
    editor: &mut WorldEditor,
    element: &ProcessedWay,
    rail_tunnel_points: &mut Vec<RailTunnelPoint>,
    rail_joins: &RailJoins,
) {
    let cells = track_cells(element).0;
    let n = cells.len();
    if n == 0 {
        return;
    }
    let ends = rail_joins.ends(element.id);
    let lone;
    let bore = match rail_joins.tunnel(element.id) {
        Some(bore) => bore,
        None => {
            lone = plan_rail_tunnels(
                &[ProcessedElement::Way(element.clone())],
                editor,
                rail_joins,
            );
            match lone.get(&element.id) {
                Some(bore) => bore,
                None => return,
            }
        }
    };
    if bore.floors.len() != n {
        return;
    }
    let floors = &bore.floors;
    let stations = editor.stations();
    let in_hall: Vec<bool> = cells
        .iter()
        .map(|&(x, z)| {
            stations
                .as_ref()
                .and_then(|s| s.tunnel_pin(element.id, x, z))
                .is_some_and(|h| h.in_hall)
        })
        .collect();
    let shapes = rail_shapes(
        &cells,
        floors,
        ends[0]
            .beyond
            .first()
            .map(|&c| (c, bore.beyond[0].unwrap_or(floors[0]))),
        ends[1]
            .beyond
            .first()
            .map(|&c| (c, bore.beyond[1].unwrap_or(floors[n - 1]))),
    );
    // The shell stops at a portal's face, or it fills the open track's first cell outside. The
    // face is square to the track a few cells in, so a diagonal one does not notch its walls.
    let k = (2 * WALL_RADIUS as usize).min(n - 1);
    let faces = [0, 1].map(|e| {
        let (at, inner) = if e == 0 {
            (cells[0], cells[k])
        } else {
            (cells[n - 1], cells[n - 1 - k])
        };
        (ends[e].meets_surface && at != inner).then(|| PortalFace {
            at,
            out: step_towards(at, inner),
        })
    });

    for (i, &(bx, bz)) in cells.iter().enumerate() {
        let floor_y = floors[i];
        let ceil_y = floor_y + INTERIOR_HEIGHT + 1;
        // Lanterns are counted along the way, not the shared list, so they don't move with
        // how many tiles recorded the tunnel or in which order they merged.
        // A hall hollows, lights and walls the track itself: carving its bore too would eat
        // the shell of the next cell where that ramps out of the hall.
        if in_hall[i] {
            continue;
        }
        rail_tunnel_points.push((bx, bz, floor_y, i.is_multiple_of(LIGHT_INTERVAL)));

        // Safety: skip if the tunnel would go below world minimum.
        if floor_y <= crate::world_editor::min_y() {
            continue;
        }

        // Place tunnel shell (5x5 footprint, full height).
        // Interior positions deliberately get non-AIR blocks too so that
        // the ground fill (skip_existing: true) leaves them alone.
        // Wall/ceiling blocks get random cracked/mossy variants for variety.
        let near = faces_near(faces, i, n - 1, WALL_RADIUS);
        for dx in -WALL_RADIUS..=WALL_RADIUS {
            for dz in -WALL_RADIUS..=WALL_RADIUS {
                if beyond_portal(&near, bx + dx, bz + dz) {
                    continue;
                }
                let top = editor.get_ground_level(bx + dx, bz + dz);
                // In a portal's cutting the ground is its roof, or the sky, as it is wherever a
                // road or platform here lies lower than planned. Where the ground dips over the
                // bore further in, it stays shut.
                let cutting = bore.open[i] || (!bore.shut[i] && ceil_y >= top);
                for y in floor_y..=ceil_y {
                    let is_wall_or_ceiling =
                        dx.abs() == WALL_RADIUS || dz.abs() == WALL_RADIUS || y == ceil_y;
                    if cutting && is_wall_or_ceiling && y > floor_y && y >= top {
                        continue;
                    }

                    let block = if y == floor_y {
                        // Entire floor row: polished deepslate
                        POLISHED_DEEPSLATE
                    } else if is_wall_or_ceiling {
                        // Visible wall/ceiling: mix in cracked and mossy
                        rail_tunnel_shell_block(bx + dx, y, bz + dz)
                    } else {
                        // Interior placeholder (carved in phase 2)
                        STONE_BRICKS
                    };
                    editor.set_block_absolute(block, bx + dx, y, bz + dz, None, None);
                }
            }
        }
    }

    // The track goes in once every shell is up: on a slope a cell's floor or filler lies
    // where the next cell's rail goes, and the carve leaves floors and rails alone.
    let over: &[Block] = &[
        STONE_BRICKS,
        CRACKED_STONE_BRICKS,
        MOSSY_STONE_BRICKS,
        POLISHED_DEEPSLATE,
    ];
    for (i, &(bx, bz)) in cells.iter().enumerate() {
        let floor_y = floors[i];
        if floor_y <= crate::world_editor::min_y() {
            continue;
        }
        editor.set_block_absolute(POLISHED_DEEPSLATE, bx, floor_y, bz, Some(over), None);
        if lays_cell(&ends, n, i) {
            editor.set_block_absolute(shapes[i], bx, floor_y + 1, bz, Some(over), None);
        }
        editor.register_buried_rail(element.id, bx, bz, floor_y + 1);
    }
}

/// Leaves a crown hangs over a track with.
const GAUGE_LEAVES: &[Block] = &[
    OAK_LEAVES,
    BIRCH_LEAVES,
    SPRUCE_LEAVES,
    DARK_OAK_LEAVES,
    JUNGLE_LEAVES,
    ACACIA_LEAVES,
    CHERRY_LEAVES,
    MANGROVE_LEAVES,
    AZALEA_LEAVES,
    FLOWERING_AZALEA_LEAVES,
];
/// Cells either side of a rail a train fills: three wide, as the widest coach.
const GAUGE_HALF_WIDTH: i32 = 1;
/// Blocks over the rail a train fills, up to the contact wire.
const GAUGE_HEIGHT: i32 = CATENARY_WIRE_HEIGHT - 1;

/// Takes the crowns out of the space over every rail laid here, once the trees stand.
/// Trunks keep off the track (`StationIndex::keeps_trees_off`), so wood there is a branch;
/// the rail's own level is left alone, where a bridge deck next along has its sleepers.
pub fn clear_rail_gauge(editor: &mut WorldEditor, building_footprints: &CoordinateBitmap) {
    let leaves_and_wood: Vec<Block> = GAUGE_LEAVES
        .iter()
        .chain(crate::ground_decoration::WOOD)
        .copied()
        .collect();
    for (x, z, y) in editor.take_laid_rails() {
        // A shoreline can cross the last cell of a tramway. Where the
        // bed itself is water, carry it down like the adjoining quay.
        // Leave bridge decks and their chosen supports alone.
        if editor.get_block_absolute(x, y - 1, z) == Some(WATER)
            && editor
                .get_block_absolute(x, y, z)
                .is_some_and(is_rail_block)
            && editor.support_column(x, z).is_none()
        {
            editor.register_support_column(x, z, STONE_BRICKS);
        }
        for dx in -GAUGE_HALF_WIDTH..=GAUGE_HALF_WIDTH {
            for dz in -GAUGE_HALF_WIDTH..=GAUGE_HALF_WIDTH {
                if building_footprints.contains(x + dx, z + dz) {
                    continue;
                }
                for dy in 0..=GAUGE_HEIGHT {
                    // Wood under a rail is a sleeper of a deck climbing beside this one.
                    let sleeper = editor
                        .get_block_absolute(x + dx, y + dy + 1, z + dz)
                        .is_some_and(|b| b.name().ends_with("rail"));
                    let clears = if dy == 0 || sleeper {
                        GAUGE_LEAVES
                    } else {
                        &leaves_and_wood[..]
                    };
                    editor.set_block_absolute(AIR, x + dx, y + dy, z + dz, Some(clears), None);
                }
            }
        }
    }
}

/// What a rail bore may overwrite: its shell blocks and ground-fill stone, so it ends up hollow.
pub(crate) const RAIL_TUNNEL_CARVE: &[Block] = &[
    STONE_BRICKS,
    CRACKED_STONE_BRICKS,
    MOSSY_STONE_BRICKS,
    STONE,
];

/// Phase 2 of underground railway generation: carve the 3x3 air interior and place
/// ceiling lights.  Called AFTER ground generation so that the carved
/// air blocks are not overwritten by the underground stone fill.
///
/// Ways crossing or sharing a cell list it more than once. A point is carved only the
/// first time: carving just turns whitelisted blocks to air, and a lantern is never on the
/// whitelist, so a second carve changes nothing. Lanterns come flagged per way, so neither
/// order nor repeats matter.
pub fn carve_rail_tunnel_interior(
    editor: &mut WorldEditor,
    rail_tunnel_points: &[RailTunnelPoint],
) -> Vec<TunnelLight> {
    let carve_whitelist = RAIL_TUNNEL_CARVE;
    let mut carved: HashSet<(i32, i32)> = HashSet::with_capacity(rail_tunnel_points.len());
    let mut lights = Vec::new();
    for &(bx, bz, floor_y, lantern) in rail_tunnel_points {
        let first = carved.insert((bx, bz));
        if !first && !lantern {
            continue;
        }
        let ceil_y = floor_y + INTERIOR_HEIGHT + 1;

        if floor_y <= crate::world_editor::min_y() {
            continue;
        }

        if first {
            for dx in -AIR_RADIUS..=AIR_RADIUS {
                for dz in -AIR_RADIUS..=AIR_RADIUS {
                    let (x, z) = (bx + dx, bz + dz);
                    // A steep street can dip to the ceiling of a shallow
                    // bore. Leave its top course under a surface tram rail,
                    // keeping three blocks for the track and its headroom.
                    let roof = editor.get_block_absolute(x, ceil_y, z);
                    let top = ceil_y - i32::from(roof.is_some_and(is_rail_block));
                    for y in (floor_y + 1)..top {
                        // Skip the center rail block.
                        if dx == 0 && dz == 0 && y == floor_y + 1 {
                            continue;
                        }
                        editor.set_block_absolute(AIR, x, y, z, Some(carve_whitelist), None);
                    }
                    // A sloping street can form the ceiling partway down
                    // the outer wall. Check each course we carved beneath.
                    for y in (floor_y + 2)..=top {
                        secure_paving(editor, x, y, z);
                    }
                }
            }
        }

        // Periodic ceiling lighting, hung once every bore is carved: a neighbour under
        // higher ground carves a higher roof, and a road tunnel may cross this one.
        if lantern {
            lights.push(TunnelLight {
                x: bx,
                z: bz,
                lo: floor_y + 3,
                hi: ceil_y + 1,
            });
        }
    }
    lights
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::coordinate_system::geographic::LLBBox;
    use crate::element_processing::highways::hang_tunnel_lights;
    use crate::element_processing::highways::{
        build_highway_connectivity_map, HighwayConnectivityMap,
    };
    use crate::osm_parser::ProcessedNode;
    use std::path::PathBuf;

    /// The water carve finds a bore's roof by what it is built of, so it has to know
    /// every block of the shell.
    #[test]
    fn the_water_carve_knows_every_rail_shell_block() {
        use crate::water_depth::BORE_SHELL;
        for x in -30..30 {
            for y in -10..10 {
                for z in -30..30 {
                    assert!(BORE_SHELL.contains(&rail_tunnel_shell_block(x, y, z)));
                }
            }
        }
        // The floor, the interior placeholder.
        assert!(BORE_SHELL.contains(&POLISHED_DEEPSLATE) && BORE_SHELL.contains(&STONE_BRICKS));
    }

    /// Track along z from x = 0 to 79, tagged `railway=rail` and `tags`.
    fn track_along(id: u64, z: i32, tags: &[(&str, &str)]) -> ProcessedElement {
        let node = |i: u64, x: i32| ProcessedNode {
            id: id * 10 + i,
            tags: Default::default(),
            x,
            z,
        };
        let mut all: HashMap<String, String> = tags
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        all.entry("railway".into()).or_insert_with(|| "rail".into());
        ProcessedElement::Way(ProcessedWay {
            id,
            nodes: vec![node(0, 0), node(1, 79)],
            tags: all,
        })
    }

    #[test]
    fn track_opens_the_buildings_it_runs_into() {
        let xz = XZBBox::rect_from_xz_lengths(80.0, 80.0).unwrap();
        let mut footprints = CoordinateBitmap::new(&xz);
        for x in 20..=50 {
            for z in 20..=40 {
                footprints.set(x, z);
            }
        }
        let area: Vec<(i32, i32)> = (20..=50)
            .flat_map(|x| (20..=40).map(move |z| (x, z)))
            .collect();
        let through = |track: ProcessedElement| {
            collect_rail_passages(&[track], &xz, 1.0, &footprints).through(&area)
        };

        // A train's room either side of the track, and only inside the building.
        let rails = collect_rail_passages(&[track_along(1, 30, &[])], &xz, 1.0, &footprints);
        assert!(rails.cells.contains(35, 28) && rails.cells.contains(35, 32));
        assert!(!rails.cells.contains(35, 33) && !rails.cells.contains(10, 30));
        assert_eq!(rails.height, 6);
        assert_eq!(rails.through(&area), RailThrough::Into);

        // Mapped as passing under, along an edge, over it on a bridge, or long out of use.
        let under = track_along(2, 30, &[("tunnel", "building_passage")]);
        assert_eq!(through(under), RailThrough::Under);
        assert_eq!(through(track_along(3, 41, &[])), RailThrough::Clips);
        // Running past the wall (z = 41) a block or more clear of it.
        let past = collect_rail_passages(&[track_along(8, 43, &[])], &xz, 1.0, &footprints);
        assert!(past.cells.is_empty(), "track beside a building opens it");
        assert_eq!(
            through(track_along(4, 30, &[("bridge", "yes")])),
            RailThrough::None
        );
        assert_eq!(
            through(track_along(5, 30, &[("railway", "disused")])),
            RailThrough::None
        );

        // Higher at a bigger scale, at least as high as a road's passage at a small one.
        assert_eq!(
            collect_rail_passages(&[track_along(6, 30, &[])], &xz, 2.0, &footprints).height,
            11
        );
        assert_eq!(
            collect_rail_passages(&[track_along(7, 30, &[])], &xz, 0.5, &footprints).height,
            crate::element_processing::buildings::BUILDING_PASSAGE_HEIGHT
        );
    }

    fn test_editor(xzbbox: &XZBBox) -> WorldEditor<'_> {
        let llbbox = LLBBox::new(54.6, 9.9, 54.61, 9.91).unwrap();
        WorldEditor::new(PathBuf::from("/dev/null/unused"), xzbbox, llbbox)
    }

    // The same carve as before deduplication: every listed point, in order, then its lights.
    fn carve_every_point(editor: &mut WorldEditor, points: &[RailTunnelPoint]) {
        let wl: &[Block] = &[
            STONE_BRICKS,
            CRACKED_STONE_BRICKS,
            MOSSY_STONE_BRICKS,
            STONE,
        ];
        let mut lights = Vec::new();
        for &(bx, bz, floor_y, lantern) in points {
            let ceil_y = floor_y + INTERIOR_HEIGHT + 1;
            for dx in -AIR_RADIUS..=AIR_RADIUS {
                for dz in -AIR_RADIUS..=AIR_RADIUS {
                    for y in (floor_y + 1)..ceil_y {
                        if !(dx == 0 && dz == 0 && y == floor_y + 1) {
                            editor.set_block_absolute(AIR, bx + dx, y, bz + dz, Some(wl), None);
                        }
                    }
                }
            }
            if lantern {
                lights.push((bx, bz, floor_y, ceil_y));
            }
        }
        let lights: Vec<TunnelLight> = lights
            .into_iter()
            .map(
                |(x, z, floor_y, ceil_y): (i32, i32, i32, i32)| TunnelLight {
                    x,
                    z,
                    lo: floor_y + 3,
                    hi: ceil_y + 1,
                },
            )
            .collect();
        hang_tunnel_lights(editor, &lights);
    }

    // Tiles list a tunnel once each; carving each point once must build the same bore,
    // lanterns included.
    #[test]
    fn repeated_tunnel_points_carve_the_same_bore() {
        let xzbbox = XZBBox::rect_from_min_max(0, 0, 80, 80).unwrap();
        let line: Vec<RailTunnelPoint> = (20..=50)
            .map(|x| (x, 40))
            .chain((41..=60).map(|z| (50, z)))
            .enumerate()
            .map(|(i, (x, z))| (x, z, -8, i % LIGHT_INTERVAL == 0))
            .collect();
        // Two tiles' copies, the second starting mid-way, plus a stray repeat.
        let mut points = line.clone();
        points.extend_from_slice(&line[7..]);
        points.extend_from_slice(&line);
        points.push((33, 40, -8, false));

        let build = |carve: &dyn Fn(&mut WorldEditor)| {
            let mut editor = test_editor(&xzbbox);
            for x in 10..=70 {
                for z in 30..=70 {
                    let ground = editor.get_ground_level(x, z);
                    for y in ground - 12..ground {
                        let block = if (x + z) % 5 == 0 { RAIL } else { STONE };
                        editor.set_block_absolute(block, x, y, z, None, None);
                    }
                }
            }
            carve(&mut editor);
            let mut cells = Vec::new();
            for x in 10..=70 {
                for z in 30..=70 {
                    let ground = editor.get_ground_level(x, z);
                    for y in ground - 12..ground {
                        cells.push(editor.get_block_absolute(x, y, z).map(|b| b.id()));
                    }
                }
            }
            cells
        };
        let want = build(&|e| carve_every_point(e, &line));
        let got = build(&|e| {
            let lights = carve_rail_tunnel_interior(e, &points);
            hang_tunnel_lights(e, &lights);
        });
        assert_eq!(got, want);
        assert!(got.contains(&Some(SEA_LANTERN.id())));
    }

    // Under rising ground the next point carves its roof a block higher, through this
    // point's roof row; the light goes up to the roof that is left.
    #[test]
    fn tunnel_lanterns_hang_from_the_roof_left_after_carving() {
        let xzbbox = XZBBox::rect_from_min_max(0, 0, 60, 60).unwrap();
        let mut editor = test_editor(&xzbbox);
        for x in 25..=40 {
            for z in 30..=50 {
                editor.register_road_surface_y(x, z, 1);
            }
        }
        for x in 10..=40 {
            for z in 30..=50 {
                let ground = editor.get_ground_level(x, z);
                for y in ground - 12..ground {
                    editor.set_block_absolute(STONE, x, y, z, None, None);
                }
            }
        }
        let points: Vec<RailTunnelPoint> = (15..=35)
            .map(|x| (x, 40, editor.get_ground_level(x, 40) - 8, x == 24))
            .collect();
        let lights = carve_rail_tunnel_interior(&mut editor, &points);
        hang_tunnel_lights(&mut editor, &lights);
        let light = (-12..0)
            .find(|&y| editor.check_for_block_absolute(24, y, 40, Some(&[SEA_LANTERN]), None))
            .expect("the bore keeps its light");
        assert!(
            editor.block_exists_absolute(24, light + 1, 40),
            "the light at y={light} hangs in the air"
        );
    }

    #[test]
    fn crowns_over_a_track_are_cut_back_to_its_gauge() {
        let xzbbox = XZBBox::rect_from_min_max(0, 0, 40, 40).unwrap();
        let mut editor = test_editor(&xzbbox);
        editor.set_block_absolute(RAIL_EAST_WEST, 20, 1, 20, None, None);
        editor.register_rail(1, 20, 20, 1);
        for y in 1..=GAUGE_HEIGHT + 2 {
            for dz in -2..=2 {
                editor.set_block_absolute(OAK_LEAVES, 20, y, 20 + dz, None, None);
                editor.set_block_absolute(OAK_LEAVES, 21, y, 20 + dz, None, None);
            }
        }
        // A branch over the track, a deck's sleeper beside the rail and one a step up with its rail.
        editor.set_block_absolute(OAK_LOG, 20, 3, 21, None, Some(&[]));
        editor.set_block_absolute(OAK_LOG, 20, 1, 19, None, Some(&[]));
        editor.set_block_absolute(OAK_LOG, 21, 2, 19, None, Some(&[]));
        editor.set_block_absolute(RAIL_EAST_WEST, 21, 3, 19, None, Some(&[]));
        let mut houses = CoordinateBitmap::new(&xzbbox);
        houses.set(21, 21);
        clear_rail_gauge(&mut editor, &houses);

        let open = |e: &WorldEditor, x: i32, y: i32, z: i32| {
            e.get_block_absolute(x, y, z).is_none_or(|b| b == AIR)
        };
        assert_eq!(editor.get_block_absolute(20, 1, 20), Some(RAIL_EAST_WEST));
        for dz in -1..=1 {
            assert!((2..=1 + GAUGE_HEIGHT).all(|y| open(&editor, 20, y, 20 + dz)));
        }
        assert!(!open(&editor, 20, 2 + GAUGE_HEIGHT, 20));
        assert!(!open(&editor, 20, 3, 22));
        assert!(open(&editor, 20, 1, 21) && !open(&editor, 20, 1, 19));
        assert_eq!(editor.get_block_absolute(21, 2, 19), Some(OAK_LOG));
        assert!(!open(&editor, 21, 3, 21) && open(&editor, 21, 3, 20));
        assert!(editor.take_laid_rails().is_empty());
    }

    #[test]
    fn a_shallow_bore_keeps_the_tram_and_street_above_it_supported() {
        let area = XZBBox::rect_from_min_max(0, 0, 40, 40).unwrap();
        let mut editor = test_editor(&area);
        let floor = -INTERIOR_HEIGHT - 1;
        for (x, surface) in [
            (19, GRAY_CONCRETE_POWDER),
            (20, RAIL_EAST_WEST),
            (21, GRAVEL),
        ] {
            editor.set_block_absolute(surface, x, 0, 20, None, None);
            for y in floor + 1..0 {
                editor.set_block_absolute(STONE_BRICKS, x, y, 20, None, None);
            }
        }
        editor.set_block_absolute(RAIL_NORTH_SOUTH, 20, floor + 1, 20, None, Some(&[]));
        editor.set_block_absolute(GRAY_CONCRETE_POWDER, 19, -1, 21, None, None);
        editor.set_block_absolute(STONE_BRICKS, 19, -2, 21, None, None);
        editor.set_block_absolute(GRAVEL, 21, -2, 21, None, None);
        editor.set_block_absolute(STONE_BRICKS, 21, -3, 21, None, None);
        carve_rail_tunnel_interior(&mut editor, &[(20, 20, floor, false)]);
        assert_eq!(editor.get_block_absolute(21, -2, 21), Some(ANDESITE));
        assert!(!editor.block_exists_absolute(21, -3, 21));
        assert_eq!(editor.get_block_absolute(19, -1, 21), Some(CYAN_TERRACOTTA));
        assert_eq!(editor.get_block_absolute(20, 0, 20), Some(RAIL_EAST_WEST));
        assert_eq!(editor.get_block_absolute(20, -1, 20), Some(STONE_BRICKS));
        assert_eq!(editor.get_block_absolute(19, 0, 20), Some(CYAN_TERRACOTTA));
        assert_eq!(editor.get_block_absolute(21, 0, 20), Some(ANDESITE));
        assert_eq!(
            editor.get_block_absolute(20, floor + 1, 20),
            Some(RAIL_NORTH_SOUTH)
        );
        for x in 19..=21 {
            for y in floor + 2..=-2 {
                assert!(!editor.block_exists_absolute(x, y, 20));
            }
        }
    }

    #[test]
    fn a_rail_over_water_gets_a_footing_but_a_bridge_keeps_its_span() {
        let area = XZBBox::rect_from_min_max(0, 0, 40, 40).unwrap();
        let mut editor = test_editor(&area);
        for x in 0..=3 {
            editor.set_block_absolute(WATER, x, 0, 20, None, None);
            editor.set_block_absolute(WATER, x, -1, 20, None, None);
            let rail = if x == 1 { 3 } else { 1 };
            if x != 2 {
                editor.set_block_absolute(RAIL_EAST_WEST, x, rail, 20, None, None);
            }
            editor.register_rail(1, x, 20, rail);
        }
        editor.set_block_absolute(OAK_LOG, 1, 2, 20, None, None);
        editor.register_support_column(3, 20, STONE);
        clear_rail_gauge(&mut editor, &CoordinateBitmap::new(&area));
        crate::water_depth::pierce_support_columns(&mut editor);
        for (x, expected) in [(0, STONE_BRICKS), (1, WATER), (2, WATER), (3, STONE)] {
            for y in -1..=0 {
                assert_eq!(editor.get_block_absolute(x, y, 20), Some(expected));
            }
        }
    }

    #[test]
    fn existing_gravel_follows_the_inner_shoulder_but_preserves_crossings() {
        let area = XZBBox::rect_from_min_max(0, 0, 40, 40).unwrap();
        for bed in [-2, 2] {
            let mut editor = test_editor(&area);
            for x in 10..=20 {
                editor.register_ballast(x, 20, bed);
                for z in 21..=22 {
                    editor.set_block_absolute(GRAVEL, x, 0, z, None, None);
                }
            }
            editor.register_road_surface_y(12, 21, 0);
            editor.set_block_absolute(OAK_FENCE, 13, 1, 21, None, None);
            editor.set_block_absolute(STONE_BRICKS, 17, -1, 21, None, None);
            let mut paths = CoordinateBitmap::new(&area);
            paths.set(18, 22);
            editor.set_mapped_paths(std::sync::Arc::new(paths));
            lay_ballast(&mut editor, &CoordinateBitmap::new(&area));
            assert_eq!(editor.get_block_absolute(15, bed, 21), Some(GRAVEL));
            assert_eq!(editor.surface_override(15, 21), Some(bed));
            assert_eq!(editor.get_block_absolute(15, 0, 21), None);
            assert_eq!(editor.get_block_absolute(17, -1, 21), Some(STONE_BRICKS));
            if bed < 0 {
                assert_eq!(editor.get_block_absolute(17, 0, 21), Some(GRAVEL));
                assert_eq!(editor.surface_override(17, 21), None);
            }
            assert_eq!(editor.get_block_absolute(15, bed / 2, 22), Some(GRAVEL));
            assert_eq!(editor.get_block_absolute(15, 0, 22), None);
            for (x, z) in [(12, 21), (13, 21), (18, 22)] {
                assert_eq!(editor.get_block_absolute(x, 0, z), Some(GRAVEL));
                assert_eq!(editor.get_block_absolute(x, bed, z), None);
            }
        }
    }

    #[test]
    fn open_track_lies_in_ballast_and_leaves_what_is_beside_it() {
        let xzbbox = XZBBox::rect_from_min_max(0, 0, 80, 80).unwrap();
        let lay = |tags: &[(&str, &str)]| {
            let mut editor = test_editor(&xzbbox);
            let mut houses = CoordinateBitmap::new(&xzbbox);
            houses.set(30, 51);
            editor.set_block_absolute(GRAY_CONCRETE_POWDER, 35, 0, 51, None, None);
            editor.set_block_absolute(GRASS_BLOCK, 40, 0, 51, None, None);
            editor.set_block_absolute(TALL_GRASS_BOTTOM, 40, 1, 51, None, None);
            editor.set_block_absolute(TALL_GRASS_TOP, 40, 2, 51, None, None);
            editor.set_block_absolute(OAK_FENCE, 45, 1, 51, None, None);
            let way = straight_rail(tags);
            run(&mut editor, &way, &CoordinateBitmap::new(&xzbbox));
            lay_ballast(&mut editor, &houses);
            editor
        };
        let editor = lay(&[("railway", "rail")]);
        let at = |x: i32, z: i32| editor.get_block_absolute(x, 0, z);
        assert!((48..=52).all(|z| at(25, z) == Some(GRAVEL)));
        assert!(at(25, 47) != Some(GRAVEL) && at(25, 53) != Some(GRAVEL));
        assert!(at(30, 51) != Some(GRAVEL), "house");
        assert_eq!(at(35, 51), Some(GRAY_CONCRETE_POWDER));
        assert_eq!(at(40, 51), Some(GRAVEL));
        for y in [1, 2] {
            assert!(editor
                .get_block_absolute(40, y, 51)
                .is_none_or(|b| b == AIR));
        }
        assert!(at(45, 51) != Some(GRAVEL), "fence");

        // A track cut into a lawn already laid takes the ground beside it down with it.
        let mut editor = test_editor(&xzbbox);
        editor.set_block_absolute(GRASS_BLOCK, 25, 0, 51, None, None);
        for x in 20..=60 {
            editor.register_ballast(x, 50, -1);
        }
        lay_ballast(&mut editor, &CoordinateBitmap::new(&xzbbox));
        assert_eq!(editor.get_block_absolute(25, -1, 51), Some(GRAVEL));
        assert!(editor
            .get_block_absolute(25, 0, 51)
            .is_none_or(|b| b == AIR));
        assert_eq!(editor.surface_override(25, 51), Some(-1));

        // On a bank the bed ends at the edge, and what grows below it stays.
        let mut editor = test_editor(&xzbbox);
        editor.set_block_absolute(GRASS_BLOCK, 25, 0, 52, None, None);
        editor.set_block_absolute(TALL_GRASS_BOTTOM, 25, 1, 52, None, None);
        editor.set_block_absolute(TALL_GRASS_TOP, 25, 2, 52, None, None);
        for x in 20..=60 {
            editor.register_ballast(x, 50, 1);
        }
        lay_ballast(&mut editor, &CoordinateBitmap::new(&xzbbox));
        assert_eq!(editor.get_block_absolute(25, 1, 51), Some(GRAVEL));
        assert_eq!(editor.get_block_absolute(25, 0, 52), Some(GRASS_BLOCK));
        assert_eq!(
            editor.get_block_absolute(25, 1, 52),
            Some(TALL_GRASS_BOTTOM)
        );

        for bare in [
            &[("railway", "tram")][..],
            &[("railway", "rail"), ("railway:ballastless", "yes")],
            &[("railway", "rail"), ("surface", "asphalt")],
        ] {
            assert!(lay(bare).get_block_absolute(25, 0, 51) != Some(GRAVEL));
        }
    }

    // A straight east-west rail from x=20 to x=60 at z=50 (so cell index == x - 20).
    fn straight_rail(tags: &[(&str, &str)]) -> ProcessedWay {
        let mut t = HashMap::new();
        for (k, v) in tags {
            t.insert(k.to_string(), v.to_string());
        }
        ProcessedWay {
            id: 1,
            nodes: vec![
                ProcessedNode {
                    id: 1,
                    tags: Default::default(),
                    x: 20,
                    z: 50,
                },
                ProcessedNode {
                    id: 2,
                    tags: Default::default(),
                    x: 60,
                    z: 50,
                },
            ],
            tags: t,
        }
    }

    fn run_collecting_tunnel_points(
        editor: &mut WorldEditor,
        way: &ProcessedWay,
        rail_mask: &CoordinateBitmap,
    ) -> Vec<RailTunnelPoint> {
        run_joined(editor, way, rail_mask, &RailJoins::default())
    }

    fn run_joined(
        editor: &mut WorldEditor,
        way: &ProcessedWay,
        rail_mask: &CoordinateBitmap,
        joins: &RailJoins,
    ) -> Vec<RailTunnelPoint> {
        let clear = CoordinateBitmap::new(rail_mask_bbox());
        let mut rail_tunnel_points = Vec::new();
        let outlines = BridgeOutlineIndex::build(&[]);
        let structures =
            BridgeStructureMap::build(&[], editor, &HighwayConnectivityMap::new(), &outlines, 1.0);
        generate_railways(
            editor,
            way,
            &mut rail_tunnel_points,
            &outlines,
            &structures,
            &BridgeSurfaceMap::empty(),
            &clear,
            &clear,
            rail_mask,
            joins,
        );
        rail_tunnel_points
    }

    fn run(editor: &mut WorldEditor, way: &ProcessedWay, rail_mask: &CoordinateBitmap) {
        let _ = run_collecting_tunnel_points(editor, way, rail_mask);
    }

    #[test]
    fn a_tracks_bed_reaches_its_ballast_and_no_further() {
        let bbox = rail_mask_bbox();
        let el = |tags: &[(&str, &str)]| ProcessedElement::Way(straight_rail(tags));
        let bed = collect_rail_bed(
            &[el(&[("railway", "rail")])],
            bbox,
            BALLAST_REACH,
            is_at_grade_track,
        );
        assert!(bed.contains(40, 50) && bed.contains(40, 50 + BALLAST_REACH));
        assert!(!bed.contains(40, 50 + BALLAST_REACH + 1));
        // What keeps streams off the tracks: every kind of them, electrified or not.
        let on_ground = |tags: &[(&str, &str)], joins: &RailJoins| {
            let bed = collect_rail_bed(&[el(tags)], bbox, 1, |w| lies_on_ground(w, joins));
            assert!(!bed.contains(40, 52), "{tags:?}");
            bed.contains(40, 51)
        };
        let by_tags = RailJoins::default();
        for kind in ["rail", "tram", "light_rail", "narrow_gauge"] {
            assert!(on_ground(&[("railway", kind)], &by_tags), "{kind}");
        }
        assert!(!on_ground(
            &[("railway", "rail"), ("bridge", "yes")],
            &by_tags
        ));
        // A tunnel counts only where it is laid open.
        let tunnel = [("railway", "rail"), ("tunnel", "yes")];
        assert!(!on_ground(&tunnel, &by_tags));
        let opened = RailJoins::build(&[el(&tunnel)], |_| Some(TrackLevel::Surface));
        assert!(on_ground(&tunnel, &opened));
        let bridge_too = [("railway", "rail"), ("tunnel", "yes"), ("bridge", "yes")];
        assert!(on_ground(&bridge_too, &opened));
        // Track in a tunnel or on a bridge lays no ballast on the ground.
        for tags in [
            &[("railway", "rail"), ("tunnel", "yes")][..],
            &[("railway", "rail"), ("bridge", "yes")][..],
        ] {
            assert!(
                collect_rail_bed(&[el(tags)], bbox, BALLAST_REACH, is_at_grade_track).is_empty()
            );
        }
    }

    fn rail_mask_bbox() -> &'static XZBBox {
        use std::sync::OnceLock;
        static BBOX: OnceLock<XZBBox> = OnceLock::new();
        BBOX.get_or_init(|| XZBBox::rect_from_xz_lengths(200.0, 120.0).unwrap())
    }

    /// Every rail in a box, as (cell, rail y, block).
    fn laid_rails(
        editor: &WorldEditor,
        x0: i32,
        z0: i32,
        x1: i32,
        z1: i32,
    ) -> Vec<((i32, i32), i32, Block)> {
        let mut out = Vec::new();
        for x in x0..=x1 {
            for z in z0..=z1 {
                for y in -12..12 {
                    if let Some(b) = editor
                        .get_block_absolute(x, y, z)
                        .filter(|&b| is_rail_block(b))
                    {
                        out.push(((x, z), y, b));
                    }
                }
            }
        }
        out
    }

    #[test]
    fn street_track_takes_a_road_step_on_the_straight_not_on_the_bend() {
        let xzbbox = XZBBox::rect_from_min_max(0, 0, 80, 80).unwrap();
        let mut editor = test_editor(&xzbbox);
        // The road climbs a block right where the track turns from east to south.
        let road = |z: i32| i32::from(z > 40);
        for x in 10..=30 {
            editor.register_road_surface_y(x, 40, road(40));
            editor.set_block_absolute(GRAY_CONCRETE, x, road(40), 40, None, None);
        }
        for z in 41..=60 {
            editor.register_road_surface_y(30, z, road(z));
            editor.set_block_absolute(GRAY_CONCRETE, 30, road(z), z, None, None);
        }
        let mut way = straight_rail(&[("railway", "tram")]);
        way.nodes[0].x = 10;
        way.nodes[0].z = 40;
        way.nodes[1].x = 30;
        way.nodes[1].z = 40;
        let mut corner = way.nodes[1].clone();
        corner.id = 3;
        corner.z = 60;
        way.nodes.push(corner);
        run(&mut editor, &way, &CoordinateBitmap::new(&xzbbox));
        let laid = laid_rails(&editor, 0, 0, 80, 80);
        assert_eq!(laid.len(), 41);
        assert_eq!(crate::element_processing::rail_track::loose_ends(&laid), 2);
    }

    #[test]
    fn rail_heights_come_from_the_tile_that_owns_each_cell() {
        let xzbbox = XZBBox::rect_from_xz_lengths(200.0, 120.0).unwrap();
        let way = straight_rail(&[("railway", "tram")]);
        let record = |order: [bool; 2]| {
            let heights = crate::world_editor::RailHeights::default();
            for east in order {
                let mut editor = test_editor(&xzbbox);
                editor.set_rail_heights(std::sync::Arc::clone(&heights));
                if east {
                    editor.set_strict_bounds(40, 0, 200, 120);
                    // Only the east tile has the street the tram runs up onto.
                    for x in 45..=60 {
                        editor.register_road_surface_y(x, 50, 1);
                        editor.set_block_absolute(GRAY_CONCRETE, x, 1, 50, None, None);
                    }
                } else {
                    editor.set_strict_bounds(0, 0, 39, 120);
                }
                run(&mut editor, &way, &CoordinateBitmap::new(&xzbbox));
            }
            std::sync::Arc::try_unwrap(heights)
                .unwrap()
                .into_inner()
                .unwrap()
        };
        let a = record([false, true]);
        assert_eq!(a.len(), 41);
        assert_eq!(a, record([true, false]));
        assert_eq!(a[&(1, 60, 50)], 2);
    }

    #[test]
    fn one_world_areas_either_side_of_an_edge_lay_one_joined_track() {
        // A diagonal up a slope, from one area into the next at x = 100.
        let mut laid = Vec::new();
        // The edge cells (99, 99) and (100, 99) round to 8 and 9; both areas read past their own.
        let heights = (0..200)
            .map(|z| (0..200).map(|x| (x + z + 14) as f32 / 25.0).collect())
            .collect();
        let ground =
            std::sync::Arc::new(crate::ground::Ground::new_elevation_test(heights, 200, 200));
        for (x0, x1) in [(0, 99), (100, 199)] {
            let area = XZBBox::rect_from_min_max(x0, 0, x1, 199).unwrap();
            let mut editor = test_editor(&area);
            editor.set_ground(std::sync::Arc::clone(&ground));
            editor.set_ground_origin(0, 0);
            // Each clipped 64 blocks past its own area.
            let mut way = straight_rail(&[("railway", "rail")]);
            let (from, to) = ((x0 - 64).max(0), (x1 + 64).min(199));
            (way.nodes[0].x, way.nodes[0].z) = (from, from);
            (way.nodes[1].x, way.nodes[1].z) = (to, to);
            let mut joins = RailJoins::default();
            joins.meet_at_edge_of(area.clone());
            run_joined(&mut editor, &way, &CoordinateBitmap::new(&area), &joins);
            laid.extend(laid_rails(&editor, x0, 0, x1, 199));
        }
        assert_eq!(crate::element_processing::rail_track::loose_ends(&laid), 2);
    }

    #[test]
    fn a_rail_goes_through_leaves_hanging_over_the_track() {
        let xzbbox = XZBBox::rect_from_xz_lengths(200.0, 120.0).unwrap();
        let mut editor = test_editor(&xzbbox);
        for x in 30..=40 {
            editor.set_block_absolute(OAK_LEAVES, x, 1, 50, None, None);
        }
        let way = straight_rail(&[("railway", "rail")]);
        run(&mut editor, &way, &CoordinateBitmap::new(&xzbbox));
        for x in 20..=60 {
            assert!(
                editor.check_for_block_absolute(x, 1, 50, Some(&[RAIL_EAST_WEST]), None),
                "no rail at {x}"
            );
        }
    }

    #[test]
    fn electrified_rail_gets_catenary_over_a_plain_rail() {
        let xzbbox = XZBBox::rect_from_xz_lengths(200.0, 120.0).unwrap();
        let mut editor = test_editor(&xzbbox);
        let way = straight_rail(&[
            ("railway", "rail"),
            ("usage", "main"),
            ("electrified", "contact_line"),
        ]);
        run(&mut editor, &way, &CoordinateBitmap::new(&xzbbox));

        assert!(
            editor.check_for_block(20, 1, 50, Some(&[RAIL_EAST_WEST])),
            "plain vanilla rail"
        );
        assert!(
            !editor.check_for_block(20, 0, 49, Some(&[ANVIL])),
            "no decorative rails"
        );
        assert!(
            editor.check_for_block(20, CATENARY_WIRE_HEIGHT, 50, Some(&[CHAIN_X])),
            "contact wire"
        );
        assert!(
            editor.check_for_block(20, 3, 53, Some(&[COBBLESTONE_WALL])),
            "mast column"
        );
        assert!(
            editor.check_for_block(20, 0, 53, Some(&[GRAY_CONCRETE])),
            "mast foundation"
        );
    }

    #[test]
    fn catenary_wire_of_a_mapped_line_up_a_slope_is_one_piece() {
        let xzbbox = XZBBox::rect_from_xz_lengths(120.0, 100.0).unwrap();
        let mut editor = test_editor(&xzbbox);
        // Ground rising one block in four along the line.
        let heights = vec![(0..120).map(|x| (x / 4) as f32).collect(); 100];
        let ground = crate::ground::Ground::new_elevation_test(heights, 120, 100);
        editor.set_ground(std::sync::Arc::new(ground));
        let mut way = straight_rail(&[("railway", "rail"), ("electrified", "contact_line")]);
        way.nodes[1].z = 70;
        run(&mut editor, &way, &CoordinateBitmap::new(&xzbbox));
        // The wire cells over the line, without the masts beside it.
        let points = build_smoothed_centerline(&way);
        let mut all = Vec::new();
        for &(x, z) in &points {
            let chain = |&y: &i32| {
                let links: &[Block] = &[CHAIN_X, CHAIN_Y, CHAIN_Z];
                editor.check_for_block_absolute(x, y, z, Some(links), None)
            };
            all.extend((-10..60).filter(chain).map(|y| (x, y, z)));
        }
        assert!(all.len() >= points.len(), "no wire");
        let mut seen = vec![all[0]];
        let mut next = 0;
        while let Some(&(x, y, z)) = seen.get(next) {
            next += 1;
            for &(a, b, c) in &all {
                if (a - x).abs() + (b - y).abs() + (c - z).abs() == 1 && !seen.contains(&(a, b, c))
                {
                    seen.push((a, b, c));
                }
            }
        }
        let n = all.len();
        assert_eq!(seen.len(), n, "the wire is in pieces");
    }

    #[test]
    fn tram_gets_no_catenary() {
        let xzbbox = XZBBox::rect_from_xz_lengths(200.0, 120.0).unwrap();
        let mut editor = test_editor(&xzbbox);
        let way = straight_rail(&[("railway", "tram"), ("electrified", "contact_line")]);
        run(&mut editor, &way, &CoordinateBitmap::new(&xzbbox));

        assert!(
            editor.check_for_block(20, 1, 50, Some(&[RAIL_EAST_WEST])),
            "tram keeps its rail"
        );
        assert!(
            !editor.check_for_block(20, CATENARY_WIRE_HEIGHT, 50, Some(&[CHAIN_X, CHAIN_Z])),
            "catenary is heavy-rail only"
        );
    }

    #[test]
    fn heavy_rail_tunnel_builds_and_carves_an_underground_track() {
        let xzbbox = XZBBox::rect_from_xz_lengths(200.0, 120.0).unwrap();
        let mut editor = test_editor(&xzbbox);
        let way = straight_rail(&[("railway", "rail"), ("tunnel", "yes")]);

        let rail_tunnel_points =
            run_collecting_tunnel_points(&mut editor, &way, &CoordinateBitmap::new(&xzbbox));
        assert_eq!(rail_tunnel_points.len(), 41, "tunnel centerline collected");

        carve_rail_tunnel_interior(&mut editor, &rail_tunnel_points);

        let floor_y = -RAIL_TUNNEL_DEPTH - INTERIOR_HEIGHT - 1;
        assert!(
            editor.check_for_block_absolute(20, floor_y + 1, 50, Some(&[RAIL_EAST_WEST]), None,),
            "rail is preserved on the tunnel floor"
        );
        assert!(
            !editor.check_for_block_absolute(
                24,
                floor_y + 2,
                50,
                Some(&[
                    STONE,
                    STONE_BRICKS,
                    CRACKED_STONE_BRICKS,
                    MOSSY_STONE_BRICKS,
                ]),
                None,
            ),
            "tunnel interior is carved after shell placement"
        );
        assert!(
            editor.check_for_block_absolute(
                24,
                floor_y + 2,
                52,
                Some(&[STONE_BRICKS, CRACKED_STONE_BRICKS, MOSSY_STONE_BRICKS]),
                None,
            ),
            "tunnel wall remains around the carved interior"
        );
        assert!(
            !editor.check_for_block(24, 1, 50, Some(&[RAIL_EAST_WEST])),
            "tunnel rail is not rendered at grade"
        );
    }

    #[test]
    fn a_tunnel_under_low_ground_keeps_every_rail_above_the_world_floor() {
        let xzbbox = XZBBox::rect_from_xz_lengths(200.0, 120.0).unwrap();
        let mut editor = test_editor(&xzbbox);
        // Too little ground for the usual depth, just enough to cover the bore.
        let low = crate::world_editor::min_y() + 7;
        for x in 0..=80 {
            for z in 40..=60 {
                editor.register_road_surface_y(x, z, low);
            }
        }
        // Two tunnel ways that join underground.
        let first = straight_rail(&[("railway", "subway"), ("tunnel", "yes")]);
        let mut second = first.clone();
        second.id = 2;
        second.nodes[0] = first.nodes[1].clone();
        second.nodes[1].id = 3;
        second.nodes[1].x = 80;
        let elements = vec![
            ProcessedElement::Way(first.clone()),
            ProcessedElement::Way(second.clone()),
        ];
        let joins = RailJoins::build(&elements, track_level);
        let mask = CoordinateBitmap::new(&xzbbox);
        let mut points = run_joined(&mut editor, &first, &mask, &joins);
        points.extend(run_joined(&mut editor, &second, &mask, &joins));
        assert_eq!(points.len(), 41 + 21);
        for &(x, z, floor, _) in &points {
            assert!(floor > crate::world_editor::min_y());
            assert!(
                editor.check_for_block_absolute(x, floor + 1, z, Some(&[RAIL_EAST_WEST]), None),
                "no rail at {x}"
            );
        }
    }

    #[test]
    fn a_tunnel_climbs_out_to_meet_the_track_at_its_portal() {
        let xzbbox = XZBBox::rect_from_xz_lengths(200.0, 120.0).unwrap();
        let mut editor = test_editor(&xzbbox);
        let open = straight_rail(&[("railway", "rail")]);
        let mut tunnel = straight_rail(&[("railway", "rail"), ("tunnel", "yes")]);
        tunnel.id = 2;
        tunnel.nodes[0] = open.nodes[1].clone();
        tunnel.nodes[1].id = 3;
        tunnel.nodes[1].x = 140;
        let elements = vec![
            ProcessedElement::Way(open.clone()),
            ProcessedElement::Way(tunnel.clone()),
        ];
        let joins = RailJoins::build(&elements, track_level);
        let mask = CoordinateBitmap::new(&xzbbox);
        let mut points = run_joined(&mut editor, &open, &mask, &joins);
        points.extend(run_joined(&mut editor, &tunnel, &mask, &joins));
        carve_rail_tunnel_interior(&mut editor, &points);
        let laid = laid_rails(&editor, 0, 0, 199, 119);
        assert_eq!(laid.len(), 41 + 80);
        assert_eq!(crate::element_processing::rail_track::loose_ends(&laid), 2);
        // Level with the open track at the portal, down a ramp, at its full depth further in.
        assert!(laid.contains(&((60, 50), 1, RAIL_EAST_WEST)));
        let at = |x: i32| laid.iter().find(|l| l.0 == (x, 50)).unwrap().1;
        assert!(at(68) >= -1, "{} eight cells in", at(68));
        let deepest = laid.iter().map(|l| l.1).min().unwrap();
        assert_eq!(deepest, -RAIL_TUNNEL_DEPTH - INTERIOR_HEIGHT);
    }

    /// Track along z = 50 from node `a` at `x0` to node `b` at `x1`.
    fn rail_between(
        id: u64,
        (x0, a): (i32, u64),
        (x1, b): (i32, u64),
        tags: &[(&str, &str)],
    ) -> ProcessedWay {
        let mut way = straight_rail(tags);
        way.id = id;
        (way.nodes[0].x, way.nodes[0].id) = (x0, a);
        (way.nodes[1].x, way.nodes[1].id) = (x1, b);
        way
    }

    /// Plans, lays and bores `ways` as a run does.
    fn lay_planned(editor: &mut WorldEditor, ways: &[ProcessedWay], area: Option<&XZBBox>) {
        let elements: Vec<ProcessedElement> =
            ways.iter().cloned().map(ProcessedElement::Way).collect();
        let mut joins = RailJoins::build(&elements, track_level);
        if let Some(area) = area {
            joins.meet_at_edge_of(area.clone());
        }
        joins.set_tunnels(plan_rail_tunnels(&elements, editor, &joins));
        let mask = CoordinateBitmap::new(rail_mask_bbox());
        let mut points = Vec::new();
        for way in ways {
            points.extend(run_joined(editor, way, &mask, &joins));
        }
        carve_rail_tunnel_interior(editor, &points);
    }

    /// The rail's height at each x along z = 50.
    fn rail_ys(editor: &WorldEditor, xs: std::ops::RangeInclusive<i32>) -> Vec<i32> {
        rail_ys_at(editor, xs, 50)
    }

    fn rail_ys_at(editor: &WorldEditor, xs: std::ops::RangeInclusive<i32>, z: i32) -> Vec<i32> {
        xs.map(|x| {
            (-64..120)
                .find(|&y| {
                    editor
                        .get_block_absolute(x, y, z)
                        .is_some_and(is_rail_block)
                })
                .unwrap_or_else(|| panic!("no rail at ({x}, {z})"))
        })
        .collect()
    }

    #[test]
    fn two_tracks_in_one_bore_keep_one_level() {
        let xzbbox = XZBBox::rect_from_xz_lengths(200.0, 120.0).unwrap();
        let mut editor = test_editor(&xzbbox);
        // A slope across the line puts the second track's portals four blocks higher.
        for x in -10..210 {
            for z in 40..=66 {
                let hill = if (21..180).contains(&x) { 40 } else { 0 };
                editor.register_road_surface_y(x, z, hill + (z - 50).max(0));
            }
        }
        let mut ways = Vec::new();
        for (base, z) in [(0, 50), (10, 54)] {
            let along = |id: u64, (x0, a): (i32, u64), (x1, b): (i32, u64), tags| {
                let mut way = rail_between(id + base, (x0, a + base), (x1, b + base), tags);
                way.nodes.iter_mut().for_each(|n| n.z = z);
                way
            };
            ways.push(along(1, (0, 1), (20, 2), OPEN));
            ways.push(along(2, (20, 2), (180, 3), TUNNEL));
            ways.push(along(3, (180, 3), (199, 4), OPEN));
        }
        lay_planned(&mut editor, &ways, None);
        let (a, b) = (
            rail_ys_at(&editor, 20..=180, 50),
            rail_ys_at(&editor, 20..=180, 54),
        );
        assert_eq!((a[0], b[0]), (1, 5));
        assert_eq!(a[40..=120], b[40..=120]);
    }

    fn hill_editor(xzbbox: &XZBBox, hill: impl Fn(i32) -> i32) -> WorldEditor<'_> {
        let mut editor = test_editor(xzbbox);
        for x in -10..210 {
            for z in 40..=60 {
                editor.register_road_surface_y(x, z, hill(x));
            }
        }
        editor
    }

    const TUNNEL: &[(&str, &str)] = &[("railway", "rail"), ("tunnel", "yes")];
    const OPEN: &[(&str, &str)] = &[("railway", "rail")];

    #[test]
    fn a_tunnel_split_into_ways_keeps_one_grade_under_a_hill() {
        let xzbbox = XZBBox::rect_from_xz_lengths(200.0, 120.0).unwrap();
        let mut editor = hill_editor(&xzbbox, |x| (40 - (x - 100).abs() * 3 / 5).max(0));
        let ways = [
            rail_between(1, (0, 1), (20, 2), OPEN),
            rail_between(2, (20, 2), (100, 3), TUNNEL),
            rail_between(3, (180, 4), (100, 3), TUNNEL),
            rail_between(4, (180, 4), (199, 5), OPEN),
        ];
        lay_planned(&mut editor, &ways, None);
        let ys = rail_ys(&editor, 0..=199);
        assert!(ys.iter().all(|&y| y == 1), "{ys:?}");
        assert!(
            editor.check_for_block_absolute(100, INTERIOR_HEIGHT + 1, 50, Some(SHELL), None),
            "no roof under the top of the hill"
        );
    }

    #[test]
    fn a_tunnel_rises_at_one_grade_between_portals_at_different_heights() {
        let xzbbox = XZBBox::rect_from_xz_lengths(200.0, 120.0).unwrap();
        let ground = |x: i32| {
            if x <= 20 {
                0
            } else if x >= 180 {
                16
            } else {
                60 - (x - 100).abs() / 3
            }
        };
        let mut editor = hill_editor(&xzbbox, ground);
        let ways = [
            rail_between(1, (0, 1), (20, 2), OPEN),
            rail_between(2, (20, 2), (180, 3), TUNNEL),
            rail_between(3, (180, 3), (199, 4), OPEN),
        ];
        lay_planned(&mut editor, &ways, None);
        let ys = rail_ys(&editor, 20..=180);
        assert!(ys.windows(2).all(|w| w[1] >= w[0]), "dips: {ys:?}");
        // Steps of one block no closer than seven cells, as a 1 in 10 grade spreads them.
        let steps: Vec<usize> = (1..ys.len()).filter(|&i| ys[i] != ys[i - 1]).collect();
        assert_eq!(steps.len(), 16);
        assert!(steps.windows(2).all(|w| w[1] - w[0] >= 7), "{steps:?}");
    }

    #[test]
    fn a_tunnel_cut_off_by_the_area_keeps_level_with_its_portal() {
        let xzbbox = XZBBox::rect_from_xz_lengths(200.0, 120.0).unwrap();
        let mut editor = hill_editor(&xzbbox, |x| ((x - 40) * 2 / 5).max(0));
        let ways = [
            rail_between(1, (0, 1), (20, 2), OPEN),
            rail_between(2, (20, 2), (199, 3), TUNNEL),
        ];
        lay_planned(&mut editor, &ways, None);
        let ys = rail_ys(&editor, 0..=199);
        assert!(ys.iter().all(|&y| y == 1), "{ys:?}");
    }

    #[test]
    fn a_subway_stays_below_a_street_dipping_between_held_levels() {
        let area = XZBBox::rect_from_min_max(0, 0, 199, 110).unwrap();
        let piece = XZBBox::rect_from_min_max(50, 0, 150, 110).unwrap();
        let mut editor = hill_editor(&area, |x| ((x - 100).abs() / 3 - 10).min(0));
        let metro = rail_between(
            1,
            (0, 1),
            (199, 2),
            &[("railway", "subway"), ("tunnel", "yes")],
        );
        lay_planned(&mut editor, &[metro], Some(&piece));
        let rails = rail_ys(&editor, 0..=199);
        for x in [49, 50, 150, 151] {
            assert_eq!(rails[x], 1 - RAIL_TUNNEL_FLOOR_DEPTH);
        }
        assert!(rails[100] + INTERIOR_HEIGHT < -10);
        assert!(rails.windows(2).all(|p| p[0].abs_diff(p[1]) <= 1));
        let laid: Vec<_> = (0..=199)
            .zip(rails)
            .map(|(x, y)| ((x, 50), y, editor.get_block_absolute(x, y, 50).unwrap()))
            .collect();
        assert_eq!(crate::element_processing::rail_track::loose_ends(&laid), 2);
    }

    #[test]
    fn a_tunnel_keeps_its_roof_where_a_gully_dips_over_it() {
        let xzbbox = XZBBox::rect_from_xz_lengths(200.0, 120.0).unwrap();
        // Too deep for the grade to take the bore under it, not so deep it runs into the ground.
        let hill = |x: i32| match x {
            ..=20 | 180.. => 0,
            96..=104 => -13,
            _ => 30,
        };
        let mut editor = hill_editor(&xzbbox, hill);
        let ways = [
            rail_between(1, (0, 1), (20, 2), OPEN),
            rail_between(2, (20, 2), (180, 3), TUNNEL),
            rail_between(3, (180, 3), (199, 4), OPEN),
        ];
        lay_planned(&mut editor, &ways, None);
        let ys = rail_ys(&editor, 20..=180);
        let deepest = (0..ys.len()).min_by_key(|&i| ys[i]).unwrap();
        assert!(ys[..deepest].windows(2).all(|w| w[1] <= w[0]), "{ys:?}");
        assert!(ys[deepest..].windows(2).all(|w| w[1] >= w[0]), "{ys:?}");
        for x in 96..=104 {
            let floor = ys[(x - 20) as usize] - 1;
            let roof = floor + INTERIOR_HEIGHT + 1;
            assert!(roof >= -13, "the gully covers the roof at x={x}");
            assert!(
                editor.check_for_block_absolute(x, roof, 50, Some(SHELL), None),
                "roof open at x={x}"
            );
            assert!(
                editor.check_for_block_absolute(x, floor + 2, 50 + WALL_RADIUS, Some(SHELL), None),
                "wall open at x={x}"
            );
            assert!(
                !editor.block_exists_absolute(x, floor + 2, 50),
                "bore filled at x={x}"
            );
        }
    }

    #[test]
    fn a_short_tunnel_under_flat_ground_is_roofed_in_the_middle() {
        for n in [56, 64, 80] {
            let xzbbox = XZBBox::rect_from_xz_lengths(200.0, 120.0).unwrap();
            let mut editor = hill_editor(&xzbbox, |_| 0);
            let end = 20 + n - 1;
            let ways = [
                rail_between(1, (0, 1), (20, 2), OPEN),
                rail_between(2, (20, 2), (end, 3), TUNNEL),
                rail_between(3, (end, 3), (199, 4), OPEN),
            ];
            lay_planned(&mut editor, &ways, None);
            let mid = 20 + (n - 1) / 2;
            let floor = rail_ys_at(&editor, mid..=mid, 50)[0] - 1;
            let roof = floor + INTERIOR_HEIGHT + 1;
            assert!(roof < 0, "n={n}: roof at {roof} is not under the ground");
            assert!(
                editor.check_for_block_absolute(mid, roof, 50, Some(SHELL), None),
                "n={n}: no roof at x={mid}"
            );
            assert_eq!(
                rail_ys_at(&editor, 20..=20, 50)[0],
                1,
                "n={n}: the portal stays level"
            );
        }
    }

    #[test]
    fn a_tunnel_turning_back_past_its_portal_keeps_its_shell() {
        let xzbbox = XZBBox::rect_from_xz_lengths(200.0, 120.0).unwrap();
        let mut editor = test_editor(&xzbbox);
        for x in -10..210 {
            for z in 30..=100 {
                let cut = x <= 20 && (45..=55).contains(&z);
                editor.register_road_surface_y(x, z, if cut { 0 } else { 40 });
            }
        }
        let node = |id: u64, x: i32, z: i32| ProcessedNode {
            id,
            tags: Default::default(),
            x,
            z,
        };
        let open = rail_between(1, (0, 1), (20, 2), OPEN);
        let mut bend = rail_between(2, (20, 2), (100, 3), TUNNEL);
        bend.nodes.push(node(4, 100, 80));
        bend.nodes.push(node(5, 5, 80));
        lay_planned(&mut editor, &[open, bend], None);
        // Back past the portal's plane, x < 20, the return leg is still walled in.
        for x in 8..=18 {
            let floor = rail_ys_at(&editor, x..=x, 80)[0] - 1;
            for z in [80 - WALL_RADIUS, 80 + WALL_RADIUS] {
                assert!(
                    editor.check_for_block_absolute(x, floor + 2, z, Some(SHELL), None),
                    "no wall at ({x}, {z})"
                );
            }
        }
    }

    #[test]
    fn one_world_areas_either_side_of_an_edge_bore_one_tunnel() {
        let hill = |x: i32| (40 - (x - 100).abs() * 3 / 5).max(0);
        let mut laid = Vec::new();
        for (x0, x1) in [(0, 99), (100, 199)] {
            let area = XZBBox::rect_from_min_max(x0, 0, x1, 199).unwrap();
            let mut editor = hill_editor(&area, hill);
            // Each clipped 64 blocks past its own area, so neither sees the far portal.
            let (from, to) = ((x0 - 64).max(20), (x1 + 64).min(180));
            let mut ways = vec![rail_between(2, (from, 2), (to, 3), TUNNEL)];
            if from == 20 {
                ways.push(rail_between(1, (0, 1), (20, 2), OPEN));
            }
            if to == 180 {
                ways.push(rail_between(3, (180, 3), (199, 4), OPEN));
            }
            lay_planned(&mut editor, &ways, Some(&area));
            let ys = rail_ys(&editor, x0..=x1);
            laid.extend(
                (x0..=x1)
                    .zip(ys)
                    .map(|(x, y)| ((x, 50), y, editor.get_block_absolute(x, y, 50).unwrap())),
            );
        }
        assert_eq!(crate::element_processing::rail_track::loose_ends(&laid), 2);
    }

    /// An editor over a river 100 blocks wide, across x 50..150, flat at `level`.
    fn river_editor(
        xzbbox: &XZBBox,
        level: f32,
    ) -> (
        WorldEditor<'_>,
        crate::ground::Ground,
        std::sync::Arc<crate::water_depth::BigWaterField>,
    ) {
        let ground = crate::ground::test_support::ground_with_water(200, 120, level, |x, _| {
            (50..150).contains(&x)
        });
        let mut editor = test_editor(xzbbox);
        editor.set_ground(std::sync::Arc::new(ground.clone()));
        let field = std::sync::Arc::new(crate::water_depth::compute_big_water_field(
            &ground,
            xzbbox,
            Default::default(),
            1.0,
        ));
        editor.set_water_field(std::sync::Arc::clone(&field));
        (editor, ground, field)
    }

    /// A subway from x 10 to 190, laid out, the river carved over it, then bored, in the
    /// order the generator runs them.
    fn subway_under_river(
        editor: &mut WorldEditor,
        ground: &crate::ground::Ground,
        field: &crate::water_depth::BigWaterField,
        xzbbox: &XZBBox,
    ) -> Vec<RailTunnelPoint> {
        let mut way = straight_rail(&[("railway", "subway"), ("tunnel", "yes")]);
        way.nodes[0].x = 10;
        way.nodes[1].x = 190;
        let mut footprint = CoordinateBitmap::new_empty();
        add_tunnel_footprint(
            &[ProcessedElement::Way(way.clone())],
            &RailJoins::default(),
            xzbbox,
            &mut footprint,
        );
        let points = run_collecting_tunnel_points(editor, &way, &CoordinateBitmap::new(xzbbox));
        crate::water_depth::carve_lc_water_region(
            editor,
            ground,
            xzbbox,
            field,
            &CoordinateBitmap::new_empty(),
            &footprint,
            &BridgeSurfaceMap::empty(),
            xzbbox.min_x(),
            xzbbox.max_x(),
            xzbbox.min_z(),
            xzbbox.max_z(),
        );
        carve_rail_tunnel_interior(editor, &points);
        points
    }

    const SHELL: &[Block] = &[
        STONE_BRICKS,
        CRACKED_STONE_BRICKS,
        MOSSY_STONE_BRICKS,
        POLISHED_DEEPSLATE,
    ];

    /// Every point bored, railed and roofed, with nothing in the bore.
    fn assert_bore_whole_and_dry(editor: &WorldEditor, points: &[RailTunnelPoint]) {
        for &(x, z, floor, _) in points {
            assert!(
                editor
                    .get_block_absolute(x, floor + 1, z)
                    .is_some_and(is_rail_block),
                "no rail at x={x}"
            );
            for y in floor + 2..floor + INTERIOR_HEIGHT + 1 {
                assert!(
                    !editor.block_exists_absolute(x, y, z),
                    "bore filled at ({x}, {y}, {z})"
                );
            }
            // A neighbour a block higher carves this roof row; the roof is then one up.
            let roof = (floor + INTERIOR_HEIGHT + 1..=floor + INTERIOR_HEIGHT + 2)
                .find(|&y| editor.block_exists_absolute(x, y, z));
            assert!(
                roof.is_some_and(|y| editor.check_for_block_absolute(x, y, z, Some(SHELL), None)),
                "no roof over x={x}"
            );
        }
    }

    /// Every column of the river over the bore carries the river's own bed, with no shell
    /// between it and the surface at `level`.
    fn assert_river_bed_over_bore(editor: &WorldEditor, level: i32) {
        for x in 50..150 {
            for z in 50 - WALL_RADIUS..=50 + WALL_RADIUS {
                let bed = editor.carved_bed(x, z).expect("river");
                assert!(
                    editor.block_exists_absolute(x, bed, z)
                        && !editor.check_for_block_absolute(x, bed, z, Some(&[WATER]), None),
                    "no bed at ({x}, {bed}, {z})"
                );
                for y in bed - 1..=level {
                    assert!(
                        !editor.check_for_block_absolute(x, y, z, Some(SHELL), None),
                        "shell in the river at ({x}, {y}, {z}), bed {bed}"
                    );
                }
            }
        }
    }

    /// The reported pale stripes: the bore was laid out under the water's surface, and the
    /// bed over it stayed a block under that surface while the river around it was carved.
    #[test]
    fn a_subway_under_a_river_runs_below_the_carved_bed() {
        let _g = crate::world_editor::FLOOR_TEST_LOCK
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let xzbbox = XZBBox::rect_from_xz_lengths(200.0, 120.0).unwrap();
        let (mut editor, ground, field) = river_editor(&xzbbox, 0.0);
        let points = subway_under_river(&mut editor, &ground, &field, &xzbbox);

        assert_river_bed_over_bore(&editor, 0);
        assert_bore_whole_and_dry(&editor, &points);
        let mid = points.iter().find(|p| p.0 == 100).unwrap();
        assert!(mid.2 <= -15, "floor {} under a bed at -8", mid.2);
    }

    /// The base the terrain fit lifts an area to when a bore runs under its water is
    /// exactly enough to keep the bore under the deepest bed.
    #[test]
    fn a_subway_fits_under_a_river_on_the_lifted_base() {
        let _g = crate::world_editor::FLOOR_TEST_LOCK
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let xzbbox = XZBBox::rect_from_xz_lengths(200.0, 120.0).unwrap();
        // The carve floor for the deepest tier, and the room for a bore on top.
        let level = crate::world_editor::min_y()
            + crate::water_depth::MAX_WATER_DEPTH
            + 2
            + crate::water_depth::BORE_ROOM;
        let (mut editor, ground, field) = river_editor(&xzbbox, level as f32);
        let points = subway_under_river(&mut editor, &ground, &field, &xzbbox);

        assert_river_bed_over_bore(&editor, level);
        assert_bore_whole_and_dry(&editor, &points);
        let lowest = crate::element_processing::tunnel_grade::lowest_floor();
        assert!(
            points.iter().all(|p| p.2 >= lowest),
            "under the floor guard"
        );
    }

    /// Over the world's floor there is no room under the deepest bed: the bore goes as deep
    /// as it can and the river's bed stops on its roof, without water getting in.
    #[test]
    fn a_subway_on_the_world_floor_keeps_the_river_out() {
        let _g = crate::world_editor::FLOOR_TEST_LOCK
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let xzbbox = XZBBox::rect_from_xz_lengths(200.0, 120.0).unwrap();
        let level = crate::world_editor::min_y() + 10;
        let (mut editor, ground, field) = river_editor(&xzbbox, level as f32);
        let points = subway_under_river(&mut editor, &ground, &field, &xzbbox);

        assert_bore_whole_and_dry(&editor, &points);
        let mid = points.iter().find(|p| p.0 == 100).unwrap();
        assert_eq!(
            mid.2,
            crate::world_editor::min_y() + 1,
            "as deep as it goes"
        );
        // The river is carved down to the roof, with the bed on top of it.
        let roof = mid.2 + INTERIOR_HEIGHT + 1;
        assert!(editor.check_for_block_absolute(100, level, 50, Some(&[WATER]), None));
        assert!(!editor.check_for_block_absolute(100, roof + 2, 50, Some(&[WATER]), None));
        assert!(editor.check_for_block_absolute(100, roof, 50, Some(SHELL), None));
    }

    #[test]
    fn rail_tunnel_routing_accepts_only_track_ways() {
        assert!(renders_as_rail_tunnel(&straight_rail(&[
            ("railway", "rail"),
            ("tunnel", "yes"),
        ])));
        assert!(renders_as_rail_tunnel(&straight_rail(&[
            ("railway", "subway"),
            ("layer", "-2"),
        ])));
        assert!(!renders_as_rail_tunnel(&straight_rail(&[(
            "railway", "subway"
        )])));
        assert!(!renders_as_rail_tunnel(&straight_rail(&[
            ("railway", "rail"),
            ("tunnel", "yes"),
            ("area", "yes"),
        ])));
        assert!(!renders_as_rail_tunnel(&straight_rail(&[
            ("railway", "platform"),
            ("tunnel", "yes"),
        ])));
        assert!(!renders_as_rail_tunnel(&straight_rail(&[
            ("railway", "station"),
            ("subway", "yes"),
        ])));
    }

    #[test]
    fn elevated_subway_renders_as_bridge_not_tunnel() {
        let viaduct =
            straight_rail(&[("railway", "subway"), ("bridge", "viaduct"), ("layer", "2")]);
        assert!(!renders_as_rail_tunnel(&viaduct));
        assert!(renders_as_rail_bridge(&viaduct));

        let surface = straight_rail(&[("railway", "subway"), ("tunnel", "no")]);
        assert!(!renders_as_rail_tunnel(&surface));

        let bored = straight_rail(&[("railway", "subway"), ("bridge", "yes"), ("tunnel", "yes")]);
        assert!(renders_as_rail_tunnel(&bored));
        assert!(!renders_as_rail_bridge(&bored));
    }

    /// Flat ground at `level` over the default world floor.
    fn flat_editor(xzbbox: &XZBBox, level: i32) -> WorldEditor<'_> {
        let mut editor = test_editor(xzbbox);
        editor.set_ground(std::sync::Arc::new(crate::ground::Ground::new_flat(level)));
        editor
    }

    type Piece<'a> = (u64, i32, i32, &'a [(&'a str, &'a str)]);

    /// Ways along z = 50 between the given x, each from node `x` to node `x'`.
    fn line_of(pieces: &[Piece]) -> Vec<ProcessedElement> {
        pieces
            .iter()
            .map(|&(id, x0, x1, tags)| {
                let way = rail_between(id, (x0, x0 as u64 + 1000), (x1, x1 as u64 + 1000), tags);
                ProcessedElement::Way(way)
            })
            .collect()
    }

    /// The tags say which track is a tunnel; the room under the ground says what is laid.
    #[test]
    fn a_lone_tunnel_is_bored_only_where_it_gets_under_the_ground() {
        let _g = crate::world_editor::FLOOR_TEST_LOCK
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let xzbbox = XZBBox::rect_from_xz_lengths(200.0, 120.0).unwrap();
        // The lowest floor, the bore over it and its roof: the ground has to lie over that.
        let roof = crate::world_editor::min_y() + 1 + INTERIOR_HEIGHT + 1;
        let on_floor = flat_editor(&xzbbox, crate::world_editor::min_y() + 2);
        let bare = flat_editor(&xzbbox, roof);
        let covered = flat_editor(&xzbbox, roof + 1);
        use TrackLevel::{Surface, Tunnel};
        type Tags = [(&'static str, &'static str)];
        // Tags, what they map, and what a way alone lays with no room under the ground.
        let cases: &[(&Tags, Option<TrackLevel>, Option<TrackLevel>)] = &[
            (
                &[("railway", "subway"), ("tunnel", "yes")],
                Some(Tunnel),
                None,
            ),
            (TUNNEL, Some(Tunnel), None),
            (
                &[("railway", "subway"), ("layer", "-1")],
                Some(Tunnel),
                None,
            ),
            (
                &[("railway", "subway"), ("location", "underground")],
                Some(Tunnel),
                None,
            ),
            (
                &[
                    ("railway", "light_rail"),
                    ("subway", "yes"),
                    ("level", "-2"),
                ],
                Some(Tunnel),
                None,
            ),
            // A subway the map does not put under the ground lies in the open.
            (&[("railway", "subway")], Some(Surface), Some(Surface)),
            (
                &[("railway", "light_rail"), ("subway", "yes")],
                Some(Surface),
                Some(Surface),
            ),
            (
                &[("railway", "subway"), ("tunnel", "building_passage")],
                Some(Surface),
                Some(Surface),
            ),
            (
                &[("railway", "subway"), ("cutting", "yes"), ("layer", "-1")],
                Some(Surface),
                Some(Surface),
            ),
            (
                &[("railway", "subway"), ("embankment", "yes")],
                Some(Surface),
                Some(Surface),
            ),
            // A tunnel in a cutting, with no room for its roof, is the cutting.
            (
                &[("railway", "subway"), ("cutting", "yes"), ("tunnel", "yes")],
                Some(Tunnel),
                Some(Surface),
            ),
            (
                &[("railway", "subway"), ("tunnel", "no")],
                Some(Surface),
                Some(Surface),
            ),
            // A depot's yard goes by the same tags.
            (
                &[("railway", "subway"), ("service", "yard")],
                Some(Surface),
                Some(Surface),
            ),
            (
                &[("railway", "subway"), ("service", "yard"), ("layer", "-1")],
                Some(Tunnel),
                None,
            ),
            (
                &[("railway", "subway"), ("bridge", "viaduct")],
                Some(Surface),
                Some(Surface),
            ),
            (
                &[("railway", "rail"), ("layer", "-1")],
                Some(Surface),
                Some(Surface),
            ),
            (OPEN, Some(Surface), Some(Surface)),
            (&[("railway", "platform"), ("tunnel", "yes")], None, None),
        ];
        for (tags, mapped, cramped) in cases {
            let way = straight_rail(tags);
            let elements = [ProcessedElement::Way(way.clone())];
            let laid = |editor: &WorldEditor| {
                laid_levels(&elements, editor, &xzbbox, 1.0)
                    .get(&1)
                    .copied()
            };
            assert_eq!(track_level(&way), *mapped, "{tags:?} as mapped");
            assert_eq!(laid(&covered), *mapped, "{tags:?} with room");
            assert_eq!(laid(&bare), *cramped, "{tags:?}, roof in the open");
            assert_eq!(laid(&on_floor), *cramped, "{tags:?} on the floor");
        }
    }

    /// Low ground with a hill over x 80..=120, read as terrain the way the generator does.
    fn terrain_hill_editor(xzbbox: &XZBBox) -> WorldEditor<'_> {
        let low = (crate::world_editor::min_y() + 2) as f32;
        let heights: Vec<Vec<f32>> = (0..120)
            .map(|_| {
                (0..200)
                    .map(|x| low + if (80..=120).contains(&x) { 20.0 } else { 0.0 })
                    .collect()
            })
            .collect();
        let ground = crate::ground::test_support::ground_with_water_over(heights, |_, _| false);
        let mut editor = test_editor(xzbbox);
        editor.set_ground(std::sync::Arc::new(ground));
        editor
    }

    /// Room is found for a run of joined ways as a whole, so none of them ends blind.
    #[test]
    fn a_run_with_room_under_one_way_is_bored_whole() {
        let _g = crate::world_editor::FLOOR_TEST_LOCK
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let xzbbox = XZBBox::rect_from_xz_lengths(200.0, 120.0).unwrap();
        let editor = terrain_hill_editor(&xzbbox);
        assert_eq!(editor.terrain_level(100, 50), Some(-42));
        assert_eq!(editor.terrain_level(60, 50), Some(-62));
        // Only the middle way lies under the hill; the last stands apart on low ground.
        let elements = line_of(&[
            (1, 10, 30, OPEN),
            (2, 30, 70, TUNNEL),
            (3, 70, 130, TUNNEL),
            (4, 130, 160, TUNNEL),
            (5, 165, 190, TUNNEL),
        ]);
        let laid = laid_levels(&elements, &editor, &xzbbox, 1.0);
        let level = |id: u64| laid.get(&id).copied();
        assert_eq!(level(1), Some(TrackLevel::Surface));
        for id in 2..=4 {
            assert_eq!(level(id), Some(TrackLevel::Tunnel), "way {id} of the run");
        }
        assert_eq!(level(5), None, "a run of its own with no room");

        let joins = RailJoins::build(&elements, |w| laid.get(&w.id).copied());
        let bores = plan_rail_tunnels(&elements, &editor, &joins);
        let mut planned: Vec<u64> = bores.keys().copied().collect();
        planned.sort_unstable();
        assert_eq!(planned, vec![2, 3, 4]);
        let [_, end] = joins.ends(1);
        assert!(end.shared && !end.meets_surface);
        assert!(
            joins.ends(2)[0].meets_surface,
            "the run opens at its portal"
        );
    }

    /// With no room a short run between open track stays in the line; others are left out.
    #[test]
    fn a_run_with_no_room_is_an_underpass_at_grade_or_left_out() {
        let _g = crate::world_editor::FLOOR_TEST_LOCK
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let xzbbox = XZBBox::rect_from_xz_lengths(400.0, 120.0).unwrap();
        let ground = crate::world_editor::min_y() + 2;
        let fate_in = |pieces: &[Piece], area: &XZBBox, scale: f64| {
            let editor = flat_editor(&xzbbox, ground);
            let laid = laid_levels(&line_of(pieces), &editor, area, scale);
            let mut ids: Vec<(u64, TrackLevel)> = laid.into_iter().collect();
            ids.sort_unstable_by_key(|l| l.0);
            ids
        };
        let fate = |pieces: &[Piece]| fate_in(pieces, &xzbbox, 1.0);
        use TrackLevel::Surface;
        let subway: &[(&str, &str)] = &[("railway", "subway")];
        // Open track either side, over two ways.
        let under = fate(&[
            (1, 10, 40, OPEN),
            (2, 40, 60, TUNNEL),
            (3, 60, 80, TUNNEL),
            (4, 80, 120, OPEN),
        ]);
        assert_eq!(under, (1..=4).map(|id| (id, Surface)).collect::<Vec<_>>());
        // An untagged subway laid at grade counts as open track for the tunnel between.
        let metro = fate(&[
            (1, 10, 40, subway),
            (2, 40, 80, TUNNEL),
            (3, 80, 120, subway),
        ]);
        assert_eq!(metro, (1..=3).map(|id| (id, Surface)).collect::<Vec<_>>());
        // One portal only: the line goes under the ground and stays there.
        assert_eq!(
            fate(&[(1, 10, 40, OPEN), (2, 40, 80, TUNNEL)]),
            vec![(1, Surface)]
        );
        assert_eq!(fate(&[(2, 40, 80, TUNNEL)]), vec![]);
        // Too long for an underpass: 256 metres, whatever the scale, each cell counted once.
        let long = UNDERPASS_MAX_M as i32 + 41;
        let over: &[Piece] = &[
            (1, 10, 40, OPEN),
            (2, 40, long, TUNNEL),
            (3, long, long + 30, OPEN),
        ];
        assert_eq!(fate(over), vec![(1, Surface), (3, Surface)]);
        let just: &[Piece] = &[
            (1, 10, 40, OPEN),
            (2, 40, 150, TUNNEL),
            (3, 150, 295, TUNNEL),
            (4, 295, 330, OPEN),
        ];
        assert_eq!(fate(just).len(), 4, "256 cells over two ways");
        assert_eq!(
            fate_in(just, &xzbbox, 0.5),
            vec![(1, Surface), (4, Surface)]
        );
        assert_eq!(fate_in(over, &xzbbox, 2.0).len(), 3);
    }

    /// One World: an underpass across the seam is left out by both areas, each seeing its part.
    #[test]
    fn an_underpass_across_an_area_edge_is_left_out_on_both_sides() {
        let _g = crate::world_editor::FLOOR_TEST_LOCK
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let xzbbox = XZBBox::rect_from_min_max(0, 0, 599, 119).unwrap();
        let editor = flat_editor(&xzbbox, crate::world_editor::min_y() + 2);
        let fate = |pieces: &[Piece], x0: i32, x1: i32| {
            let area = XZBBox::rect_from_min_max(x0, 0, x1, 119).unwrap();
            let laid = laid_levels(&line_of(pieces), &editor, &area, 1.0);
            let mut ids: Vec<(u64, TrackLevel)> = laid.into_iter().collect();
            ids.sort_unstable_by_key(|l| l.0);
            ids
        };
        use TrackLevel::Surface;
        // Portals at x 100 and 350, the seam at 300, each area clipping 128 blocks past it.
        let west: &[Piece] = &[
            (1, 60, 100, OPEN),
            (2, 100, 350, TUNNEL),
            (3, 350, 428, OPEN),
        ];
        let east: &[Piece] = &[(2, 172, 350, TUNNEL), (3, 350, 500, OPEN)];
        assert_eq!(fate(west, 0, 299), vec![(1, Surface), (3, Surface)]);
        assert_eq!(fate(east, 300, 599), vec![(3, Surface)]);
        // The same run inside one area stays in the line.
        assert_eq!(fate(west, 0, 599).len(), 3);
    }

    /// An underpass with no room is laid as open track, rail to rail with the line.
    #[test]
    fn an_underpass_with_no_room_keeps_the_line_whole() {
        let _g = crate::world_editor::FLOOR_TEST_LOCK
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let xzbbox = XZBBox::rect_from_xz_lengths(200.0, 120.0).unwrap();
        let ground = crate::world_editor::min_y() + 2;
        let mut editor = flat_editor(&xzbbox, ground);
        let elements = line_of(&[(1, 20, 60, OPEN), (2, 60, 90, TUNNEL), (3, 90, 130, OPEN)]);
        let laid = laid_levels(&elements, &editor, &xzbbox, 1.0);
        let mut joins = RailJoins::build(&elements, |w| laid.get(&w.id).copied());
        joins.set_tunnels(plan_rail_tunnels(&elements, &editor, &joins));
        let mut footprint = CoordinateBitmap::new_empty();
        add_tunnel_footprint(&elements, &joins, &xzbbox, &mut footprint);
        assert!(footprint.is_empty(), "nothing bored");
        let mask = CoordinateBitmap::new(rail_mask_bbox());
        for element in &elements {
            let ProcessedElement::Way(way) = element else {
                unreachable!()
            };
            assert!(run_joined(&mut editor, way, &mask, &joins).is_empty());
        }
        assert_eq!(rail_ys(&editor, 20..=130), vec![ground + 1; 111]);
        for x in 55..=95 {
            assert!(
                (ground + 2..ground + 8).all(|y| !editor.block_exists_absolute(x, y, 50)),
                "something over the rail at x={x}"
            );
        }
    }

    /// The reported tube on the street: a tagged tunnel on the world's floor builds nothing.
    #[test]
    fn a_tagged_tunnel_with_no_room_under_the_ground_is_left_out() {
        let _g = crate::world_editor::FLOOR_TEST_LOCK
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let xzbbox = XZBBox::rect_from_xz_lengths(200.0, 120.0).unwrap();
        let ground = crate::world_editor::min_y() + 2;
        for tags in [
            &[("railway", "subway"), ("tunnel", "yes"), ("layer", "-4")][..],
            &[("railway", "subway"), ("layer", "-1")],
            TUNNEL,
        ] {
            let mut editor = flat_editor(&xzbbox, ground);
            let way = straight_rail(tags);
            let elements = [ProcessedElement::Way(way.clone())];
            let laid = laid_levels(&elements, &editor, &xzbbox, 1.0);
            let joins = RailJoins::build(&elements, |w| laid.get(&w.id).copied());
            assert_eq!(joins.laid(1), Some(None));

            let mut footprint = CoordinateBitmap::new_empty();
            add_tunnel_footprint(&elements, &joins, &xzbbox, &mut footprint);
            assert!(footprint.is_empty(), "{tags:?}: nothing to keep clear");
            assert!(plan_rail_tunnels(&elements, &editor, &joins).is_empty());

            let mask = CoordinateBitmap::new(&xzbbox);
            let points = run_joined(&mut editor, &way, &mask, &joins);
            assert!(points.is_empty(), "{tags:?}: nothing to carve");
            for x in 15..=65 {
                for z in 45..=55 {
                    for y in crate::world_editor::min_y()..ground + 12 {
                        assert!(
                            !editor.block_exists_absolute(x, y, z),
                            "{tags:?}: a block at ({x}, {y}, {z})"
                        );
                    }
                }
            }
        }
    }

    /// Open track running into a tunnel that is left out ends at its mouth with its own rail.
    #[test]
    fn track_ends_where_its_tunnel_has_no_room() {
        let _g = crate::world_editor::FLOOR_TEST_LOCK
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let xzbbox = XZBBox::rect_from_xz_lengths(200.0, 120.0).unwrap();
        let ground = crate::world_editor::min_y() + 2;
        let mut editor = flat_editor(&xzbbox, ground);
        let elements = line_of(&[(1, 20, 60, OPEN), (2, 60, 120, TUNNEL)]);
        let laid = laid_levels(&elements, &editor, &xzbbox, 1.0);
        let mut joins = RailJoins::build(&elements, |w| laid.get(&w.id).copied());
        joins.set_tunnels(plan_rail_tunnels(&elements, &editor, &joins));
        let [_, end] = joins.ends(1);
        assert!(end.owns && !end.shared, "the open track ends on its own");
        let mask = CoordinateBitmap::new(rail_mask_bbox());
        for element in &elements {
            let ProcessedElement::Way(way) = element else {
                unreachable!()
            };
            assert!(run_joined(&mut editor, way, &mask, &joins).is_empty());
        }
        assert_eq!(rail_ys(&editor, 20..=60), vec![ground + 1; 41]);
        for x in 61..=125 {
            assert!(
                (ground - 2..ground + 8).all(|y| !editor.block_exists_absolute(x, y, 50)),
                "a block of the tunnel at x={x}"
            );
        }
    }

    #[test]
    fn non_track_tunnel_ways_do_not_generate_rails() {
        let xzbbox = XZBBox::rect_from_xz_lengths(200.0, 120.0).unwrap();
        for way in [
            straight_rail(&[("railway", "rail"), ("tunnel", "yes"), ("area", "yes")]),
            straight_rail(&[("railway", "platform"), ("tunnel", "yes")]),
            straight_rail(&[("railway", "station"), ("subway", "yes")]),
        ] {
            let mut editor = test_editor(&xzbbox);
            let points =
                run_collecting_tunnel_points(&mut editor, &way, &CoordinateBitmap::new(&xzbbox));
            assert!(points.is_empty(), "non-track way must not become a tunnel");
            assert!(
                !editor.check_for_block(20, 1, 50, Some(&[RAIL_EAST_WEST])),
                "non-track way must not fall through to at-grade rail rendering"
            );
        }
    }

    #[test]
    fn rail_tunnel_footprint_covers_the_full_shell_only_for_tracks() {
        let xzbbox = XZBBox::rect_from_xz_lengths(200.0, 120.0).unwrap();
        let non_tracks = vec![
            ProcessedElement::Way(straight_rail(&[("railway", "platform"), ("tunnel", "yes")])),
            ProcessedElement::Way(straight_rail(&[("railway", "station"), ("subway", "yes")])),
        ];
        let joins = RailJoins::default();
        let mut footprint = CoordinateBitmap::new_empty();
        add_tunnel_footprint(&non_tracks, &joins, &xzbbox, &mut footprint);
        assert!(
            footprint.is_empty(),
            "platform and station ways do not allocate a tunnel footprint"
        );

        footprint = CoordinateBitmap::new(&xzbbox);
        footprint.set(10, 10);
        let track = vec![ProcessedElement::Way(straight_rail(&[
            ("railway", "rail"),
            ("tunnel", "yes"),
        ]))];
        add_tunnel_footprint(&track, &joins, &xzbbox, &mut footprint);

        assert!(
            footprint.contains(10, 10),
            "existing footprint is preserved"
        );
        assert!(footprint.contains(40, 50), "track centerline is protected");
        assert!(footprint.contains(40, 52), "outer tunnel wall is protected");
        assert!(
            !footprint.contains(40, 53),
            "footprint stops outside the 5x5 shell"
        );
    }

    // A rail bridge from x=20 to x=60 along row `z`.
    fn rail_bridge(id: u64, z: i32) -> ProcessedWay {
        let mut way = straight_rail(&[("railway", "rail"), ("bridge", "yes")]);
        way.id = id;
        for (i, node) in way.nodes.iter_mut().enumerate() {
            node.id = id * 10 + i as u64;
            node.z = z;
        }
        way
    }

    fn render_rail_bridges(editor: &mut WorldEditor, ways: &[ProcessedWay]) {
        let elements: Vec<ProcessedElement> =
            ways.iter().cloned().map(ProcessedElement::Way).collect();
        let outlines = BridgeOutlineIndex::build(&elements);
        let structures = BridgeStructureMap::build(
            &elements,
            editor,
            &build_highway_connectivity_map(&elements),
            &outlines,
            1.0,
        );
        let surface = BridgeSurfaceMap::build(&elements, &structures, 1.0);
        let clear = CoordinateBitmap::new(rail_mask_bbox());
        for way in ways {
            generate_railways(
                editor,
                way,
                &mut Vec::new(),
                &outlines,
                &structures,
                &surface,
                &clear,
                &clear,
                &clear,
                &RailJoins::default(),
            );
        }
    }

    #[test]
    fn rail_bridge_deck_has_ballast_curbs_and_railings() {
        let xzbbox = XZBBox::rect_from_xz_lengths(200.0, 120.0).unwrap();
        let mut editor = test_editor(&xzbbox);
        render_rail_bridges(&mut editor, &[rail_bridge(1, 50)]);

        let deck = RAIL_BRIDGE_FLAT_CLEARANCE;
        let at = |editor: &WorldEditor, y: i32, z: i32, blocks: &[Block]| {
            editor.check_for_block_absolute(41, y, z, Some(blocks), None)
        };
        assert!(
            at(&editor, deck + 1, 50, &[RAIL_EAST_WEST]),
            "track on the deck"
        );
        for z in [49, 51] {
            assert!(at(&editor, deck, z, &[GRAVEL]), "ballast beside the track");
        }
        for z in [48, 52] {
            assert!(at(&editor, deck, z, &[STONE_BRICKS]), "curb");
            assert!(at(&editor, deck + 1, z, &[IRON_BARS]), "railing");
            assert!(at(&editor, deck - 2, z, &[STONE_BRICKS]), "edge girder");
        }
        assert!(!at(&editor, deck, 53, &[GRAVEL, STONE_BRICKS]), "five wide");
    }

    #[test]
    fn side_by_side_rail_bridges_share_one_deck() {
        let xzbbox = XZBBox::rect_from_xz_lengths(200.0, 120.0).unwrap();
        let mut editor = test_editor(&xzbbox);
        render_rail_bridges(&mut editor, &[rail_bridge(1, 50), rail_bridge(2, 57)]);

        let deck = RAIL_BRIDGE_FLAT_CLEARANCE;
        let at = |editor: &WorldEditor, y: i32, z: i32, blocks: &[Block]| {
            editor.check_for_block_absolute(41, y, z, Some(blocks), None)
        };
        for z in 51..57 {
            assert!(at(&editor, deck, z, &[GRAVEL]), "decked over at z={z}");
            assert!(
                !at(&editor, deck + 1, z, &[IRON_BARS]),
                "no railing at z={z}"
            );
        }
        assert!(at(&editor, deck + 1, 48, &[IRON_BARS]), "outer railing");
        assert!(at(&editor, deck + 1, 59, &[IRON_BARS]), "outer railing");
    }

    fn rail_bridge_between(id: u64, a: (i32, i32), b: (i32, i32), layer: &str) -> ProcessedWay {
        let mut way = rail_bridge(id, a.1);
        way.tags.insert("layer".to_string(), layer.to_string());
        way.nodes[0].x = a.0;
        way.nodes[1].x = b.0;
        way.nodes[1].z = b.1;
        way
    }

    #[test]
    fn rail_decks_far_apart_in_height_keep_their_railings() {
        let xzbbox = XZBBox::rect_from_xz_lengths(200.0, 120.0).unwrap();
        let mut editor = test_editor(&xzbbox);
        let low = rail_bridge_between(1, (20, 50), (60, 50), "1");
        let high = rail_bridge_between(2, (20, 54), (60, 54), "3");
        render_rail_bridges(&mut editor, &[low, high]);

        let low_y = RAIL_BRIDGE_FLAT_CLEARANCE;
        let high_y = low_y + 2 * 6;
        for y in [low_y, high_y] {
            assert!(
                editor.check_for_block_absolute(41, y + 1, 52, Some(&[IRON_BARS]), None),
                "facing railing at y={y}"
            );
        }
    }

    #[test]
    fn upper_rail_deck_stays_whole_over_a_lower_track() {
        let xzbbox = XZBBox::rect_from_xz_lengths(200.0, 120.0).unwrap();
        let mut editor = test_editor(&xzbbox);
        let low = rail_bridge_between(1, (20, 50), (60, 50), "1");
        let high = rail_bridge_between(2, (40, 20), (40, 80), "3");
        render_rail_bridges(&mut editor, &[low, high]);

        let high_y = RAIL_BRIDGE_FLAT_CLEARANCE + 2 * 6;
        for x in [39, 41] {
            assert!(
                editor.check_for_block_absolute(x, high_y, 50, Some(&[GRAVEL]), None),
                "upper ballast over the lower track at x={x}"
            );
        }
        assert!(
            editor.check_for_block_absolute(
                39,
                RAIL_BRIDGE_FLAT_CLEARANCE + 1,
                50,
                Some(&[RAIL_EAST_WEST]),
                None
            ),
            "lower track keeps its rail"
        );
    }

    #[test]
    fn rail_bridge_profile_ramps_from_loose_ends_only() {
        let profile = rail_bridge_profile(&[0; 40], 6, false, true);
        assert_eq!(profile[0], 0, "loose end starts on the ground");
        assert!(profile.windows(2).all(|w| (w[1] - w[0]).abs() <= 1));
        assert_eq!(*profile.last().unwrap(), 6, "joined end stays at the level");
    }

    /// Masts keep off a subway in the open, not off one under the ground or on a bridge.
    #[test]
    fn the_rail_mask_holds_subways_in_the_open() {
        let mask_of = |tags: &[(&str, &str)]| {
            let wired = straight_rail(&[("railway", "rail"), ("electrified", "contact_line")]);
            let mut other = straight_rail(tags);
            other.id = 2;
            for node in &mut other.nodes {
                node.id += 10;
                node.z = 54;
            }
            let elements = [ProcessedElement::Way(wired), ProcessedElement::Way(other)];
            let mask = collect_at_grade_rail_mask(&elements, rail_mask_bbox());
            assert!(mask.contains(40, 50), "the wired track itself");
            mask.contains(40, 54)
        };
        assert!(mask_of(&[("railway", "subway")]));
        assert!(mask_of(&[("railway", "rail"), ("subway", "yes")]));
        assert!(mask_of(&[("railway", "rail")]));
        assert!(!mask_of(&[("railway", "subway"), ("tunnel", "yes")]));
        assert!(!mask_of(&[("railway", "subway"), ("layer", "-1")]));
        assert!(!mask_of(&[("railway", "subway"), ("bridge", "viaduct")]));
    }

    #[test]
    fn catenary_mast_flips_away_from_a_parallel_track() {
        let xzbbox = XZBBox::rect_from_xz_lengths(200.0, 120.0).unwrap();
        let mut editor = test_editor(&xzbbox);
        let way = straight_rail(&[
            ("railway", "rail"),
            ("usage", "main"),
            ("electrified", "contact_line"),
        ]);

        // Parallel track 4 cells to the +z side (its rail head lands at the +3 mast base).
        let mut rail_mask = CoordinateBitmap::new(&xzbbox);
        for x in 18..62 {
            rail_mask.set(x, 54);
        }
        run(&mut editor, &way, &rail_mask);

        assert!(
            !editor.check_for_block(20, 0, 53, Some(&[GRAY_CONCRETE])),
            "mast must not stand on the neighbouring track's side"
        );
        assert!(
            editor.check_for_block(20, 0, 47, Some(&[GRAY_CONCRETE])),
            "mast flips to the clear outer side"
        );
    }
}
