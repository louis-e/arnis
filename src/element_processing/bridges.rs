use crate::bresenham::bresenham_line;
use crate::element_processing::bridge_decks::{self, DeckDesign, DeckParts};
use crate::element_processing::bridge_styles::{
    default_pylons, resolve_bridge_style_with_outline, BridgeOutlineIndex, BridgeStyle,
};
use crate::element_processing::bridge_towers::{self, CableSpan, DEFAULT_SIDE_SPAN};
use crate::element_processing::highways::{
    highway_block_range, in_road_stamp, is_carriageway, junction_level, road_profile,
    stamps_square, surface_highway_type, HighwayConnectivityMap,
};
use crate::element_processing::railways;
use crate::osm_parser::{ProcessedElement, ProcessedNode, ProcessedWay};
use crate::world_editor::WorldEditor;
use fnv::{FnvHashMap, FnvHashSet};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

const LAYER_HEIGHT_STEP: i32 = 6;
const FLAT_TERRAIN_DIP_THRESHOLD: i32 = 4;
/// A deck shorter than this, along its axis, stays at its ends' level over flat ground:
/// two of the shortest 15-block ramps would leave it less than 10 level blocks between them.
const SHORT_BRIDGE_LENGTH_BLOCKS: f32 = 40.0;
const BRIDGE_NAME_FUSE_DISTANCE_BLOCKS: i32 = 200;
const DUAL_CARRIAGEWAY_MAX_DISTANCE_BLOCKS: f32 = 12.0;
const NAMED_CARRIAGEWAY_MAX_DISTANCE_BLOCKS: f32 = 24.0;
const DUAL_CARRIAGEWAY_HEADING_TOLERANCE_DEG: f32 = 20.0;
/// Parallel decks whose edges come this close read as one structure, whatever their layers.
const SIDE_DECK_EDGE_GAP_BLOCKS: f32 = 2.0;
/// Deck Y above the ground where a road, path or track passes underneath.
pub(crate) const ROAD_HEADROOM: i32 = 6;
const PATH_HEADROOM: i32 = 5;
// Clears the catenary wire, 6 above the track bed.
pub(crate) const RAIL_HEADROOM: i32 = 8;
/// Deck Y above a river's, canal's or stream's centerline.
const RIVER_HEADROOM: i32 = 4;
const STREAM_HEADROOM: i32 = 2;
/// Deck Y above a lower bridge deck this one crosses.
const STACKED_DECK_HEADROOM: i32 = 6;
/// Room an arch needs over flat ground for its curve to read.
pub(crate) const ARCH_MIN_CLEARANCE: i32 = 8;
/// Cells per block a deck climbs for a lift it can do without: water, its layer, a camber.
const SOFT_RUN: f32 = 6.0;
/// Cells per block a deck climbs to clear a road or track below it.
const HARD_RUN: f32 = 3.0;
/// Steepest climb (blocks per cell), only ever to reach a road's or track's least headroom.
const MAX_CLEARANCE_SLOPE: f32 = 1.0;
/// How far a member may double back along its group's axis and still share one profile.
const PROFILE_MONOTONIC_TOLERANCE: f32 = 2.0;
/// Bucket side of the spatial index over at-grade ways.
const OBSTACLE_GRID_CELL: i32 = 64;
/// A deck at least this far below another in the same column is a separate, lower level.
const LOWER_DECK_GAP: i32 = STACKED_DECK_HEADROOM - 1;
/// A way passing a mapped tower within its half width plus this (blocks) runs through it.
const TOWER_PASS_MARGIN: i32 = 12;
/// Lesser piers this close (metres) to a structure can end its side spans.
const SIDE_PIER_REACH_M: f64 = 30.0;
/// A same-named approach this close (metres) to a mapped tower belongs to its bridge.
const APPROACH_REACH_M: f64 = 1500.0;
/// Rows a deck's own structure reaches below its surface.
const DECK_STRUCTURE_DEPTH: i32 = 2;
/// How far off a road deck a rail bridge's track may run and still ride on it.
const RAIL_ON_DECK_REACH: i32 = 2;
/// Track spacing up to which parallel rail decks are decked over as one.
const RAIL_SIDE_BY_SIDE_DISTANCE: f32 =
    (2 * railways::RAIL_DECK_HALF_WIDTH + 1 + railways::RAIL_DECK_GAP_FILL) as f32 + 0.5;

pub(crate) fn is_non_vehicular_bridge_highway(highway: &str) -> bool {
    super::highways::is_walkway(highway)
}

#[derive(Clone)]
pub struct BridgeMemberInfo {
    // Deck Y per centerline cell, indexed like the renderer's cumulative bresenham walk.
    ys: Vec<i32>,
    pub style: BridgeStyle,
    // True when the endpoint is not shared with another member of the group.
    pub start_is_group_boundary: bool,
    pub end_is_group_boundary: bool,
    // Index of the structure this member belongs to.
    pub structure: usize,
    // Cable spans: pylon positions from the main span; None stands on piers.
    pub cable_pylons: Option<Vec<(i32, i32)>>,
    // Cables hung from towers mapped in OSM; where set, piers stand only outside it.
    pub cable_span: Option<Arc<CableSpan>>,
}

impl BridgeMemberInfo {
    /// Deck Y at centerline cell `tds`; cells past the end keep the last value.
    pub fn y_at(&self, tds: usize) -> i32 {
        self.ys
            .get(tds)
            .or(self.ys.last())
            .copied()
            .unwrap_or_default()
    }
}

#[derive(Clone)]
pub struct BridgeRampInfo {
    // Surface Y per centerline cell, indexed like the renderer's cumulative bresenham walk.
    ys: Vec<i32>,
    /// The design of the bridge it climbs to, for its walls and railing.
    pub design: DeckDesign,
    fork: Option<Box<RampFork>>,
}

/// When a ramp forks off a road, the full width of the ramp and its
/// retaining wall can seal off the road beside it. Split the overlap
/// on the angle bisector as the two centrelines diverge.
#[derive(Clone, Copy)]
struct RampFork {
    foot: (i32, i32),
    normal: (f32, f32),
    ramp: (f32, f32),
    road: (f32, f32),
    length: f32,
    half: f32,
}

impl RampFork {
    // Limit this to straight arms with one unambiguous neighbour. Do not
    // cut a through road, the deck end, or two ramps sharing a landing.
    fn at<'a>(
        way: &ProcessedWay,
        start: usize,
        others: impl Iterator<Item = &'a ProcessedWay>,
        scale: f64,
    ) -> Option<(Self, u64)> {
        let flow = |w: &ProcessedWay, end: usize| {
            let kind = surface_highway_type(w).filter(|t| is_carriageway(t))?;
            let sign = super::road_markings::oneway_sign(kind, &w.tags);
            (sign != 0).then_some(if end == 0 { sign } else { -sign })
        };
        let direction = flow(way, start)?;
        let foot = (way.nodes[start].x, way.nodes[start].z);
        let (dx, dz) = *leaving_dirs(&way.nodes, start).first()?;
        let half = way_half_width(way, scale);
        let length = way_length_blocks(way) as f32;
        let mut forks = others.filter_map(|other| {
            if other.nodes.len() != 2 || !super::public_space::at_grade(other) {
                return None;
            }
            let edge = usize::from((other.nodes[0].x, other.nodes[0].z) != foot);
            // The same mapped junction, with traffic merging or diverging.
            // A shorter or narrower arm cannot take the whole overlap.
            let other_length = way_length_blocks(other) as f32;
            let other_half = way_half_width(other, scale);
            if other.nodes[edge].id != way.nodes[start].id
                || flow(other, edge)? != direction
                || other_length < length
                || other_half < half
            {
                return None;
            }
            // Lane counts and markings apply to a whole way. Only share a
            // lane on short connectors (up to four road widths) that end
            // within a kerb radius of each other along the direction of travel.
            if other_length > length + (half + 1) as f32
                || other_length > 4.0 * (2 * half + 1) as f32
            {
                return None;
            }
            let (ux, uz) = *leaving_dirs(&other.nodes, edge).first()?;
            // Within 60 degrees of the ramp and clear of it by the end.
            if dx * ux + dz * uz < 0.5 || (dx * uz - dz * ux).abs() * length < (half + 1) as f32 {
                return None;
            }
            let norm = (ux - dx).hypot(uz - dz);
            Some((
                Self {
                    foot,
                    normal: ((ux - dx) / norm, (uz - dz) / norm),
                    ramp: (dx, dz),
                    road: (ux, uz),
                    length,
                    half: other_half as f32 + 0.5,
                },
                other.id,
            ))
        });
        let fork = forks.next()?;
        forks.next().is_none().then_some(fork)
    }

    /// Distance along, and across, the arm staying on the ground.
    fn local(&self, x: i32, z: i32) -> (f32, f32) {
        let (dx, dz) = ((x - self.foot.0) as f32, (z - self.foot.1) as f32);
        (
            dx * self.road.0 + dz * self.road.1,
            (dx * self.road.1 - dz * self.road.0).abs(),
        )
    }
    fn ramp_distance(&self, x: i32, z: i32) -> f32 {
        (((x - self.foot.0) as f32) * self.ramp.1 - ((z - self.foot.1) as f32) * self.ramp.0).abs()
    }
    /// Signed offset from the line midway between the two arms. The
    /// normal points towards the lower road.
    fn side(&self, x: i32, z: i32) -> f32 {
        let (dx, dz) = ((x - self.foot.0) as f32, (z - self.foot.1) as f32);
        dx * self.normal.0 + dz * self.normal.1
    }
}

impl BridgeRampInfo {
    pub(super) fn beside_road(&self, x: i32, z: i32) -> bool {
        let Some(f) = &self.fork else {
            return false;
        };
        let (along, across) = f.local(x, z);
        along > 0.0
            && along <= f.length + f.half
            && across <= f.half
            && f.side(x, z) >= -0.5
            && f.ramp_distance(x, z) > 0.5
    }

    /// Keep a full lane through the fork. As the two roads part, bring
    /// the parapet in to follow the clipped edge of the ramp.
    pub(super) fn rail_distance(&self, x: i32, z: i32, px: f32, pz: f32, full: f32) -> f32 {
        let Some(f) = &self.fork else {
            return full;
        };
        let dot = f.normal.0 * px + f.normal.1 * pz;
        if dot <= 0.0 {
            return full;
        }
        (-f.side(x, z) / dot).clamp(0.0, full)
    }
    pub(super) fn blocks_lane(&self, x: i32, z: i32) -> bool {
        // Allow half a car and the width of the wall on either side.
        self.fork
            .as_ref()
            .is_some_and(|f| f.local(x, z).1 < 1.25 || f.ramp_distance(x, z) < 1.25)
    }

    /// Surface Y at centerline cell `tds`; cells past the end keep the last value.
    pub fn y_at(&self, tds: usize) -> i32 {
        self.ys
            .get(tds)
            .or(self.ys.last())
            .copied()
            .unwrap_or_default()
    }

    /// Surface Y per centerline cell.
    pub fn ys(&self) -> &[i32] {
        &self.ys
    }
}

/// Decks leaving a node within a fan this wide can all end there.
const EDGE_MAX_FAN: f32 = std::f32::consts::TAU / 3.0;
/// How far round from the nearest deck a road must leave such a node to land on it.
const EDGE_ROAD_MARGIN: f32 = std::f32::consts::FRAC_PI_4;

/// Cells a ramp runs at most per block it falls, so a long embankment way meets the ground.
const RAMP_RUN_PER_BLOCK: f32 = 8.0;

/// A ramp's surface: a straight grade from `deck_y` at the bridge end down to where `ground`
/// leaves the ramp's far end, never below `ground`.
fn ramp_profile(ground: &[i32], deck_y: i32, bridge_side_at_start: bool) -> Vec<i32> {
    let n = ground.len();
    let foot = if bridge_side_at_start {
        ground[n - 1]
    } else {
        ground[0]
    };
    let last = n.saturating_sub(1).max(1) as f32;
    let fall = ((deck_y - foot) as f32 / last).max(1.0 / RAMP_RUN_PER_BLOCK);
    ground
        .iter()
        .enumerate()
        .map(|(i, &g)| {
            let from_deck = if bridge_side_at_start { i } else { n - 1 - i };
            let grade = (deck_y as f32 - fall * from_deck as f32).round() as i32;
            grade.max(g)
        })
        .collect()
}

/// Deck surface above the water under it: a slab, then a block of air.
const WATER_GAP: i32 = 3;
/// Least a deck stands over water for it to run right under the slab.
const FLOW_GAP: i32 = 2;
/// A boardwalk's planks stand right over the water.
const BOARDWALK_WATER_GAP: i32 = FLOW_GAP;
/// Cells per block a deck climbs to clear water.
const WATER_RUN: f32 = 3.0;
/// A short span humps steeper, or it could not clear the water at all.
const SHORT_WATER_RUN: f32 = 2.0;
/// Fewest wet cells in a row that make a water crossing, not a deck brushing a shore.
const WATER_CROSSING_CELLS: usize = 2;
/// Cells off a landing where a way crossing the deck meets it at grade instead.
const LANDING_CELLS: usize = 2;
/// Most a landing rises off its junction to meet the road beyond it.
const LANDING_LIFT: i32 = 2;
/// Cells out along a road where its own level beyond a junction is read.
const ROAD_BEYOND_CELLS: usize = 3;
/// Cells per block an approach road climbs at most, onto a lifted deck end.
const APPROACH_GENTLE_RUN: f32 = 8.0;

/// Cells of `path` within a run of at least WATER_CROSSING_CELLS wet cells.
fn water_crossing(path: &[(i32, i32)], wet: impl Fn(i32, i32) -> bool) -> Vec<bool> {
    let wet: Vec<bool> = path.iter().map(|&(x, z)| wet(x, z)).collect();
    let mut crossing = vec![false; wet.len()];
    let mut start = 0;
    for i in 0..=wet.len() {
        if i == wet.len() || !wet[i] {
            if i - start >= WATER_CROSSING_CELLS {
                crossing[start..i].fill(true);
            }
            start = i + 1;
        }
    }
    crossing
}

/// `way` climbing from deck end `xz` to `deck_y` before its next junction; None if it can't.
fn approach_profile(
    way: &ProcessedWay,
    ground: &[i32],
    xz: (i32, i32),
    out: (f32, f32),
    deck_y: i32,
    connectivity: &HighwayConnectivityMap,
) -> Option<Vec<i32>> {
    let cells = way_cells(way);
    if cells.len() != ground.len() || cells.len() < 2 {
        return None;
    }
    let at_start = (way.nodes[0].x, way.nodes[0].z) == xz;
    let last = way.nodes.len() - 1;
    if !at_start && (way.nodes[last].x, way.nodes[last].z) != xz {
        return None;
    }
    let walk: Vec<usize> = if at_start {
        (0..cells.len()).collect()
    } else {
        (0..cells.len()).rev().collect()
    };
    // It must carry straight on from the deck.
    let ahead = cells[walk[walk.len().min(4) - 1]];
    let dir = ((ahead.0 - xz.0) as f32, (ahead.1 - xz.1) as f32);
    let norms = dir.0.hypot(dir.1) * out.0.hypot(out.1);
    if norms <= 0.0 || (dir.0 * out.0 + dir.1 * out.1) / norms < std::f32::consts::FRAC_1_SQRT_2 {
        return None;
    }
    // Room up to the first junction along it.
    let junctions: HashSet<(i32, i32)> = way
        .nodes
        .iter()
        .map(|n| (n.x, n.z))
        .filter(|&p| p != xz && connectivity.is_shared(p.0, p.1))
        .collect();
    let room = walk
        .iter()
        .position(|&k| junctions.contains(&cells[k]))
        .unwrap_or(walk.len() - 1);
    let low = walk[..=room]
        .iter()
        .map(|&k| ground[k])
        .min()
        .unwrap_or(deck_y);
    let rise = (deck_y - low).max(1) as f32;
    let run = (room as f32 / rise).min(APPROACH_GENTLE_RUN);
    if run < HARD_RUN {
        return None;
    }
    let mut ys = ground.to_vec();
    for (step, &k) in walk.iter().enumerate() {
        let grade = deck_y - (step as f32 / run).floor() as i32;
        ys[k] = ys[k].max(grade);
    }
    Some(ys)
}

/// How a rail bridge way is carried.
pub enum RailDeck {
    /// Its own deck, at a level shared by every way of the viaduct and its side-by-side tracks.
    Own(OwnRailDeck),
    /// Rides a road deck, at its Y per smoothed centerline cell.
    Carried(Vec<i32>),
}

pub struct OwnRailDeck {
    /// Deck Y per smoothed centerline cell, ramps included.
    pub ys: Vec<i32>,
    // False where the way continues into another rail bridge.
    pub start_is_boundary: bool,
    pub end_is_boundary: bool,
    /// Per centerline cell: beside or under a road deck that hangs from the cables of
    /// towers mapped in OSM, which carry the track there too.
    pub hung: Vec<bool>,
}

/// What a bridge structure, all its members together, is built like.
pub struct StructureInfo {
    /// Axis origin and unit direction, for structures whose members all run along it.
    pub axis: Option<((f32, f32), (f32, f32))>,
    pub design: DeckDesign,
    /// Lamps along the railing.
    pub lit: bool,
}

pub struct BridgeStructureMap {
    /// Ways sharing the width at a one-way fork. Both carry one lane.
    /// On the ramp, keep the node ID at its foot so cars follow the grade
    /// all the way to the junction. The lower arm has no ramp to follow.
    pub(crate) fork_arms: FnvHashMap<u64, Option<u64>>,
    members: HashMap<u64, BridgeMemberInfo>,
    ramps: HashMap<u64, BridgeRampInfo>,
    rail_decks: HashMap<u64, RailDeck>,
    structures: Vec<StructureInfo>,
    // The level decks land at the junctions they meet roads at.
    landings: HashMap<(i32, i32), i32>,
}

impl BridgeStructureMap {
    /// The level a deck lands at the junction at (x, z), which the roads there meet it at.
    pub fn landing_y(&self, x: i32, z: i32) -> Option<i32> {
        self.landings.get(&(x, z)).copied()
    }

    pub fn lookup_member(&self, way_id: u64) -> Option<&BridgeMemberInfo> {
        self.members.get(&way_id)
    }

    pub fn lookup_ramp(&self, way_id: u64) -> Option<&BridgeRampInfo> {
        self.ramps.get(&way_id)
    }

    /// The structure member `info` belongs to.
    pub fn structure_of(&self, info: &BridgeMemberInfo) -> &StructureInfo {
        &self.structures[info.structure]
    }

    /// Deck of the rail bridge `way_id`.
    pub fn rail_deck(&self, way_id: u64) -> Option<&RailDeck> {
        self.rail_decks.get(&way_id)
    }

    pub fn build(
        elements: &[ProcessedElement],
        editor: &WorldEditor,
        connectivity: &HighwayConnectivityMap,
        outlines: &BridgeOutlineIndex,
        scale: f64,
    ) -> Self {
        let mut bridge_ways: Vec<&ProcessedWay> = Vec::new();
        let mut other_highway_ways: Vec<&ProcessedWay> = Vec::new();
        let mut rail_bridge_ways: Vec<&ProcessedWay> = Vec::new();
        for elem in elements {
            if let ProcessedElement::Way(w) = elem {
                if railways::renders_as_rail_bridge(w) {
                    rail_bridge_ways.push(w);
                }
                if !w.tags.contains_key("highway") || w.nodes.len() < 2 {
                    continue;
                }
                if is_bridge_way(w) {
                    if lays_deck(w) {
                        bridge_ways.push(w);
                    }
                } else {
                    other_highway_ways.push(w);
                }
            }
        }

        let mut members: HashMap<u64, BridgeMemberInfo> = HashMap::new();
        let mut ramps: HashMap<u64, BridgeRampInfo> = HashMap::new();
        let mut rail_decks: HashMap<u64, RailDeck> = HashMap::new();
        let mut structures: Vec<StructureInfo> = Vec::new();
        if bridge_ways.is_empty() && rail_bridge_ways.is_empty() {
            return Self {
                fork_arms: FnvHashMap::default(),
                members,
                ramps,
                rail_decks,
                structures,
                landings: HashMap::new(),
            };
        }

        let mut node_to_bridge_indices: HashMap<(i32, i32), Vec<usize>> = HashMap::new();
        for (i, way) in bridge_ways.iter().enumerate() {
            let start = &way.nodes[0];
            let end = &way.nodes[way.nodes.len() - 1];
            node_to_bridge_indices
                .entry((start.x, start.z))
                .or_default()
                .push(i);
            if (end.x, end.z) != (start.x, start.z) {
                node_to_bridge_indices
                    .entry((end.x, end.z))
                    .or_default()
                    .push(i);
            }
        }

        let mut uf = UnionFind::new(bridge_ways.len());

        // Step 1: union by shared endpoint at the same effective layer.
        for indices in node_to_bridge_indices.values() {
            if indices.len() < 2 {
                continue;
            }
            let mut by_layer: HashMap<i32, Vec<usize>> = HashMap::new();
            for &idx in indices {
                let layer = effective_layer(bridge_ways[idx]);
                by_layer.entry(layer).or_default().push(idx);
            }
            for group in by_layer.values() {
                if group.len() < 2 {
                    continue;
                }
                let first = group[0];
                for &other in &group[1..] {
                    uf.union(first, other);
                }
            }
        }

        // Step 2: union by shared bridge:name with close centroids.
        let mut by_name: HashMap<&str, Vec<usize>> = HashMap::new();
        for (i, way) in bridge_ways.iter().enumerate() {
            if let Some(name) = way.tags.get("bridge:name") {
                if !name.is_empty() {
                    by_name.entry(name.as_str()).or_default().push(i);
                }
            }
        }
        for group in by_name.values() {
            if group.len() < 2 {
                continue;
            }
            let centroids: Vec<(i32, i32)> =
                group.iter().map(|&i| centroid(bridge_ways[i])).collect();
            for i in 0..group.len() {
                for j in (i + 1)..group.len() {
                    let a = group[i];
                    let b = group[j];
                    if effective_layer(bridge_ways[a]) != effective_layer(bridge_ways[b]) {
                        continue;
                    }
                    let dx = (centroids[i].0 - centroids[j].0).abs();
                    let dz = (centroids[i].1 - centroids[j].1).abs();
                    if dx <= BRIDGE_NAME_FUSE_DISTANCE_BLOCKS
                        && dz <= BRIDGE_NAME_FUSE_DISTANCE_BLOCKS
                    {
                        uf.union(a, b);
                    }
                }
            }
        }

        // Step 3: union decks running side by side (dual carriageways, sidewalks).
        let bboxes: Vec<(i32, i32, i32, i32)> = bridge_ways.iter().map(|w| way_bbox(w)).collect();
        let reach = |w: &ProcessedWay| way_half_width(w, scale) as f32 + 1.0;
        for a in 0..bridge_ways.len() {
            for b in (a + 1)..bridge_ways.len() {
                if uf.find(a) == uf.find(b) {
                    continue;
                }
                let margin = (reach(bridge_ways[a]) + reach(bridge_ways[b]))
                    .max(DUAL_CARRIAGEWAY_MAX_DISTANCE_BLOCKS)
                    .ceil() as i32
                    + 2;
                if !bboxes_touch(bboxes[a], bboxes[b], margin) {
                    continue;
                }
                if side_by_side(bridge_ways[a], bridge_ways[b], scale) {
                    uf.union(a, b);
                }
            }
        }

        // Group bridge ways by root; lower structures first so decks above can clear them.
        let mut by_root: HashMap<usize, Vec<usize>> = HashMap::new();
        for i in 0..bridge_ways.len() {
            by_root.entry(uf.find(i)).or_default().push(i);
        }
        let mut groups: Vec<Vec<usize>> = by_root.into_values().collect();
        let group_layer = |g: &Vec<usize>| {
            g.iter()
                .map(|&i| effective_layer(bridge_ways[i]))
                .max()
                .unwrap_or(0)
        };
        groups.sort_by_key(|g| (group_layer(g), g[0]));

        // Build node -> non-bridge highway ways index for ramp detection.
        let mut node_to_other_highways: HashMap<(i32, i32), Vec<usize>> = HashMap::new();
        for (i, way) in other_highway_ways.iter().enumerate() {
            let start = &way.nodes[0];
            let end = &way.nodes[way.nodes.len() - 1];
            node_to_other_highways
                .entry((start.x, start.z))
                .or_default()
                .push(i);
            if (end.x, end.z) != (start.x, start.z) {
                node_to_other_highways
                    .entry((end.x, end.z))
                    .or_default()
                    .push(i);
            }
        }

        // Highways leaving the bridge end nodes, for ends shared by several decks.
        let mut roads_out: HashMap<(i32, i32), Vec<RoadOut>> = HashMap::new();
        for way in other_highway_ways.iter().filter(|w| meets_a_deck(w)) {
            let at_grade = !is_ramp_candidate(way);
            let vehicular = !is_non_vehicular_bridge_highway(
                way.tags.get("highway").map(String::as_str).unwrap_or(""),
            );
            for (k, n) in way.nodes.iter().enumerate() {
                if node_to_bridge_indices.contains_key(&(n.x, n.z)) {
                    roads_out.entry((n.x, n.z)).or_default().extend(
                        leaving_dirs(&way.nodes, k).into_iter().map(|dir| RoadOut {
                            dir,
                            at_grade,
                            vehicular,
                        }),
                    );
                }
            }
        }

        let bounds = bridge_ways
            .iter()
            .chain(&rail_bridge_ways)
            .map(|w| way_bbox(w))
            .reduce(|a, b| (a.0.min(b.0), a.1.min(b.1), a.2.max(b.2), a.3.max(b.3)))
            .unwrap_or_default();
        let obstacles = GradeObstacles::build(elements, scale, bounds);

        let mapped = bridge_towers::collect(elements, editor, scale);
        // Names of the bridges that run through a mapped tower.
        let passes_tower = |w: &ProcessedWay| {
            let reach = i64::from(way_half_width(w, scale) + TOWER_PASS_MARGIN).pow(2);
            way_cells(w).iter().any(|&(x, z)| {
                mapped
                    .towers
                    .iter()
                    .any(|t| dist2((x, z), (t.x, t.z)) <= reach)
            })
        };
        let tower_names: HashSet<&str> = if mapped.towers.is_empty() {
            HashSet::new()
        } else {
            bridge_ways
                .iter()
                .filter(|w| passes_tower(w))
                .flat_map(|w| bridge_names(w))
                .collect()
        };

        // Track ramp ways to make sure each ramp attaches to only one structure.
        let mut claimed_ramp_ways: HashSet<u64> = HashSet::new();
        let mut landings: HashMap<(i32, i32), i32> = HashMap::new();
        // Deck cells of structures already resolved: (deck Y, layer), for decks crossing above.
        let mut resolved_decks: HashMap<(i32, i32), (i32, i32)> = HashMap::new();
        // Deck Y at the member ends of structures already resolved, for joints to meet.
        let mut resolved_joints: HashMap<(i32, i32), i32> = HashMap::new();
        // Deck cells hanging from the cables of mapped towers, and their deck Y.
        let mut hung_decks: HashMap<(i32, i32), i32> = HashMap::new();

        for group_indices in &groups {
            // Members per node; an end no other member touches is a boundary.
            let mut node_members: HashMap<(i32, i32), usize> = HashMap::new();
            let mut group_nodes: HashSet<(i32, i32)> = HashSet::new();
            for &idx in group_indices {
                let mut seen: HashSet<(i32, i32)> = HashSet::new();
                for n in &bridge_ways[idx].nodes {
                    if seen.insert((n.x, n.z)) {
                        *node_members.entry((n.x, n.z)).or_default() += 1;
                    }
                }
                group_nodes.extend(seen);
            }
            let is_boundary = |xz: (i32, i32)| node_members.get(&xz).copied().unwrap_or(0) <= 1;
            // Where the area's clip cut a member: the bridge carries on past it.
            let cut_ends: HashSet<(i32, i32)> = group_indices
                .iter()
                .flat_map(|&idx| {
                    [
                        bridge_ways[idx].nodes.first(),
                        bridge_ways[idx].nodes.last(),
                    ]
                })
                .flatten()
                .filter(|n| crate::clipping::is_invented_node_id(n.id))
                .map(|n| (n.x, n.z))
                .collect();
            // Ends where decks fork and a road leaves outside them: one at grade lands the decks,
            // a raised one carries them on. A road deck forks only off a road.
            let mut fork_landings: HashSet<(i32, i32)> = HashSet::new();
            let mut fork_raised: HashSet<(i32, i32)> = HashSet::new();
            for &idx in group_indices {
                let w = bridge_ways[idx];
                for n in [&w.nodes[0], &w.nodes[w.nodes.len() - 1]] {
                    let xz = (n.x, n.z);
                    let Some(roads) = roads_out.get(&xz).filter(|_| !is_boundary(xz)) else {
                        continue;
                    };
                    let mut decks: Vec<(f32, f32)> = Vec::new();
                    let mut vehicular = false;
                    for &i in group_indices {
                        let nodes = &bridge_ways[i].nodes;
                        for (k, _) in nodes.iter().enumerate().filter(|(_, n)| (n.x, n.z) == xz) {
                            decks.extend(leaving_dirs(nodes, k));
                            vehicular |= !is_non_vehicular_bridge_highway(
                                bridge_ways[i]
                                    .tags
                                    .get("highway")
                                    .map(String::as_str)
                                    .unwrap_or(""),
                            );
                        }
                    }
                    let leaves = |at_grade: bool| {
                        let dirs: Vec<(f32, f32)> = roads
                            .iter()
                            .filter(|r| r.at_grade == at_grade && (r.vehicular || !vehicular))
                            .map(|r| r.dir)
                            .collect();
                        leaves_outside(&decks, &dirs)
                    };
                    if leaves(true) {
                        fork_landings.insert(xz);
                    }
                    if leaves(false) {
                        fork_raised.insert(xz);
                    }
                }
            }
            let is_edge = |xz: (i32, i32)| {
                is_boundary(xz) || fork_landings.contains(&xz) || fork_raised.contains(&xz)
            };
            // An end shared with another structure is a joint in the air.
            let joins_other_bridge = |xz: (i32, i32)| {
                node_to_bridge_indices
                    .get(&xz)
                    .is_some_and(|ids| ids.iter().any(|i| !group_indices.contains(i)))
            };
            let ends = |idx: usize| {
                let w = bridge_ways[idx];
                let (s, e) = (&w.nodes[0], &w.nodes[w.nodes.len() - 1]);
                ((s.x, s.z), (e.x, e.z))
            };

            // Max explicit layer; unlabelled members contribute 0 so a pure-unlabelled group stays at terrain.
            let mut max_layer = 0;
            for &idx in group_indices {
                let way = bridge_ways[idx];
                if let Some(l) = way.tags.get("layer").and_then(|v| v.parse::<i32>().ok()) {
                    max_layer = max_layer.max(l.max(0));
                }
            }

            // Terrain under every centerline cell, not just the nodes.
            let cells: Vec<Vec<(i32, i32)>> = group_indices
                .iter()
                .map(|&i| way_cells(bridge_ways[i]))
                .collect();
            let mut terrain: Vec<Vec<i32>> = cells
                .iter()
                .map(|cs| {
                    cs.iter()
                        .map(|&(x, z)| editor.get_ground_level(x, z))
                        .collect()
                })
                .collect();
            if terrain.iter().all(Vec::is_empty) {
                continue;
            }
            let group_style = majority_style(group_indices, &bridge_ways, outlines);
            let design =
                DeckDesign::pick(group_style, group_indices.iter().map(|&i| bridge_ways[i]));

            // Tagged ramps carry the deck down; their start Y is filled in once known.
            let mut external_ramp_ends: HashSet<(i32, i32)> = HashSet::new();
            // Ends a raised way links to another deck, as a road through a bridge tower.
            let mut linked_ends: HashSet<(i32, i32)> = HashSet::new();
            let mut pending_ramps: Vec<(&ProcessedWay, bool, (i32, i32))> = Vec::new();
            for &idx in group_indices {
                let (s, e) = ends(idx);
                for xz in [s, e] {
                    if !is_edge(xz) {
                        continue;
                    }
                    let Some(other_indices) = node_to_other_highways.get(&xz) else {
                        continue;
                    };
                    for &oi in other_indices {
                        let candidate = other_highway_ways[oi];
                        if !is_ramp_candidate(candidate) {
                            continue;
                        }
                        // Each ramp can only attach once; if already claimed, skip.
                        if claimed_ramp_ways.contains(&candidate.id) {
                            continue;
                        }
                        let bridge_side_at_start =
                            (candidate.nodes[0].x, candidate.nodes[0].z) == xz;
                        let far_node = if bridge_side_at_start {
                            &candidate.nodes[candidate.nodes.len() - 1]
                        } else {
                            &candidate.nodes[0]
                        };
                        // A link to a deck, this one's or another's, carries it on, not down.
                        if node_to_bridge_indices.contains_key(&(far_node.x, far_node.z)) {
                            linked_ends.insert(xz);
                            continue;
                        }
                        pending_ramps.push((candidate, bridge_side_at_start, xz));
                        claimed_ramp_ways.insert(candidate.id);
                        external_ramp_ends.insert(xz);
                    }
                }
            }
            // Where the deck has to come down to the terrain itself.
            let anchors_end = |xz: (i32, i32)| {
                (is_boundary(xz) || fork_landings.contains(&xz))
                    && !cut_ends.contains(&xz)
                    && !external_ramp_ends.contains(&xz)
                    && !linked_ends.contains(&xz)
                    && !joins_other_bridge(xz)
            };
            // A way crossing a deck right where it lands meets it at the junction, at grade.
            let at_landing = |m: usize, i: usize| {
                let (s, e) = ends(group_indices[m]);
                let last = cells[m].len() - 1;
                (i <= LANDING_CELLS && anchors_end(s))
                    || (last - i <= LANDING_CELLS && anchors_end(e))
            };
            // A road landing on the deck reaches that node at its junction level, lifted to the
            // road where it runs on a little higher, or the deck would land in a dip.
            for (m, &idx) in group_indices.iter().enumerate() {
                let (s, e) = ends(idx);
                let last = cells[m].len().saturating_sub(1);
                for (xz, i) in [(s, 0), (e, last)] {
                    if anchors_end(xz) && connectivity.is_shared(xz.0, xz.1) {
                        let junction = junction_level(editor, xz.0, xz.1);
                        let beyond = node_to_other_highways
                            .get(&xz)
                            .into_iter()
                            .flatten()
                            .map(|&oi| other_highway_ways[oi])
                            .filter(|w| !is_ramp_candidate(w) && meets_a_deck(w))
                            .filter_map(|w| road_level_beyond(editor, w, xz, connectivity, scale))
                            .max();
                        let level = beyond
                            .map_or(junction, |b| junction.max(b.min(junction + LANDING_LIFT)));
                        terrain[m][i] = level;
                        let landing = landings.entry(xz).or_insert(level);
                        *landing = (*landing).max(level);
                    }
                }
            }
            let Some(terrain_max) = terrain.iter().flatten().copied().max() else {
                continue;
            };
            let terrain_min = terrain
                .iter()
                .flatten()
                .copied()
                .min()
                .unwrap_or(terrain_max);
            let dip = terrain_max - terrain_min;

            // Profile axis: the two member ends furthest apart.
            let end_points: Vec<(i32, i32)> = group_indices
                .iter()
                .flat_map(|&i| {
                    let (s, e) = ends(i);
                    [s, e]
                })
                .collect();
            let Some(&first_end) = end_points.first() else {
                continue;
            };
            let mut axis_ends = (first_end, first_end);
            let mut best = 0i64;
            for (i, a) in end_points.iter().enumerate() {
                for b in &end_points[i + 1..] {
                    let d = (a.0 - b.0) as i64 * (a.0 - b.0) as i64
                        + (a.1 - b.1) as i64 * (a.1 - b.1) as i64;
                    if d > best {
                        best = d;
                        axis_ends = (*a, *b);
                    }
                }
            }
            let axis_len = (best as f32).sqrt();
            let (ax, az) = (axis_ends.0 .0 as f32, axis_ends.0 .1 as f32);
            let chord = (
                (axis_ends.1 .0 - axis_ends.0 .0) as f32,
                (axis_ends.1 .1 - axis_ends.0 .1) as f32,
            );
            // Along the members, not the diagonal between far ends that skews decks side by side.
            let heading = group_indices.iter().fold((0.0f32, 0.0f32), |acc, &i| {
                let (s, e) = ends(i);
                let d = ((e.0 - s.0) as f32, (e.1 - s.1) as f32);
                let sign = if d.0 * chord.0 + d.1 * chord.1 < 0.0 {
                    -1.0
                } else {
                    1.0
                };
                (acc.0 + sign * d.0, acc.1 + sign * d.1)
            });
            let (dir_x, dir_z) = match heading.0.hypot(heading.1) {
                len if len > 0.0 && heading.0 * chord.0 + heading.1 * chord.1 > 0.0 => {
                    (heading.0 / len, heading.1 / len)
                }
                _ if axis_len > 0.0 => (chord.0 / axis_len, chord.1 / axis_len),
                _ => (0.0, 0.0),
            };
            let along = |x: i32, z: i32| (x as f32 - ax) * dir_x + (z as f32 - az) * dir_z;
            let us: Vec<Vec<f32>> = cells
                .iter()
                .map(|cs| cs.iter().map(|&(x, z)| along(x, z)).collect())
                .collect();
            // How far the deck reaches along its axis. Not the members' lengths summed, which
            // counts a footbridge beside the road as more length; but no shorter than its
            // longest member walks, or a curved ramp would measure only its chord.
            let (u_min, u_max) = us
                .iter()
                .flatten()
                .fold((f32::MAX, f32::MIN), |(lo, hi), &u| (lo.min(u), hi.max(u)));
            let span = (u_max - u_min).max(0.0);
            let longest_member = group_indices
                .iter()
                .map(|&i| way_length_blocks(bridge_ways[i]))
                .max()
                .unwrap_or(0);
            let short = span.max(longest_member as f32) < SHORT_BRIDGE_LENGTH_BLOCKS;
            // A loop or hairpin maps two places onto one axis position; keep it level.
            let follows_axis = axis_len >= 1.0
                && us
                    .iter()
                    .all(|row| is_monotonic(row, PROFILE_MONOTONIC_TOLERANCE));

            // A road crossed close to a landing: the approach road beyond climbs part of the way.
            if follows_axis {
                let mut hard: Vec<(f32, i32)> = Vec::new();
                let mut touching: HashMap<usize, bool> = HashMap::new();
                for (m, &idx) in group_indices.iter().enumerate() {
                    let layer = effective_layer(bridge_ways[idx]);
                    let path = &cells[m];
                    for (i, &(x, z)) in path.iter().enumerate() {
                        let (px, pz) = path[i.saturating_sub(1)];
                        let (nx, nz) = path[(i + 1).min(path.len() - 1)];
                        let heading = ((nx - px) as f32, (nz - pz) as f32);
                        for seg in obstacles.at(x, z) {
                            if seg.least_headroom.is_none()
                                || at_landing(m, i)
                                || dist_to_segment(x as f32, z as f32, seg) > seg.reach
                                || !crosses(heading, seg)
                            {
                                continue;
                            }
                            let touches = *touching.entry(seg.way).or_insert_with(|| {
                                obstacles.ways[seg.way]
                                    .nodes
                                    .iter()
                                    .any(|n| group_nodes.contains(&(n.x, n.z)))
                            });
                            if !touches {
                                hard.push((us[m][i], terrain[m][i] + seg.headroom));
                            }
                        }
                        if let Some(&(lower_y, lower_layer)) = resolved_decks.get(&(x, z)) {
                            if lower_layer < layer {
                                hard.push((us[m][i], lower_y + STACKED_DECK_HEADROOM));
                            }
                        }
                    }
                }
                for (m, &idx) in group_indices.iter().enumerate() {
                    if hard.is_empty() {
                        break;
                    }
                    let (s, e) = ends(idx);
                    let last = cells[m].len() - 1;
                    for (xz, i, inner) in [(s, 0, last.min(3)), (e, last, last.saturating_sub(3))] {
                        if !anchors_end(xz) || fork_landings.contains(&xz) || i == inner {
                            continue;
                        }
                        let (ua, ya) = (us[m][i], terrain[m][i]);
                        let lift = hard
                            .iter()
                            .map(|&(u, need)| (need - ya) as f32 - (u - ua).abs() / HARD_RUN)
                            .fold(0.0f32, f32::max)
                            .ceil() as i32;
                        if lift < 1 {
                            continue;
                        }
                        let (ix, iz) = cells[m][inner];
                        let out = ((xz.0 - ix) as f32, (xz.1 - iz) as f32);
                        let Some(approach) = node_to_other_highways
                            .get(&xz)
                            .filter(|ways| ways.len() == 1)
                            .map(|ways| other_highway_ways[ways[0]])
                            .filter(|w| !claimed_ramp_ways.contains(&w.id) && meets_a_deck(w))
                        else {
                            continue;
                        };
                        if roads_out.get(&xz).is_some_and(|r| r.len() > 2) {
                            continue;
                        }
                        let ground = road_profile(
                            editor,
                            approach,
                            way_half_width(approach, scale),
                            connectivity,
                            |x, z| {
                                connectivity
                                    .is_shared(x, z)
                                    .then(|| junction_level(editor, x, z))
                            },
                        );
                        if let Some(ys) =
                            approach_profile(approach, &ground, xz, out, ya + lift, connectivity)
                        {
                            ramps.insert(
                                approach.id,
                                BridgeRampInfo {
                                    ys,
                                    design,
                                    fork: None,
                                },
                            );
                            claimed_ramp_ways.insert(approach.id);
                            terrain[m][i] = ya + lift;
                        }
                    }
                }
            }

            // Requirements the deck must meet or clear, as (axis position, deck Y).
            let mut reqs: Vec<(f32, f32)> = Vec::new();
            // Where the deck meets the terrain, as (axis position, terrain Y).
            let mut anchors: Vec<(f32, i32)> = Vec::new();
            // The least each cell must stand at: its ground, what it clears, joints and free ends.
            let mut needs: Vec<Vec<i32>> = terrain.clone();
            // Free ends (joints, tagged ramps) hold the deck's working level.
            let mut free_ends: Vec<(usize, usize)> = Vec::new();
            let mut raised_top = terrain_max;
            for (m, &idx) in group_indices.iter().enumerate() {
                let (s, e) = ends(idx);
                let last = cells[m].len() - 1;
                for (xz, i) in [(s, 0), (e, last)] {
                    if anchors_end(xz) {
                        anchors.push((us[m][i], terrain[m][i]));
                        reqs.push((us[m][i], terrain[m][i] as f32));
                    } else if let Some(&joint_y) = resolved_joints.get(&xz) {
                        // Meet the structure already built on the other side of the joint.
                        anchors.push((us[m][i], joint_y));
                        reqs.push((us[m][i], joint_y as f32));
                        raised_top = raised_top.max(joint_y);
                        needs[m][i] = needs[m][i].max(joint_y);
                    } else if is_edge(xz) {
                        free_ends.push((m, i));
                    }
                }
            }
            let anchor_us: Vec<f32> = anchors.iter().map(|a| a.0).collect();
            // Highest deck Y at `u` that still ramps down to every anchor at `slope` per cell.
            let reachable = |u: f32, slope: f32| {
                anchors
                    .iter()
                    .map(|&(ua, ya)| ya as f32 + (u - ua).abs() * slope)
                    .fold(f32::INFINITY, f32::min)
            };
            // Stairs climb steeply by design.
            let stairs = group_indices
                .iter()
                .any(|&i| bridge_ways[i].tags.get("highway").map(String::as_str) == Some("steps"));
            let water_run = if stairs {
                1.0
            } else if short {
                SHORT_WATER_RUN
            } else {
                WATER_RUN
            };
            let mut over_water = false;
            let water_gap = if design == DeckDesign::Boardwalk {
                BOARDWALK_WATER_GAP
            } else {
                WATER_GAP
            };
            let mut level_deck = terrain_max;
            let mut connected: HashMap<usize, bool> = HashMap::new();
            for (m, &idx) in group_indices.iter().enumerate() {
                let layer = effective_layer(bridge_ways[idx]);
                let path = &cells[m];
                let crossing = water_crossing(path, |x, z| editor.is_mapped_water(x, z));
                for (i, &(x, z)) in path.iter().enumerate() {
                    let u = us[m][i];
                    let ground = terrain[m][i];
                    reqs.push((u, ground as f32));
                    let mut need = ground;
                    let mut capped = ground as f32;
                    let (px, pz) = path[i.saturating_sub(1)];
                    let (nx, nz) = path[(i + 1).min(path.len() - 1)];
                    let heading = ((nx - px) as f32, (nz - pz) as f32);
                    for seg in obstacles.at(x, z) {
                        // A short deck clears only what cannot pass under it at its level.
                        if (short && !seg.must_clear)
                            || at_landing(m, i)
                            || dist_to_segment(x as f32, z as f32, seg) > seg.reach
                            || !crosses(heading, seg)
                        {
                            continue;
                        }
                        // Approach roads meeting the structure run at its level, not under it.
                        let touches = *connected.entry(seg.way).or_insert_with(|| {
                            obstacles.ways[seg.way]
                                .nodes
                                .iter()
                                .any(|n| group_nodes.contains(&(n.x, n.z)))
                        });
                        if touches {
                            continue;
                        }
                        need = need.max(ground + seg.headroom);
                        // As far as a gentle ramp reaches; roads keep their least headroom.
                        let mut y =
                            ((ground + seg.headroom) as f32).min(reachable(u, 1.0 / seg.run));
                        if let Some(least) = seg.least_headroom {
                            y = y.max(
                                ((ground + least) as f32).min(reachable(u, MAX_CLEARANCE_SLOPE)),
                            );
                        }
                        capped = capped.max(y);
                    }
                    if let Some(&(lower_y, lower_layer)) = resolved_decks.get(&(x, z)) {
                        if lower_layer < layer {
                            let over = lower_y + STACKED_DECK_HEADROOM;
                            need = need.max(over);
                            capped =
                                capped.max((over as f32).min(reachable(u, MAX_CLEARANCE_SLOPE)));
                        }
                    }
                    // Clear the water crossed where the climb allows; a lower bump wouldn't pass it.
                    let reach = reachable(u, 1.0 / water_run);
                    let water = editor.get_water_level(x, z);
                    if crossing[i] && reach >= (water + FLOW_GAP) as f32 {
                        over_water = true;
                        need = need.max(water + water_gap);
                        capped = capped.max(((water + water_gap) as f32).min(reach).floor());
                    }
                    if need > ground {
                        level_deck = level_deck.max(need);
                        reqs.push((u, capped));
                        raised_top = raised_top.max(capped.round() as i32);
                        needs[m][i] = needs[m][i].max(capped.round() as i32);
                    }
                }
            }

            // Flat spans rise to their layer, arches to a camber, as high as gentle ramps reach.
            let has_boundary_endpoint = group_indices.iter().any(|&idx| {
                let (s, e) = ends(idx);
                is_edge(s) || is_edge(e)
            });
            let flat = has_boundary_endpoint && dip < FLAT_TERRAIN_DIP_THRESHOLD;
            // Furthest the deck gets from where it must come down; a tagged ramp carries an end.
            let reach = us
                .iter()
                .flatten()
                .map(|&u| {
                    anchor_us
                        .iter()
                        .map(|&a| (u - a).abs())
                        .fold(f32::INFINITY, f32::min)
                })
                .fold(0.0f32, f32::max);
            let run = if stairs { HARD_RUN } else { SOFT_RUN };
            let gentle_rise = (reach / run).floor().min(i32::MAX as f32) as i32;
            let mut clearance = if flat && !short {
                (max_layer * LAYER_HEIGHT_STEP).min(gentle_rise)
            } else {
                0
            };
            if group_style == BridgeStyle::Arch && flat && !short {
                clearance = clearance.max(ARCH_MIN_CLEARANCE.min(gentle_rise));
            }
            if clearance > 0 {
                let plateau = terrain_max + clearance;
                level_deck = level_deck.max(plateau);
                let ramp = (clearance as f32 * run)
                    .max((span * 0.35).clamp(15.0, 50.0))
                    .min(reach);
                let mut placed = false;
                for (m, _) in group_indices.iter().enumerate() {
                    for (i, &u) in us[m].iter().enumerate() {
                        if anchor_us.iter().all(|&a| (u - a).abs() >= ramp) {
                            needs[m][i] = needs[m][i].max(plateau);
                            reqs.push((u, plateau as f32));
                            placed = true;
                        }
                    }
                }
                if !placed {
                    reqs.push(((u_min + u_max) / 2.0, plateau as f32));
                }
                raised_top = raised_top.max(plateau);
            }
            for &(m, i) in &free_ends {
                reqs.push((us[m][i], raised_top as f32));
                needs[m][i] = needs[m][i].max(raised_top);
            }

            // Towers mapped in OSM along this suspension structure, in axis order.
            let mut towers: Vec<(f32, &bridge_towers::MappedTower)> = Vec::new();
            if group_style == BridgeStyle::Suspension && follows_axis {
                let reach = i64::from(
                    way_half_width_max(group_indices, &bridge_ways, scale) + TOWER_PASS_MARGIN,
                )
                .pow(2);
                for t in &mapped.towers {
                    let close = cells
                        .iter()
                        .flatten()
                        .any(|&(x, z)| dist2((x, z), (t.x, t.z)) <= reach);
                    if close {
                        towers.push((along(t.x, t.z), t));
                    }
                }
                towers.sort_by(|a, b| a.0.total_cmp(&b.0));
                if towers.len() >= 2 {
                    // The road runs through each portal, at its mapped level where a deck
                    // slab gives one.
                    for &(u, t) in &towers {
                        reqs.push((u, t.portal_y() as f32));
                    }
                } else {
                    towers.clear();
                }
            }

            let hull = if follows_axis {
                upper_hull(reqs)
            } else {
                Vec::new()
            };
            let mut member_ys: Vec<Vec<i32>> = us
                .iter()
                .map(|row| {
                    row.iter()
                        .map(|&u| {
                            if follows_axis {
                                hull_at(&hull, u).round() as i32
                            } else {
                                level_deck
                            }
                        })
                        .collect()
                })
                .collect();

            // The ground each tagged ramp would follow at grade, so its foot meets the next road.
            let ramp_grounds: Vec<Vec<i32>> = pending_ramps
                .iter()
                .map(|&(candidate, _, _)| {
                    road_profile(
                        editor,
                        candidate,
                        highway_block_range(
                            candidate
                                .tags
                                .get("highway")
                                .map(String::as_str)
                                .unwrap_or(""),
                            &candidate.tags,
                            scale,
                        ),
                        connectivity,
                        |x, z| {
                            connectivity
                                .is_shared(x, z)
                                .then(|| junction_level(editor, x, z))
                        },
                    )
                })
                .collect();
            // A short ramp can fall a block a cell at most; the deck comes down for the rest.
            let mut ramp_caps: HashMap<(i32, i32), i32> = HashMap::new();
            for (&(_, bridge_side_at_start, xz), ground) in pending_ramps.iter().zip(&ramp_grounds)
            {
                let Some(&foot) = (if bridge_side_at_start {
                    ground.last()
                } else {
                    ground.first()
                }) else {
                    continue;
                };
                let cap = foot + ground.len() as i32 - 1;
                ramp_caps
                    .entry(xz)
                    .and_modify(|c| *c = (*c).min(cap))
                    .or_insert(cap);
            }
            // Where the deck is held: landings, joints to built structures and short ramps.
            let mut holds: Vec<DeckHold> = Vec::new();
            for (m, &idx) in group_indices.iter().enumerate() {
                let Some(last) = member_ys[m].len().checked_sub(1) else {
                    continue;
                };
                let (s, e) = ends(idx);
                for (xz, i) in [(s, 0), (e, last)] {
                    let hold = if anchors_end(xz) {
                        Some(terrain[m][i])
                    } else if let Some(&joint_y) = resolved_joints.get(&xz) {
                        Some(joint_y)
                    } else {
                        ramp_caps.get(&xz).map(|&cap| member_ys[m][i].min(cap))
                    };
                    if let Some(y) = hold {
                        holds.push(DeckHold {
                            member: m,
                            cell: i,
                            y,
                        });
                    }
                }
            }
            for h in &holds {
                needs[h.member][h.cell] = h.y;
            }
            let live = vec![true; group_indices.len()];
            settle_deck(&mut member_ys, &cells, &needs, &live, &holds);
            let landing_run = if stairs || over_water {
                water_run
            } else {
                HARD_RUN
            };
            ease_landings(&mut member_ys, &needs, &holds, landing_run);
            for (ys, t) in member_ys.iter_mut().zip(&terrain) {
                for (y, &g) in ys.iter_mut().zip(t) {
                    *y = (*y).max(g);
                }
            }

            for ((candidate, bridge_side_at_start, xz), ground) in
                pending_ramps.into_iter().zip(ramp_grounds)
            {
                let deck_y = group_indices
                    .iter()
                    .enumerate()
                    .find_map(|(m, &idx)| {
                        let (s, e) = ends(idx);
                        if s == xz {
                            member_ys[m].first().copied()
                        } else if e == xz {
                            member_ys[m].last().copied()
                        } else {
                            None
                        }
                    })
                    .unwrap_or(level_deck);
                if ground.is_empty() {
                    continue;
                }
                ramps.insert(
                    candidate.id,
                    BridgeRampInfo {
                        ys: ramp_profile(&ground, deck_y, bridge_side_at_start),
                        fork: None,
                        design,
                    },
                );
            }

            // Cables from mapped towers, down to a pier or a typical side span each side.
            let mut cable_span: Option<Arc<CableSpan>> = None;
            if !towers.is_empty() {
                let (u_lo, u_hi) = us
                    .iter()
                    .flatten()
                    .fold((f32::MAX, f32::MIN), |(lo, hi), &u| (lo.min(u), hi.max(u)));
                let (first, last) = (towers[0].0, towers[towers.len() - 1].0);
                let main = (last - first) / (towers.len() - 1) as f32;
                let pier_reach = ((SIDE_PIER_REACH_M * scale) as i64).pow(2);
                let near_path = |x: i32, z: i32| {
                    cells
                        .iter()
                        .flatten()
                        .any(|&(cx, cz)| dist2((cx, cz), (x, z)) <= pier_reach)
                };
                let pier_us: Vec<f32> = mapped
                    .minor
                    .iter()
                    .filter(|&&(x, z)| near_path(x, z))
                    .map(|&(x, z)| along(x, z))
                    .collect();
                // The nearest pier past a typical minimum side span ends it.
                let side_end = |tower_u: f32, dir: f32| {
                    pier_us
                        .iter()
                        .map(|&u| (u - tower_u) * dir)
                        .filter(|&d| d >= 0.15 * main && d <= 0.6 * main)
                        .fold(None, |best: Option<f32>, d| {
                            Some(best.map_or(d, |b| b.min(d)))
                        })
                        .map_or(tower_u + dir * DEFAULT_SIDE_SPAN * main, |d| {
                            tower_u + dir * d
                        })
                };
                let anchors = (
                    side_end(first, -1.0).max(u_lo),
                    side_end(last, 1.0).min(u_hi),
                );
                let deck_at = |u: f32| hull_at(&hull, u).round() as i32;
                let saddles: Vec<(f32, i32)> = towers
                    .iter()
                    .map(|&(u, t)| (u, t.top_y - bridge_towers::SADDLE_BELOW_TOP))
                    .collect();
                cable_span = CableSpan::new(
                    (ax, az),
                    (dir_x, dir_z),
                    &saddles,
                    anchors,
                    deck_at,
                    towers[0].1.paint,
                    scale,
                )
                .map(Arc::new);
            }

            // An approach tagged with its bridge's structure: made-up pylons there
            // would stand a second, smaller bridge beside the real towers.
            let approach_reach = ((APPROACH_REACH_M * scale) as i64).pow(2);
            let approach_of_mapped = towers.is_empty()
                && group_indices
                    .iter()
                    .any(|&i| bridge_names(bridge_ways[i]).any(|n| tower_names.contains(n)))
                && cells.iter().flatten().any(|&(x, z)| {
                    mapped
                        .towers
                        .iter()
                        .any(|t| dist2((x, z), (t.x, t.z)) <= approach_reach)
                });

            // One pylon set per cable structure, from its longest way.
            let mut cable_carriers: Vec<usize> = Vec::new();
            let mut pylon_points: Vec<(i32, i32)> = Vec::new();
            if let Some(span) = &cable_span {
                pylon_points = towers.iter().map(|(_, t)| (t.x, t.z)).collect();
                cable_carriers = group_indices
                    .iter()
                    .copied()
                    .filter(|&i| cells_suspended(&cells, group_indices, i, span))
                    .collect();
            } else if matches!(
                group_style,
                BridgeStyle::Suspension | BridgeStyle::CableStayed
            ) && !approach_of_mapped
            {
                let main = group_indices.iter().enumerate().max_by_key(|&(_, &i)| {
                    (
                        way_length_blocks(bridge_ways[i]),
                        std::cmp::Reverse(bridge_ways[i].id),
                    )
                });
                if let Some((m, &main_idx)) = main {
                    let path = &cells[m];
                    pylon_points = default_pylons(group_style, path.len(), true, true)
                        .into_iter()
                        .map(|i| path[i])
                        .collect();
                    let main_len = way_length_blocks(bridge_ways[main_idx]);
                    let main_heading = heading_deg(bridge_ways[main_idx]);
                    if !pylon_points.is_empty() {
                        cable_carriers = group_indices
                            .iter()
                            .copied()
                            .filter(|&i| {
                                let way = bridge_ways[i];
                                i == main_idx
                                    || (way_length_blocks(way) * 10 >= main_len * 6
                                        && resolve_bridge_style_with_outline(way, outlines)
                                            == group_style
                                        && matches!(
                                            (heading_deg(way), main_heading),
                                            (Some(a), Some(b)) if headings_parallel(a, b)
                                        ))
                            })
                            .collect();
                    }
                }
            }

            let lit = group_indices
                .iter()
                .any(|&i| bridge_ways[i].tags.get("lit").map(String::as_str) == Some("yes"));
            let structure = structures.len();
            structures.push(StructureInfo {
                axis: follows_axis.then_some(((ax, az), (dir_x, dir_z))),
                design,
                lit,
            });

            // Populate per-member info.
            for (m, &idx) in group_indices.iter().enumerate() {
                let way = bridge_ways[idx];
                let (start_xz, end_xz) = ends(idx);
                for (xz, y) in [
                    (start_xz, member_ys[m].first()),
                    (end_xz, member_ys[m].last()),
                ] {
                    if let Some(&y) = y {
                        let joint = resolved_joints.entry(xz).or_insert(y);
                        *joint = (*joint).max(y);
                    }
                }
                let layer = effective_layer(way);
                let half = way_half_width(way, scale);
                let hung_span = cable_span
                    .as_ref()
                    .filter(|_| cable_carriers.contains(&idx));
                for (&(x, z), &y) in cells[m].iter().zip(&member_ys[m]) {
                    let hung = hung_span.is_some_and(|span| span.suspends(x, z));
                    for dx in -half..=half {
                        for dz in -half..=half {
                            if hung {
                                hung_decks
                                    .entry((x + dx, z + dz))
                                    .and_modify(|h| *h = (*h).max(y))
                                    .or_insert(y);
                            }
                            resolved_decks
                                .entry((x + dx, z + dz))
                                .and_modify(|e| {
                                    if y > e.0 {
                                        *e = (y, layer);
                                    }
                                })
                                .or_insert((y, layer));
                        }
                    }
                }
                members.insert(
                    way.id,
                    BridgeMemberInfo {
                        ys: std::mem::take(&mut member_ys[m]),
                        style: group_style,
                        start_is_group_boundary: is_edge(start_xz),
                        end_is_group_boundary: is_edge(end_xz),
                        structure,
                        cable_pylons: cable_carriers.contains(&idx).then(|| pylon_points.clone()),
                        cable_span: cable_span
                            .as_ref()
                            .filter(|_| cable_carriers.contains(&idx))
                            .cloned(),
                    },
                );
            }
        }

        // A raised way between two decks runs straight from one to the other.
        for way in other_highway_ways.iter().filter(|w| is_ramp_candidate(w)) {
            let (Some(a), Some(b)) = (way.nodes.first(), way.nodes.last()) else {
                continue;
            };
            let (Some(&ya), Some(&yb)) = (
                resolved_joints.get(&(a.x, a.z)),
                resolved_joints.get(&(b.x, b.z)),
            ) else {
                continue;
            };
            if claimed_ramp_ways.contains(&way.id) || ramps.contains_key(&way.id) {
                continue;
            }
            let Some(design) = node_to_bridge_indices
                .get(&(a.x, a.z))
                .and_then(|ids| members.get(&bridge_ways[ids[0]].id))
                .map(|m| structures[m.structure].design)
            else {
                continue;
            };
            let n = way_cells(way).len();
            let ys = (0..n)
                .map(|i| ya + ((yb - ya) as f32 * i as f32 / (n - 1).max(1) as f32).round() as i32)
                .collect();
            ramps.insert(
                way.id,
                BridgeRampInfo {
                    ys,
                    design,
                    fork: None,
                },
            );
        }

        // Rail decks: one level per viaduct, clear of its layer and what it crosses.
        let mut rail_uf = UnionFind::new(rail_bridge_ways.len());
        let mut rail_ends: HashMap<((i32, i32), i32), usize> = HashMap::new();
        for (i, way) in rail_bridge_ways.iter().enumerate() {
            let layer = effective_layer(way);
            for n in [&way.nodes[0], &way.nodes[way.nodes.len() - 1]] {
                match rail_ends.entry(((n.x, n.z), layer)) {
                    std::collections::hash_map::Entry::Occupied(e) => rail_uf.union(*e.get(), i),
                    std::collections::hash_map::Entry::Vacant(e) => {
                        e.insert(i);
                    }
                }
            }
        }
        // Track along a road deck of its own layer (a tram) rides that deck.
        for way in &rail_bridge_ways {
            let path = railways::build_smoothed_centerline(way);
            let layer = effective_layer(way);
            // The higher deck where the track runs between two, so it never flips between them.
            let on_road: Vec<Option<i32>> = path
                .iter()
                .map(|&(x, z)| {
                    let mut best: Option<i32> = None;
                    for dx in -RAIL_ON_DECK_REACH..=RAIL_ON_DECK_REACH {
                        for dz in -RAIL_ON_DECK_REACH..=RAIL_ON_DECK_REACH {
                            if let Some(&(y, l)) = resolved_decks.get(&(x + dx, z + dz)) {
                                if l == layer && best.is_none_or(|b| y > b) {
                                    best = Some(y);
                                }
                            }
                        }
                    }
                    best
                })
                .collect();
            let carried = on_road.iter().filter(|y| y.is_some()).count();
            // Nearly all of it, or the rest would hang off the deck without supports.
            if path.is_empty() || carried * 10 < path.len() * 9 {
                continue;
            }
            // Fill gaps from the neighbouring cells.
            let mut ys: Vec<Option<i32>> = on_road;
            for i in 1..ys.len() {
                if ys[i].is_none() {
                    ys[i] = ys[i - 1];
                }
            }
            for i in (0..ys.len().saturating_sub(1)).rev() {
                if ys[i].is_none() {
                    ys[i] = ys[i + 1];
                }
            }
            let mut ys: Vec<i32> = ys.into_iter().map(Option::unwrap_or_default).collect();
            // A lone cell off its neighbours' level would kink the track.
            for i in 1..ys.len().saturating_sub(1) {
                if ys[i - 1] == ys[i + 1] && ys[i] != ys[i - 1] {
                    ys[i] = ys[i - 1];
                }
            }
            for (y, &(x, z)) in ys.iter_mut().zip(&path) {
                *y = (*y).max(editor.get_ground_level(x, z));
            }
            rail_decks.insert(way.id, RailDeck::Carried(ys));
        }

        // Tracks running side by side share a level, so their decks can join.
        let rail_bboxes: Vec<(i32, i32, i32, i32)> =
            rail_bridge_ways.iter().map(|w| way_bbox(w)).collect();
        for a in 0..rail_bridge_ways.len() {
            for b in (a + 1)..rail_bridge_ways.len() {
                if rail_decks.contains_key(&rail_bridge_ways[a].id)
                    || rail_decks.contains_key(&rail_bridge_ways[b].id)
                    || rail_uf.find(a) == rail_uf.find(b)
                    || !bboxes_touch(
                        rail_bboxes[a],
                        rail_bboxes[b],
                        RAIL_SIDE_BY_SIDE_DISTANCE.ceil() as i32,
                    )
                {
                    continue;
                }
                if rails_side_by_side(rail_bridge_ways[a], rail_bridge_ways[b]) {
                    rail_uf.union(a, b);
                }
            }
        }

        let rail_internal = railways::rail_bridge_internal_endpoints(&rail_bridge_ways);
        let mut rail_groups: HashMap<usize, Vec<usize>> = HashMap::new();
        for (i, way) in rail_bridge_ways.iter().enumerate() {
            if rail_decks.contains_key(&way.id) {
                continue;
            }
            rail_groups.entry(rail_uf.find(i)).or_default().push(i);
        }
        for group in rail_groups.values() {
            let mut terrain_max = i32::MIN;
            let mut terrain_min = i32::MAX;
            let mut floor = i32::MIN;
            let mut layer = 0;
            let mut arch = false;
            for &i in group {
                let way = rail_bridge_ways[i];
                let path = railways::build_smoothed_centerline(way);
                let own_nodes: HashSet<(i32, i32)> = way.nodes.iter().map(|n| (n.x, n.z)).collect();
                let way_layer = effective_layer(way);
                layer = layer.max(way_layer);
                arch |= resolve_bridge_style_with_outline(way, outlines) == BridgeStyle::Arch;
                for (j, &(x, z)) in path.iter().enumerate() {
                    let ground = editor.get_ground_level(x, z);
                    terrain_max = terrain_max.max(ground);
                    terrain_min = terrain_min.min(ground);
                    let (px, pz) = path[j.saturating_sub(1)];
                    let (nx, nz) = path[(j + 1).min(path.len() - 1)];
                    let heading = ((nx - px) as f32, (nz - pz) as f32);
                    for seg in obstacles.at(x, z) {
                        if dist_to_segment(x as f32, z as f32, seg) > seg.reach
                            || !crosses(heading, seg)
                            || obstacles.ways[seg.way]
                                .nodes
                                .iter()
                                .any(|n| own_nodes.contains(&(n.x, n.z)))
                        {
                            continue;
                        }
                        floor = floor.max(ground + seg.headroom);
                    }
                    if let Some(&(lower_y, lower_layer)) = resolved_decks.get(&(x, z)) {
                        if lower_layer < way_layer {
                            floor = floor.max(lower_y + STACKED_DECK_HEADROOM);
                        }
                    }
                }
            }
            if terrain_max == i32::MIN {
                continue;
            }
            // Flat spans lift clear, one level more per layer; valley spans sit on their banks.
            let deck = if terrain_max - terrain_min < railways::RAIL_BRIDGE_DIP_THRESHOLD {
                let mut clearance =
                    railways::RAIL_BRIDGE_FLAT_CLEARANCE + (layer - 1).max(0) * LAYER_HEIGHT_STEP;
                if arch {
                    clearance = clearance.max(ARCH_MIN_CLEARANCE);
                }
                terrain_max + clearance
            } else {
                terrain_max
            };
            let level = deck.max(floor);
            for &i in group {
                let way = rail_bridge_ways[i];
                let cells = railways::build_smoothed_centerline(way);
                let terrain: Vec<i32> = cells
                    .iter()
                    .map(|&(x, z)| editor.get_ground_level(x, z))
                    .collect();
                let internal = |n: usize| {
                    let node = &way.nodes[n];
                    rail_internal.contains(&(node.x, node.z))
                };
                let start_internal = internal(0);
                let end_internal = internal(way.nodes.len() - 1);
                let ys = railways::fit_rail_deck(
                    &cells,
                    &terrain,
                    railways::rail_bridge_profile(&terrain, level, start_internal, end_internal),
                    [start_internal, end_internal],
                );
                let hung = cells
                    .iter()
                    .zip(&ys)
                    .map(|(&(x, z), &y)| hung_over(&hung_decks, x, z, y))
                    .collect();
                rail_decks.insert(
                    way.id,
                    RailDeck::Own(OwnRailDeck {
                        ys,
                        start_is_boundary: !start_internal,
                        end_is_boundary: !end_internal,
                        hung,
                    }),
                );
            }
        }

        let mut fork_arms = FnvHashMap::default();
        for &way in &other_highway_ways {
            let Some(ramp) = ramps.get(&way.id) else {
                continue;
            };
            let (Some(first), Some(last)) = (ramp.ys.first(), ramp.ys.last()) else {
                continue;
            };
            if first.abs_diff(*last) < 2 || way.nodes.len() != 2 {
                continue;
            }
            let start = usize::from(last < first);
            let foot = (way.nodes[start].x, way.nodes[start].z);
            if node_to_bridge_indices.contains_key(&foot) {
                continue;
            }
            let others = node_to_other_highways[&foot]
                .iter()
                .map(|&i| other_highway_ways[i])
                .filter(|w| !ramps.contains_key(&w.id));
            if let Some((fork, other)) = RampFork::at(way, start, others, scale) {
                if let Some(r) = ramps.get_mut(&way.id) {
                    r.fork = Some(Box::new(fork));
                    fork_arms.insert(way.id, Some(way.nodes[start].id));
                    fork_arms.insert(other, None);
                }
            }
        }

        Self {
            fork_arms,
            members,
            ramps,
            rail_decks,
            structures,
            landings,
        }
    }
}

fn majority_style(
    group_indices: &[usize],
    bridge_ways: &[&ProcessedWay],
    outlines: &BridgeOutlineIndex,
) -> BridgeStyle {
    let mut counts: HashMap<BridgeStyle, usize> = HashMap::new();
    for &idx in group_indices {
        let s = resolve_bridge_style_with_outline(bridge_ways[idx], outlines);
        *counts.entry(s).or_default() += 1;
    }
    // Fixed iteration order keeps world generation deterministic on ties.
    // Non-Beam styles come first so they win ties over Beam.
    const PRIORITY: [BridgeStyle; 7] = [
        BridgeStyle::Suspension,
        BridgeStyle::CableStayed,
        BridgeStyle::Arch,
        BridgeStyle::Truss,
        BridgeStyle::Covered,
        BridgeStyle::Boardwalk,
        BridgeStyle::Beam,
    ];
    let mut best = BridgeStyle::Beam;
    let mut best_count = 0;
    for s in PRIORITY {
        let c = counts.get(&s).copied().unwrap_or(0);
        if c > best_count {
            best = s;
            best_count = c;
        }
    }
    best
}

/// Lowest and highest deck over one column; two levels differ when bridges cross.
#[derive(Clone, Copy)]
struct DeckSpan {
    low: i32,
    high: i32,
}

// (x, z) -> deck Y for every cell on a bridge surface footprint.
pub struct BridgeSurfaceMap {
    cells: FnvHashMap<(i32, i32), DeckSpan>,
    // Columns under a deck with a road or track at grade.
    grade_crossings: FnvHashSet<(i32, i32)>,
    // Lowest rail viaduct deck Y per column.
    rail_decks: FnvHashMap<(i32, i32), i32>,
    // Rail viaduct centerline cells: (way id, deck Y).
    rail_tracks: FnvHashMap<(i32, i32), (u64, i32)>,
    // Railings, fills and piers of each structure, by the member way that draws them.
    parts: HashMap<u64, DeckParts>,
    // Cells the railings round the decks stand on, with their curb Y.
    railings: FnvHashMap<(i32, i32), i32>,
    // Cells decked over between the decks of one structure, no lane of any way.
    fills: FnvHashSet<(i32, i32)>,
}

impl BridgeSurfaceMap {
    /// Whether (x, z) is a deck or the railing round it, which a mapped barrier leaves alone.
    pub fn keeps_clear(&self, x: i32, z: i32) -> bool {
        self.cells.contains_key(&(x, z)) || self.railings.contains_key(&(x, z))
    }

    /// The railing cell nearest (x, z) within `radius`, and its curb Y.
    pub fn nearest_railing(&self, x: i32, z: i32, radius: i32) -> Option<((i32, i32), i32)> {
        let mut best: Option<(i32, (i32, i32), i32)> = None;
        for dx in -radius..=radius {
            for dz in -radius..=radius {
                let cell = (x + dx, z + dz);
                let d = dx * dx + dz * dz;
                if let Some(&y) = self.railings.get(&cell) {
                    if best.is_none_or(|(b, _, _)| d < b) {
                        best = Some((d, cell, y));
                    }
                }
            }
        }
        best.map(|(_, cell, y)| (cell, y))
    }

    /// The railings, fills and piers member `way_id` draws.
    pub fn parts_of(&self, way_id: u64) -> Option<&DeckParts> {
        self.parts.get(&way_id)
    }

    /// True when a rail viaduct deck over (x, z) lies within `tolerance` of `y`.
    pub fn rail_deck_near(&self, x: i32, z: i32, y: i32, tolerance: i32) -> bool {
        self.rail_decks
            .get(&(x, z))
            .is_some_and(|&r| (r - y).abs() <= tolerance)
    }

    /// Highest deck Y over (x, z).
    pub fn deck_y_at(&self, x: i32, z: i32) -> Option<i32> {
        self.cells.get(&(x, z)).map(|s| s.high)
    }

    /// Lowest and highest deck Y of the ways over (x, z), the fill between decks left out.
    pub fn lane_span_at(&self, x: i32, z: i32) -> Option<(i32, i32)> {
        if self.fills.contains(&(x, z)) {
            return None;
        }
        self.cells.get(&(x, z)).map(|s| (s.low, s.high))
    }

    /// Deck Y of the fill decked over between two decks at (x, z).
    pub fn fill_at(&self, x: i32, z: i32) -> Option<i32> {
        if !self.fills.contains(&(x, z)) {
            return None;
        }
        self.cells.get(&(x, z)).map(|s| s.high)
    }

    /// Curb Y of the railing standing on (x, z).
    pub fn curb_at(&self, x: i32, z: i32) -> Option<i32> {
        self.railings.get(&(x, z)).copied()
    }

    /// Lowest rail viaduct deck Y over (x, z).
    pub fn rail_deck_at(&self, x: i32, z: i32) -> Option<i32> {
        self.rail_decks.get(&(x, z)).copied()
    }

    pub fn contains(&self, x: i32, z: i32) -> bool {
        self.cells.contains_key(&(x, z))
    }

    pub fn is_empty(&self) -> bool {
        self.cells.is_empty()
    }

    /// True when a deck over (x, z) lies within `tolerance` of `y`.
    pub fn deck_near(&self, x: i32, z: i32, y: i32, tolerance: i32) -> bool {
        self.cells
            .get(&(x, z))
            .is_some_and(|s| s.low <= y + tolerance && s.high >= y - tolerance)
    }

    /// True when every deck over (x, z) stands clear of water at `water_y`.
    pub fn deck_clears(&self, x: i32, z: i32, water_y: i32) -> bool {
        self.cells
            .get(&(x, z))
            .is_some_and(|s| s.low >= water_y + FLOW_GAP)
    }

    #[cfg(test)]
    pub(crate) fn empty() -> Self {
        Self {
            cells: FnvHashMap::default(),
            grade_crossings: FnvHashSet::default(),
            rail_decks: FnvHashMap::default(),
            rail_tracks: FnvHashMap::default(),
            parts: HashMap::new(),
            railings: FnvHashMap::default(),
            fills: FnvHashSet::default(),
        }
    }

    #[cfg(test)]
    pub(crate) fn insert_deck(&mut self, x: i32, z: i32, y: i32) {
        self.cells.insert((x, z), DeckSpan { low: y, high: y });
    }

    /// Deck Y of a rail viaduct track running through (x, z), with its way id.
    pub fn rail_track_at(&self, x: i32, z: i32) -> Option<(u64, i32)> {
        self.rail_tracks.get(&(x, z)).copied()
    }

    /// True when a road or track runs at grade under the deck at (x, z).
    pub fn over_grade_way(&self, x: i32, z: i32) -> bool {
        self.grade_crossings.contains(&(x, z))
    }

    /// True when a support from a deck at `deck_y` would land on a road, track or lower deck.
    pub fn support_blocked(&self, x: i32, z: i32, deck_y: i32) -> bool {
        let lower = |y: i32| y <= deck_y - LOWER_DECK_GAP;
        self.grade_crossings.contains(&(x, z))
            || self.cells.get(&(x, z)).is_some_and(|s| lower(s.low))
            || self.rail_decks.get(&(x, z)).is_some_and(|&y| lower(y))
    }

    /// Top block of a deck structure in the column (x, z) itself, searched around the decks
    /// within `radius`; None when nothing in that column would hold a feature up.
    pub fn supported_top(&self, editor: &WorldEditor, x: i32, z: i32, radius: i32) -> Option<i32> {
        let mut lo = i32::MAX;
        let mut hi = i32::MIN;
        for dx in -radius..=radius {
            for dz in -radius..=radius {
                if let Some(s) = self.cells.get(&(x + dx, z + dz)) {
                    lo = lo.min(s.low);
                    hi = hi.max(s.high);
                }
            }
        }
        if lo > hi {
            return None;
        }
        editor.highest_block_between(x, z, lo - DECK_STRUCTURE_DEPTH, hi)
    }

    // Highest deck Y within `radius`; lets side features mapped just off the deck ride the bridge.
    /// The deck cell nearest (x, z) within `radius`, (x, z) itself first, and its deck Y.
    pub fn nearest_deck_cell(&self, x: i32, z: i32, radius: i32) -> Option<((i32, i32), i32)> {
        let mut best: Option<(i32, (i32, i32), i32)> = None;
        for dx in -radius..=radius {
            for dz in -radius..=radius {
                let cell = (x + dx, z + dz);
                let d = dx * dx + dz * dz;
                if let Some(s) = self.cells.get(&cell) {
                    if best.is_none_or(|(b, _, _)| d < b) {
                        best = Some((d, cell, s.high));
                    }
                }
            }
        }
        best.map(|(_, cell, y)| (cell, y))
    }

    pub fn nearby_deck_y(&self, x: i32, z: i32, radius: i32) -> Option<i32> {
        if let Some(s) = self.cells.get(&(x, z)) {
            return Some(s.high);
        }
        let mut found: Option<i32> = None;
        for dx in -radius..=radius {
            for dz in -radius..=radius {
                if dx == 0 && dz == 0 {
                    continue;
                }
                if let Some(s) = self.cells.get(&(x + dx, z + dz)) {
                    found = Some(found.map_or(s.high, |f| f.max(s.high)));
                }
            }
        }
        found
    }

    pub fn build(
        elements: &[ProcessedElement],
        structures: &BridgeStructureMap,
        scale: f64,
    ) -> Self {
        let mut cells: FnvHashMap<(i32, i32), DeckSpan> = FnvHashMap::default();
        for elem in elements {
            let ProcessedElement::Way(way) = elem else {
                continue;
            };
            if way.nodes.len() < 2 {
                continue;
            }
            let Some(highway_type) = way.tags.get("highway") else {
                continue;
            };

            let member = structures.lookup_member(way.id);
            let ramp = structures.lookup_ramp(way.id);
            if member.is_none() && ramp.is_none() {
                continue;
            }

            let block_range = highway_block_range(highway_type, &way.tags, scale);

            for (column, tds) in deck_columns(way, block_range) {
                let cell_y = match (member, ramp) {
                    (Some(info), _) => info.y_at(tds),
                    (None, Some(info)) if info.beside_road(column.0, column.1) => continue,
                    (None, Some(info)) => info.y_at(tds),
                    (None, None) => continue,
                };
                cells
                    .entry(column)
                    .and_modify(|s| {
                        s.low = s.low.min(cell_y);
                        s.high = s.high.max(cell_y);
                    })
                    .or_insert(DeckSpan {
                        low: cell_y,
                        high: cell_y,
                    });
            }
        }

        // Rail viaducts are rendered on their own, but still shelter what runs beneath them.
        let own_rail_decks = || {
            elements.iter().filter_map(|elem| match elem {
                ProcessedElement::Way(way) => match structures.rail_deck(way.id) {
                    Some(RailDeck::Own(deck)) => Some((way, deck)),
                    _ => None,
                },
                _ => None,
            })
        };
        let mut rail_tracks: FnvHashMap<(i32, i32), (u64, i32)> = FnvHashMap::default();
        for (way, deck) in own_rail_decks() {
            let path = railways::build_smoothed_centerline(way);
            for (&cell, &y) in path.iter().zip(&deck.ys) {
                rail_tracks.entry(cell).or_insert((way.id, y));
            }
        }
        let mut map = Self {
            cells,
            grade_crossings: FnvHashSet::default(),
            rail_decks: FnvHashMap::default(),
            rail_tracks,
            parts: HashMap::new(),
            railings: FnvHashMap::default(),
            fills: FnvHashSet::default(),
        };
        // The footprint the renderer lays, gaps to joined tracks included.
        let mut rail_decks: FnvHashMap<(i32, i32), i32> = FnvHashMap::default();
        for (way, deck) in own_rail_decks() {
            for (cell, y) in railways::rail_deck_footprint(&map, way, &deck.ys) {
                let low = rail_decks.entry(cell).or_insert(y);
                *low = (*low).min(y);
            }
        }
        let cells = &map.cells;

        let mut grade_crossings: FnvHashSet<(i32, i32)> = FnvHashSet::default();
        if !cells.is_empty() || !rail_decks.is_empty() {
            // Coarse occupancy so ways nowhere near a deck skip the per-cell stamping.
            let sheltered =
                |x: i32, z: i32| cells.contains_key(&(x, z)) || rail_decks.contains_key(&(x, z));
            let mut buckets: FnvHashSet<(i32, i32)> = FnvHashSet::default();
            for &(x, z) in cells.keys().chain(rail_decks.keys()) {
                buckets.insert((
                    x.div_euclid(OBSTACLE_GRID_CELL),
                    z.div_euclid(OBSTACLE_GRID_CELL),
                ));
            }
            for elem in elements {
                let ProcessedElement::Way(way) = elem else {
                    continue;
                };
                // An approach ramp is raised, not a road under the deck.
                if structures.lookup_ramp(way.id).is_some() {
                    continue;
                }
                let Some((half, _, _)) = grade_obstacle(way, scale) else {
                    continue;
                };
                // One cell of margin keeps piers off the kerb and the track bed.
                let reach = half + 1;
                for pair in way.nodes.windows(2) {
                    let (x0, x1) = (
                        pair[0].x.min(pair[1].x) - reach,
                        pair[0].x.max(pair[1].x) + reach,
                    );
                    let (z0, z1) = (
                        pair[0].z.min(pair[1].z) - reach,
                        pair[0].z.max(pair[1].z) + reach,
                    );
                    let near_deck = (x0.div_euclid(OBSTACLE_GRID_CELL)
                        ..=x1.div_euclid(OBSTACLE_GRID_CELL))
                        .any(|bx| {
                            (z0.div_euclid(OBSTACLE_GRID_CELL)..=z1.div_euclid(OBSTACLE_GRID_CELL))
                                .any(|bz| buckets.contains(&(bx, bz)))
                        });
                    if !near_deck {
                        continue;
                    }
                    for (x, _, z) in
                        bresenham_line(pair[0].x, 0, pair[0].z, pair[1].x, 0, pair[1].z)
                    {
                        // The same test per point, as a long way passes few decks.
                        let g = |v: i32| v.div_euclid(OBSTACLE_GRID_CELL);
                        if !(g(x - reach)..=g(x + reach)).any(|bx| {
                            (g(z - reach)..=g(z + reach)).any(|bz| buckets.contains(&(bx, bz)))
                        }) {
                            continue;
                        }
                        for dx in -reach..=reach {
                            for dz in -reach..=reach {
                                if sheltered(x + dx, z + dz) {
                                    grade_crossings.insert((x + dx, z + dz));
                                }
                            }
                        }
                    }
                }
            }
        }

        map.grade_crossings = grade_crossings;
        map.rail_decks = rail_decks;
        map
    }

    /// Lays out the railings, fills between decks and piers over the decks laid out.
    pub fn with_parts(
        mut self,
        elements: &[ProcessedElement],
        structures: &BridgeStructureMap,
        editor: &WorldEditor,
        scale: f64,
    ) -> Self {
        let parts = bridge_decks::plan(elements, structures, &self, editor, scale);
        for p in parts.values() {
            // Two structures can rail one cell; the higher curb keeps it, in any map order.
            for &(x, z, y) in p.rails.iter().chain(&p.lamps) {
                self.railings
                    .entry((x, z))
                    .and_modify(|r| *r = (*r).max(y))
                    .or_insert(y);
            }
            for &(x, z, y) in &p.fills {
                if !self.cells.contains_key(&(x, z)) {
                    self.fills.insert((x, z));
                }
                self.cells
                    .entry((x, z))
                    .and_modify(|s| {
                        s.low = s.low.min(y);
                        s.high = s.high.max(y);
                    })
                    .or_insert(DeckSpan { low: y, high: y });
            }
        }
        self.parts = parts;
        self
    }
}

pub(crate) fn is_bridge_way(way: &ProcessedWay) -> bool {
    if way.tags.get("indoor").map(|s| s.as_str()) == Some("yes") {
        return false;
    }
    // Jet bridges are stamped as a schematic, so a deck and piers under one would bury it.
    if way.tags.get("aeroway").map(|s| s.as_str()) == Some("jet_bridge") {
        return false;
    }
    way.tags
        .get("bridge")
        .map(|v| v.as_str())
        .is_some_and(|v| v != "no")
}

/// A bridge way that is a deck of its own, not a platform outline or area drawn on one.
pub(crate) fn lays_deck(way: &ProcessedWay) -> bool {
    let stop = matches!(
        way.tags.get("highway").map(String::as_str),
        Some("platform" | "bus_stop")
    );
    let ring = way.nodes.len() > 2
        && way.nodes.first().map(|n| (n.x, n.z)) == way.nodes.last().map(|n| (n.x, n.z));
    !(stop && ring) && way.tags.get("area").map(String::as_str) != Some("yes")
}

/// A highway leaving a bridge end node.
struct RoadOut {
    dir: (f32, f32),
    // False for a raised way, tagged like a ramp.
    at_grade: bool,
    vehicular: bool,
}

/// A built highway a deck can run on to: not in a tunnel, nor stairs or a lift up to it.
fn meets_a_deck(way: &ProcessedWay) -> bool {
    let highway = way.tags.get("highway").map(String::as_str).unwrap_or("");
    !matches!(
        highway,
        "steps"
            | "elevator"
            | "corridor"
            | "platform"
            | "construction"
            | "proposed"
            | "abandoned"
            | "razed"
    ) && way.tags.get("tunnel").is_none_or(|t| t == "no")
        && way.tags.get("indoor").is_none_or(|t| t == "no")
}

/// The level `road` runs at a few cells out from its end at `xz`, on its own ground.
fn road_level_beyond(
    editor: &WorldEditor,
    road: &ProcessedWay,
    xz: (i32, i32),
    connectivity: &HighwayConnectivityMap,
    scale: f64,
) -> Option<i32> {
    let half = way_half_width(road, scale);
    let profile = road_profile(editor, road, half, connectivity, |_, _| None);
    let last = profile.len().checked_sub(1)?;
    let first = road.nodes.first().map(|n| (n.x, n.z));
    let i = if first == Some(xz) {
        ROAD_BEYOND_CELLS.min(last)
    } else {
        last - ROAD_BEYOND_CELLS.min(last)
    };
    Some(profile[i])
}

/// Whether the decks at a node all leave within a narrow fan and a road leaves well outside it.
fn leaves_outside(decks: &[(f32, f32)], roads: &[(f32, f32)]) -> bool {
    use std::f32::consts::TAU;
    let mut angles: Vec<f32> = decks.iter().map(|d| d.1.atan2(d.0)).collect();
    if angles.is_empty() {
        return false;
    }
    angles.sort_by(f32::total_cmp);
    // The widest gap between neighbouring deck directions, going round.
    let (from, gap) = angles
        .iter()
        .enumerate()
        .map(|(i, &a)| {
            let next = angles.get(i + 1).copied().unwrap_or(angles[0] + TAU);
            (a, next - a)
        })
        .max_by(|a, b| a.1.total_cmp(&b.1))
        .unwrap_or((0.0, TAU));
    TAU - gap <= EDGE_MAX_FAN
        && roads.iter().any(|r| {
            let off = (r.1.atan2(r.0) - from).rem_euclid(TAU);
            off >= EDGE_ROAD_MARGIN && off <= gap - EDGE_ROAD_MARGIN
        })
}

/// Unit directions a way leaves node `k` in, towards the first node 3+ blocks off each side.
fn leaving_dirs(nodes: &[ProcessedNode], k: usize) -> Vec<(f32, f32)> {
    fn first_clear<'a>(
        here: &ProcessedNode,
        others: impl Iterator<Item = &'a ProcessedNode>,
    ) -> Option<(f32, f32)> {
        let mut last = None;
        for n in others {
            let (dx, dz) = ((n.x - here.x) as f32, (n.z - here.z) as f32);
            let len = (dx * dx + dz * dz).sqrt();
            if len > 0.0 {
                last = Some((dx / len, dz / len));
                if len >= 3.0 {
                    break;
                }
            }
        }
        last
    }
    let here = &nodes[k];
    [
        first_clear(here, nodes[k + 1..].iter()),
        first_clear(here, nodes[..k].iter().rev()),
    ]
    .into_iter()
    .flatten()
    .collect()
}

fn is_ramp_candidate(way: &ProcessedWay) -> bool {
    if is_bridge_way(way) {
        return false;
    }
    if way.tags.get("indoor").map(|s| s.as_str()) == Some("yes") {
        return false;
    }
    if way.tags.get("embankment").is_some_and(|v| v != "no") {
        return true;
    }
    if way.tags.get("man_made").map(|s| s.as_str()) == Some("embankment") {
        return true;
    }
    if let Some(layer) = way.tags.get("layer").and_then(|v| v.parse::<i32>().ok()) {
        if layer >= 1 {
            return true;
        }
    }
    false
}

/// Half-width and headroom of an at-grade way a bridge must clear, and whether it carries
/// traffic that cannot pass at the deck's level: a road or railway, not a path or track.
pub(crate) fn grade_obstacle(way: &ProcessedWay, scale: f64) -> Option<(i32, i32, bool)> {
    if way.nodes.len() < 2
        || way.tags.get("area").map(String::as_str) == Some("yes")
        || way.tags.get("indoor").map(String::as_str) == Some("yes")
    {
        return None;
    }
    if let Some(highway) = way.tags.get("highway").map(String::as_str) {
        let below_ground = way.tags.get("tunnel").map(String::as_str) == Some("yes")
            || crate::element_processing::highways::below_street_level(&way.tags);
        if is_bridge_way(way)
            || below_ground
            || effective_layer(way) > 0
            || matches!(
                highway,
                "street_lamp"
                    | "crossing"
                    | "bus_stop"
                    | "proposed"
                    | "construction"
                    | "razed"
                    | "abandoned"
                    | "elevator"
                    | "platform"
                    | "corridor"
            )
        {
            return None;
        }
        let path = is_non_vehicular_bridge_highway(highway) || highway == "track";
        let headroom = if path { PATH_HEADROOM } else { ROAD_HEADROOM };
        return Some((
            highway_block_range(highway, &way.tags, scale),
            headroom,
            !path,
        ));
    }
    if railways::is_at_grade_track(way) {
        let (headroom, must_clear) = match way.tags.get("railway").map(String::as_str) {
            Some("tram") => (ROAD_HEADROOM, true),
            Some("miniature") => (PATH_HEADROOM, false),
            _ => (RAIL_HEADROOM, true),
        };
        return Some((1, headroom, must_clear));
    }
    None
}

/// Headroom over a waterway centerline, which the DEM often doesn't show.
fn waterway_clearance(way: &ProcessedWay) -> Option<i32> {
    if way.nodes.len() < 2
        || way.tags.get("tunnel").is_some_and(|t| t != "no")
        || way.tags.get("area").map(String::as_str) == Some("yes")
    {
        return None;
    }
    match way.tags.get("waterway").map(String::as_str)? {
        "river" | "canal" => Some(RIVER_HEADROOM),
        "stream" => Some(STREAM_HEADROOM),
        _ => None,
    }
}

/// One at-grade segment a deck may have to clear.
struct GradeSegment {
    ax: f32,
    az: f32,
    bx: f32,
    bz: f32,
    // Distance from the centerline still inside the way's footprint.
    reach: f32,
    headroom: i32,
    // Roads and rails, which a short deck still has to clear; water and paths it need not.
    must_clear: bool,
    // Cells per block the deck may climb to clear it.
    run: f32,
    // Headroom the deck reaches however steeply; None for what may pass lower.
    least_headroom: Option<i32>,
    // Index into `GradeObstacles::ways`.
    way: usize,
}

/// Bucketed at-grade ways near any bridge, for clearance lookups along deck centerlines.
struct GradeObstacles<'a> {
    ways: Vec<&'a ProcessedWay>,
    segments: Vec<GradeSegment>,
    buckets: HashMap<(i32, i32), Vec<u32>>,
}

impl<'a> GradeObstacles<'a> {
    fn build(elements: &'a [ProcessedElement], scale: f64, bounds: (i32, i32, i32, i32)) -> Self {
        let mut out = Self {
            ways: Vec::new(),
            segments: Vec::new(),
            buckets: HashMap::new(),
        };
        let (min_x, min_z, max_x, max_z) = bounds;
        for elem in elements {
            let ProcessedElement::Way(way) = elem else {
                continue;
            };
            let grade = grade_obstacle(way, scale);
            let water = grade.is_none();
            let Some((half, headroom, must_clear)) =
                grade.or_else(|| waterway_clearance(way).map(|headroom| (0, headroom, false)))
            else {
                continue;
            };
            let reach = half as f32 + 0.5;
            let r = half + 1;
            let (run, least_headroom) = if water {
                (SOFT_RUN, None)
            } else if must_clear {
                // Traffic still fits a block lower; rails keep the catenary clear.
                let least = if headroom >= RAIL_HEADROOM {
                    headroom
                } else {
                    headroom - 1
                };
                (HARD_RUN, Some(least))
            } else {
                (HARD_RUN, None)
            };
            let mut way_idx: Option<usize> = None;
            for pair in way.nodes.windows(2) {
                let (x0, x1) = (pair[0].x.min(pair[1].x) - r, pair[0].x.max(pair[1].x) + r);
                let (z0, z1) = (pair[0].z.min(pair[1].z) - r, pair[0].z.max(pair[1].z) + r);
                if x1 < min_x || x0 > max_x || z1 < min_z || z0 > max_z {
                    continue;
                }
                let w = *way_idx.get_or_insert_with(|| {
                    out.ways.push(way);
                    out.ways.len() - 1
                });
                let seg = out.segments.len() as u32;
                out.segments.push(GradeSegment {
                    ax: pair[0].x as f32,
                    az: pair[0].z as f32,
                    bx: pair[1].x as f32,
                    bz: pair[1].z as f32,
                    reach,
                    headroom,
                    must_clear,
                    run,
                    least_headroom,
                    way: w,
                });
                for bx in x0.div_euclid(OBSTACLE_GRID_CELL)..=x1.div_euclid(OBSTACLE_GRID_CELL) {
                    for bz in z0.div_euclid(OBSTACLE_GRID_CELL)..=z1.div_euclid(OBSTACLE_GRID_CELL)
                    {
                        out.buckets.entry((bx, bz)).or_default().push(seg);
                    }
                }
            }
        }
        out
    }

    fn at(&self, x: i32, z: i32) -> impl Iterator<Item = &GradeSegment> {
        self.buckets
            .get(&(
                x.div_euclid(OBSTACLE_GRID_CELL),
                z.div_euclid(OBSTACLE_GRID_CELL),
            ))
            .into_iter()
            .flatten()
            .map(|&i| &self.segments[i as usize])
    }
}

/// False when the deck runs along the segment rather than across it.
fn crosses(heading: (f32, f32), seg: &GradeSegment) -> bool {
    let (sx, sz) = (seg.bx - seg.ax, seg.bz - seg.az);
    let norms = (heading.0.hypot(heading.1)) * sx.hypot(sz);
    if norms <= 0.0 {
        return true;
    }
    // cos 30°
    (heading.0 * sx + heading.1 * sz).abs() / norms < 0.866
}

fn dist_to_segment(px: f32, pz: f32, seg: &GradeSegment) -> f32 {
    let (dx, dz) = (seg.bx - seg.ax, seg.bz - seg.az);
    let len_sq = dx * dx + dz * dz;
    let t = if len_sq > 0.0 {
        (((px - seg.ax) * dx + (pz - seg.az) * dz) / len_sq).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let (cx, cz) = (seg.ax + t * dx, seg.az + t * dz);
    ((px - cx).powi(2) + (pz - cz).powi(2)).sqrt()
}

/// Centerline cells in the renderer's order, shared nodes counted once.
pub(crate) fn way_cells(way: &ProcessedWay) -> Vec<(i32, i32)> {
    let mut cells = Vec::new();
    for (seg_idx, pair) in way.nodes.windows(2).enumerate() {
        let line = bresenham_line(pair[0].x, 0, pair[0].z, pair[1].x, 0, pair[1].z);
        let skip = usize::from(seg_idx > 0);
        cells.extend(line.into_iter().skip(skip).map(|(x, _, z)| (x, z)));
    }
    cells
}

/// Steps along segment `from`-`to` an offset reaches, on its step vector, not the main axis.
pub(crate) fn along_steps(from: (i32, i32), to: (i32, i32)) -> impl Fn(i32, i32) -> i32 {
    let (dx, dz) = (to.0 - from.0, to.1 - from.1);
    let run = dx.abs().max(dz.abs()).max(1) as f32;
    let (ex, ez) = (dx as f32 / run, dz as f32 / run);
    let inv = 1.0 / (ex * ex + ez * ez).max(f32::EPSILON);
    move |ox: i32, oz: i32| ((ox as f32 * ex + oz as f32 * ez) * inv).round() as i32
}

/// Columns a way's stamps cover, each with the centerline cell its level comes from: the
/// square of a deck, the disc of an approach ramp.
pub(crate) fn deck_columns(way: &ProcessedWay, half: i32) -> Vec<((i32, i32), usize)> {
    let square = stamps_square(way);
    let total: usize = way
        .nodes
        .windows(2)
        .map(|p| (p[1].x - p[0].x).abs().max((p[1].z - p[0].z).abs()) as usize)
        .sum();
    let mut out = Vec::new();
    let mut start = 0usize;
    let mut seen: FnvHashSet<(i32, i32)> = FnvHashSet::default();
    for (seg_idx, pair) in way.nodes.windows(2).enumerate() {
        let (a, b) = ((pair[0].x, pair[0].z), (pair[1].x, pair[1].z));
        let along = along_steps(a, b);
        let line = bresenham_line(a.0, 0, a.1, b.0, 0, b.1);
        seen.clear();
        for &(x, _, z) in line.iter().skip(usize::from(seg_idx > 0)) {
            for dx in -half..=half {
                for dz in -half..=half {
                    if !square && !in_road_stamp(dx, dz, half) {
                        continue;
                    }
                    let c = (x + dx, z + dz);
                    if seen.insert(c) {
                        let i = (start as i32 + along(c.0 - a.0, c.1 - a.1)).clamp(0, total as i32);
                        out.push((c, i as usize));
                    }
                }
            }
        }
        start += line.len().saturating_sub(1);
    }
    out
}

/// Holds this few cells apart are one landing, as two carriageways meeting one road.
const NEAR_HOLD_STEPS: i32 = 3;

/// A deck cell held at a level: a landing, joint or short ramp the deck eases to.
struct DeckHold {
    member: usize,
    cell: usize,
    y: i32,
}

/// Eases each member's deck to where it is held, then keeps neighbouring cells within a block
/// of each other. Cells of different members on one spot are one cell of the deck, so a
/// ramp runs on through the members beyond a short one.
fn settle_deck(
    ys: &mut [Vec<i32>],
    cells: &[Vec<(i32, i32)>],
    needs: &[Vec<i32>],
    live: &[bool],
    holds: &[DeckHold],
) {
    use std::cmp::Reverse;
    use std::collections::{BinaryHeap, VecDeque};
    type Cell = (usize, usize);
    let lens: Vec<usize> = ys.iter().map(Vec::len).collect();
    let mut at: HashMap<(i32, i32), Vec<Cell>> = HashMap::new();
    for (m, cs) in cells.iter().enumerate() {
        if live[m] {
            for (i, &c) in cs.iter().enumerate().take(lens[m]) {
                at.entry(c).or_default().push((m, i));
            }
        }
    }
    let neighbours = |(m, i): Cell| {
        let mut out: Vec<(Cell, i32)> = at[&cells[m][i]]
            .iter()
            .filter(|&&c| c != (m, i))
            .map(|&c| (c, 0))
            .collect();
        if i > 0 {
            out.push(((m, i - 1), 1));
        }
        if i + 1 < lens[m] {
            out.push(((m, i + 1), 1));
        }
        out
    };
    // Steps from a cell to every cell within `reach`, and the cell each was reached from.
    let around = |from: Cell, reach: i32| {
        let mut dist: HashMap<Cell, i32> = HashMap::from([(from, 0)]);
        let mut prev: HashMap<Cell, Cell> = HashMap::new();
        let mut queue: VecDeque<Cell> = VecDeque::from([from]);
        while let Some(c) = queue.pop_front() {
            let d = dist[&c];
            for (n, w) in neighbours(c) {
                if d + w <= reach && dist.get(&n).is_none_or(|&old| d + w < old) {
                    dist.insert(n, d + w);
                    prev.insert(n, c);
                    if w == 0 {
                        queue.push_front(n);
                    } else {
                        queue.push_back(n);
                    }
                }
            }
        }
        (dist, prev)
    };
    // One hold per spot, the lowest; any member there reaches the others at no cost.
    let mut spots: HashMap<(i32, i32), &DeckHold> = HashMap::new();
    for h in holds {
        let spot = spots.entry(cells[h.member][h.cell]).or_insert(h);
        if h.y < spot.y {
            *spot = h;
        }
    }
    let mut holds: Vec<&DeckHold> = spots.into_values().collect();
    holds.sort_by_key(|h| (h.member, h.cell));
    // A ramp's length, as for an end ramp inside one way.
    let ease_len = |m: usize| (lens[m] as f32 * 0.35).clamp(15.0, 50.0) as i32;
    let reached: Vec<_> = holds
        .iter()
        .map(|h| around((h.member, h.cell), 2 * ease_len(h.member)))
        .collect();

    // Ease to each hold over a ramp's length, or half the way to the next hold past its own
    // landing.
    let profile: Vec<Vec<i32>> = ys.to_vec();
    for (k, h) in holds.iter().enumerate() {
        if (profile[h.member][h.cell] - h.y).abs() <= 1 {
            ys[h.member][h.cell] = h.y;
            continue;
        }
        let down = profile[h.member][h.cell] > h.y;
        let dist = &reached[k].0;
        let next = holds
            .iter()
            .enumerate()
            .filter(|&(o, _)| o != k)
            .filter_map(|(_, o)| dist.get(&(o.member, o.cell)))
            .filter(|&&d| d > NEAR_HOLD_STEPS)
            .min();
        let len = next
            .map_or(ease_len(h.member), |d| ease_len(h.member).min(d / 2))
            .max(1);
        let Some(far) = dist.values().filter(|&&d| d <= len).max().copied() else {
            continue;
        };
        let rim = dist
            .iter()
            .filter(|&(_, &d)| d == far)
            .map(|(c, _)| profile[c.0][c.1]);
        let level = if down { rim.max() } else { rim.min() }.unwrap_or(h.y);
        for (&(m, i), &d) in dist.iter().filter(|&(_, &d)| d <= far) {
            let t = d as f32 / far.max(1) as f32;
            let ramp = (h.y as f32 + (level - h.y) as f32 * t).round() as i32;
            ys[m][i] = if down {
                ys[m][i].min(ramp)
            } else {
                ys[m][i].max(ramp)
            };
        }
    }

    // Between holds that close, the deck runs straight from one to the other unless a cell
    // on the way needs it higher.
    for (k, a) in holds.iter().enumerate() {
        let (dist, prev) = &reached[k];
        for b in &holds[k + 1..] {
            let Some(&span) = dist.get(&(b.member, b.cell)).filter(|&&d| d >= 2) else {
                continue;
            };
            let mut path = vec![(b.member, b.cell)];
            while let Some(&p) = prev.get(path.last().unwrap()) {
                path.push(p);
            }
            let line = |c: &Cell| a.y as f32 + (b.y - a.y) as f32 * dist[c] as f32 / span as f32;
            if path.iter().all(|c| needs[c.0][c.1] as f32 <= line(c) + 1.0) {
                for c in &path {
                    let y = (line(c).round() as i32).max(needs[c.0][c.1]);
                    ys[c.0][c.1] = ys[c.0][c.1].min(y);
                }
            }
        }
    }

    // No cell more than a block per cell above a hold.
    let mut cap: Vec<Vec<i32>> = ys.iter().map(|r| vec![i32::MAX; r.len()]).collect();
    let mut heap: BinaryHeap<Reverse<(i32, Cell)>> = BinaryHeap::new();
    for h in &holds {
        cap[h.member][h.cell] = h.y;
        heap.push(Reverse((h.y, (h.member, h.cell))));
    }
    while let Some(Reverse((y, c))) = heap.pop() {
        if y > cap[c.0][c.1] {
            continue;
        }
        for (n, w) in neighbours(c) {
            if y + w < cap[n.0][n.1] {
                cap[n.0][n.1] = y + w;
                heap.push(Reverse((y + w, n)));
            }
        }
    }
    // Nor more than a block per cell below any other; this never lifts a cell past its cap.
    let mut lift: Vec<Vec<i32>> = ys.iter().map(|r| vec![i32::MIN; r.len()]).collect();
    let mut heap: BinaryHeap<(i32, Cell)> = BinaryHeap::new();
    for m in (0..ys.len()).filter(|&m| live[m]) {
        for i in 0..ys[m].len() {
            let y = ys[m][i].min(cap[m][i]);
            lift[m][i] = y;
            heap.push((y, (m, i)));
        }
    }
    while let Some((y, c)) = heap.pop() {
        if y < lift[c.0][c.1] {
            continue;
        }
        for (n, w) in neighbours(c) {
            if y - w > lift[n.0][n.1] {
                lift[n.0][n.1] = y - w;
                heap.push((y - w, n));
            }
        }
    }
    for m in (0..ys.len()).filter(|&m| live[m]) {
        ys[m].copy_from_slice(&lift[m]);
    }
}

/// Eases members off their landings at `run` cells a block, where skewed twin decks step.
fn ease_landings(ys: &mut [Vec<i32>], needs: &[Vec<i32>], holds: &[DeckHold], run: f32) {
    for h in holds {
        let (row, need) = (&mut ys[h.member], &needs[h.member]);
        if row.get(h.cell) != Some(&h.y) {
            continue;
        }
        for (j, y) in row.iter_mut().enumerate() {
            let d = j.abs_diff(h.cell) as f32;
            let cap = h.y + (d / run).floor() as i32;
            *y = (*y).min(cap.max(need[j]));
        }
    }
    // Keep neighbouring cells within a block, lifting where a need left a jump.
    for row in ys.iter_mut() {
        for j in 1..row.len() {
            row[j] = row[j].max(row[j - 1] - 1);
        }
        for j in (0..row.len().saturating_sub(1)).rev() {
            row[j] = row[j].max(row[j + 1] - 1);
        }
    }
}

/// Least concave majorant: clears every requirement without sagging into a gap.
fn upper_hull(mut pts: Vec<(f32, f32)>) -> Vec<(f32, f32)> {
    pts.sort_by(|a, b| a.0.total_cmp(&b.0).then(b.1.total_cmp(&a.1)));
    let mut hull: Vec<(f32, f32)> = Vec::with_capacity(pts.len());
    for p in pts {
        if hull.last().is_some_and(|l| (l.0 - p.0).abs() < 1e-4) {
            continue;
        }
        while hull.len() >= 2 {
            let (o, a) = (hull[hull.len() - 2], hull[hull.len() - 1]);
            let cross = (a.0 - o.0) * (p.1 - o.1) - (a.1 - o.1) * (p.0 - o.0);
            if cross >= 0.0 {
                hull.pop();
            } else {
                break;
            }
        }
        hull.push(p);
    }
    hull
}

fn hull_at(hull: &[(f32, f32)], u: f32) -> f32 {
    match hull {
        [] => 0.0,
        [only] => only.1,
        [first, .., last] => {
            if u <= first.0 {
                return first.1;
            }
            if u >= last.0 {
                return last.1;
            }
            let i = hull.partition_point(|p| p.0 <= u);
            let (a, b) = (hull[i - 1], hull[i]);
            a.1 + (b.1 - a.1) * (u - a.0) / (b.0 - a.0).max(1e-6)
        }
    }
}

/// True when the sequence runs one way, allowing small back-steps of `tolerance`.
fn is_monotonic(us: &[f32], tolerance: f32) -> bool {
    let (Some(&first), Some(&last)) = (us.first(), us.last()) else {
        return true;
    };
    let rising = last >= first;
    let mut extreme = first;
    for &u in us {
        if rising {
            if u < extreme - tolerance {
                return false;
            }
            extreme = extreme.max(u);
        } else {
            if u > extreme + tolerance {
                return false;
            }
            extreme = extreme.min(u);
        }
    }
    true
}

fn effective_layer(way: &ProcessedWay) -> i32 {
    way.tags
        .get("layer")
        .and_then(|v| v.parse::<i32>().ok())
        .map(|l| l.max(0))
        .unwrap_or_else(|| if is_bridge_way(way) { 1 } else { 0 })
}

/// Squared distance between two cells, wide enough for any world.
fn dist2(a: (i32, i32), b: (i32, i32)) -> i64 {
    let (dx, dz) = (i64::from(a.0 - b.0), i64::from(a.1 - b.1));
    dx * dx + dz * dz
}

fn way_half_width_max(indices: &[usize], ways: &[&ProcessedWay], scale: f64) -> i32 {
    indices
        .iter()
        .map(|&i| way_half_width(ways[i], scale))
        .max()
        .unwrap_or(0)
}

/// The names a bridge way goes by.
fn bridge_names(way: &ProcessedWay) -> impl Iterator<Item = &str> {
    ["bridge:name", "name"]
        .into_iter()
        .filter_map(|k| way.tags.get(k).map(String::as_str))
}

/// Whether any of member `idx`'s cells hangs from `span`.
/// Whether track at (x, z, y) runs beside or under a deck hanging from mapped towers.
fn hung_over(hung_decks: &HashMap<(i32, i32), i32>, x: i32, z: i32, y: i32) -> bool {
    (-RAIL_ON_DECK_REACH..=RAIL_ON_DECK_REACH).any(|dx| {
        (-RAIL_ON_DECK_REACH..=RAIL_ON_DECK_REACH).any(|dz| {
            hung_decks
                .get(&(x + dx, z + dz))
                .is_some_and(|&deck| deck >= y - 1)
        })
    })
}

fn cells_suspended(
    cells: &[Vec<(i32, i32)>],
    indices: &[usize],
    idx: usize,
    span: &CableSpan,
) -> bool {
    indices
        .iter()
        .position(|&i| i == idx)
        .is_some_and(|m| cells[m].iter().any(|&(x, z)| span.suspends(x, z)))
}

fn way_half_width(way: &ProcessedWay, scale: f64) -> i32 {
    highway_block_range(
        way.tags.get("highway").map(String::as_str).unwrap_or(""),
        &way.tags,
        scale,
    )
}

fn way_bbox(way: &ProcessedWay) -> (i32, i32, i32, i32) {
    way.nodes.iter().fold(
        (i32::MAX, i32::MAX, i32::MIN, i32::MIN),
        |(x0, z0, x1, z1), n| (x0.min(n.x), z0.min(n.z), x1.max(n.x), z1.max(n.z)),
    )
}

fn bboxes_touch(a: (i32, i32, i32, i32), b: (i32, i32, i32, i32), margin: i32) -> bool {
    a.0 - margin <= b.2 && b.0 - margin <= a.2 && a.1 - margin <= b.3 && b.1 - margin <= a.3
}

fn way_length_blocks(way: &ProcessedWay) -> usize {
    way.nodes
        .windows(2)
        .map(|p| {
            let dx = (p[1].x - p[0].x) as f32;
            let dz = (p[1].z - p[0].z) as f32;
            (dx * dx + dz * dz).sqrt() as usize
        })
        .sum()
}

fn centroid(way: &ProcessedWay) -> (i32, i32) {
    let n = way.nodes.len() as i64;
    if n == 0 {
        return (0, 0);
    }
    let mut sx: i64 = 0;
    let mut sz: i64 = 0;
    for node in &way.nodes {
        sx += node.x as i64;
        sz += node.z as i64;
    }
    ((sx / n) as i32, (sz / n) as i32)
}

fn headings_parallel(ha: f32, hb: f32) -> bool {
    let mut diff = (ha - hb).abs() % 360.0;
    if diff > 180.0 {
        diff = 360.0 - diff;
    }
    // Parallel or antiparallel both count — carriageways may be drawn either direction.
    diff <= DUAL_CARRIAGEWAY_HEADING_TOLERANCE_DEG
        || (180.0 - diff).abs() <= DUAL_CARRIAGEWAY_HEADING_TOLERANCE_DEG
}

/// Rail bridges on one layer close enough for their decks to join.
fn rails_side_by_side(a: &ProcessedWay, b: &ProcessedWay) -> bool {
    if effective_layer(a) != effective_layer(b) {
        return false;
    }
    let (Some(ha), Some(hb)) = (heading_deg(a), heading_deg(b)) else {
        return false;
    };
    if !headings_parallel(ha, hb) {
        return false;
    }
    let (short, long) = if way_length_blocks(a) <= way_length_blocks(b) {
        (a, b)
    } else {
        (b, a)
    };
    let samples = coverage_samples(short);
    let alongside = samples
        .iter()
        .filter(|&&(px, pz)| lateral_offset_to_way(px, pz, long) <= RAIL_SIDE_BY_SIDE_DISTANCE)
        .count();
    alongside * 2 > samples.len()
}

/// Parallel bridge ways forming one deck, across layers only when the decks touch.
fn side_by_side(a: &ProcessedWay, b: &ProcessedWay, scale: f64) -> bool {
    let (Some(ha), Some(hb)) = (heading_deg(a), heading_deg(b)) else {
        return false;
    };
    if !headings_parallel(ha, hb) {
        return false;
    }
    let same_layer = effective_layer(a) == effective_layer(b);
    let touching = (way_half_width(a, scale) + way_half_width(b, scale) + 1) as f32
        + SIDE_DECK_EDGE_GAP_BLOCKS;
    // Carriageways of one named bridge lie further apart than a median.
    let same_name = bridge_names(a).any(|n| bridge_names(b).any(|m| m == n));
    let max_dist = if same_layer && same_name {
        touching.max(NAMED_CARRIAGEWAY_MAX_DISTANCE_BLOCKS)
    } else if same_layer {
        touching.max(DUAL_CARRIAGEWAY_MAX_DISTANCE_BLOCKS)
    } else {
        touching
    };
    let (short, long) = if way_length_blocks(a) <= way_length_blocks(b) {
        (a, b)
    } else {
        (b, a)
    };
    let offsets: Vec<f32> = coverage_samples(short)
        .iter()
        .map(|&(px, pz)| lateral_offset_to_way(px, pz, long))
        .collect();
    let alongside = offsets.iter().filter(|&&d| d <= max_dist).count();
    if same_layer {
        // Carriageways are often split at different nodes.
        alongside * 2 > offsets.len()
    } else {
        // Fully alongside, never stacked.
        let mean = offsets.iter().sum::<f32>() / offsets.len().max(1) as f32;
        alongside == offsets.len() && mean >= 1.5
    }
}

/// Points at even arc-length fractions along the way, endpoints included.
fn coverage_samples(way: &ProcessedWay) -> Vec<(f32, f32)> {
    // Degenerate ways: test the lone point, never an empty (vacuously covered) set.
    if way.nodes.len() < 2 {
        return way.nodes.iter().map(|n| (n.x as f32, n.z as f32)).collect();
    }
    let mut cum: Vec<f32> = Vec::with_capacity(way.nodes.len());
    cum.push(0.0);
    let mut total = 0.0f32;
    for pair in way.nodes.windows(2) {
        let dx = (pair[1].x - pair[0].x) as f32;
        let dz = (pair[1].z - pair[0].z) as f32;
        total += (dx * dx + dz * dz).sqrt();
        cum.push(total);
    }
    [0.0f32, 0.25, 0.5, 0.75, 1.0]
        .iter()
        .map(|f| {
            let target = total * f;
            let mut seg = 0;
            while seg + 1 < cum.len() - 1 && cum[seg + 1] < target {
                seg += 1;
            }
            let seg_len = (cum[seg + 1] - cum[seg]).max(1e-6);
            let t = ((target - cum[seg]) / seg_len).clamp(0.0, 1.0);
            let (a, b) = (&way.nodes[seg], &way.nodes[seg + 1]);
            (
                a.x as f32 + t * (b.x - a.x) as f32,
                a.z as f32 + t * (b.z - a.z) as f32,
            )
        })
        .collect()
}

/// Minimum distance from a point to any centerline segment of the way.
fn lateral_offset_to_way(px: f32, pz: f32, way: &ProcessedWay) -> f32 {
    let mut best = f32::MAX;
    for pair in way.nodes.windows(2) {
        let (ax, az) = (pair[0].x as f32, pair[0].z as f32);
        let (bx, bz) = (pair[1].x as f32, pair[1].z as f32);
        let (dx, dz) = (bx - ax, bz - az);
        let len_sq = dx * dx + dz * dz;
        let t = if len_sq > 0.0 {
            (((px - ax) * dx + (pz - az) * dz) / len_sq).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let (cx, cz) = (ax + t * dx, az + t * dz);
        best = best.min(((px - cx).powi(2) + (pz - cz).powi(2)).sqrt());
    }
    best
}

fn heading_deg(way: &ProcessedWay) -> Option<f32> {
    if way.nodes.len() < 2 {
        return None;
    }
    let s = &way.nodes[0];
    let e = &way.nodes[way.nodes.len() - 1];
    let dx = (e.x - s.x) as f32;
    let dz = (e.z - s.z) as f32;
    if dx == 0.0 && dz == 0.0 {
        return None;
    }
    Some(dz.atan2(dx).to_degrees())
}

struct UnionFind {
    parent: Vec<usize>,
    rank: Vec<u8>,
}

impl UnionFind {
    fn new(n: usize) -> Self {
        Self {
            parent: (0..n).collect(),
            rank: vec![0; n],
        }
    }
    fn find(&mut self, mut i: usize) -> usize {
        while self.parent[i] != i {
            self.parent[i] = self.parent[self.parent[i]];
            i = self.parent[i];
        }
        i
    }
    fn union(&mut self, a: usize, b: usize) {
        let ra = self.find(a);
        let rb = self.find(b);
        if ra == rb {
            return;
        }
        if self.rank[ra] < self.rank[rb] {
            self.parent[ra] = rb;
        } else if self.rank[ra] > self.rank[rb] {
            self.parent[rb] = ra;
        } else {
            self.parent[rb] = ra;
            self.rank[ra] += 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn track_hangs_only_beside_or_under_a_hung_deck() {
        let mut hung: HashMap<(i32, i32), i32> = HashMap::new();
        hung.insert((10, 0), 30);
        // Under it, or level with it beside the road.
        assert!(hung_over(&hung, 10, 0, 22));
        assert!(hung_over(&hung, 10 + RAIL_ON_DECK_REACH, 0, 30));
        // Off to one side, or over it.
        assert!(!hung_over(&hung, 10 + RAIL_ON_DECK_REACH + 1, 0, 22));
        assert!(!hung_over(&hung, 10, 0, 40));
    }
    use crate::coordinate_system::cartesian::XZBBox;
    use crate::coordinate_system::geographic::LLBBox;
    use crate::element_processing::highways::build_highway_connectivity_map;
    use crate::osm_parser::ProcessedNode;
    use crate::world_editor::WorldEditor;
    use std::collections::HashMap as StdMap;
    use std::path::PathBuf;

    fn test_editor(xzbbox: &XZBBox) -> WorldEditor<'_> {
        let llbbox = LLBBox::new(54.6, 9.9, 54.61, 9.91).unwrap();
        WorldEditor::new(PathBuf::from("/dev/null/unused"), xzbbox, llbbox)
    }

    fn straight_bridge_way(
        id: u64,
        highway: &str,
        x1: i32,
        z1: i32,
        x2: i32,
        z2: i32,
    ) -> ProcessedWay {
        let mut tags = StdMap::new();
        tags.insert("highway".to_string(), highway.to_string());
        tags.insert("bridge".to_string(), "yes".to_string());
        ProcessedWay {
            id,
            nodes: vec![
                ProcessedNode {
                    id: id * 10 + 1,
                    tags: Default::default(),
                    x: x1,
                    z: z1,
                },
                ProcessedNode {
                    id: id * 10 + 2,
                    tags: Default::default(),
                    x: x2,
                    z: z2,
                },
            ],
            tags,
        }
    }

    fn design_of(structures: &BridgeStructureMap, id: u64) -> DeckDesign {
        structures
            .structure_of(structures.lookup_member(id).expect("member exists"))
            .design
    }

    #[test]
    fn decks_are_built_for_what_crosses_them() {
        let xzbbox = XZBBox::rect_from_xz_lengths(100.0, 100.0).unwrap();
        let editor = test_editor(&xzbbox);
        let ways = vec![
            ProcessedElement::Way(straight_bridge_way(1, "footway", 10, 20, 60, 20)),
            ProcessedElement::Way(straight_bridge_way(2, "primary", 10, 50, 60, 50)),
            ProcessedElement::Way(straight_bridge_way(3, "motorway", 10, 80, 60, 80)),
        ];
        let outlines = BridgeOutlineIndex::build(&ways);
        let structures = BridgeStructureMap::build(
            &ways,
            &editor,
            &build_highway_connectivity_map(&ways),
            &outlines,
            1.0,
        );
        assert_eq!(design_of(&structures, 1), DeckDesign::Foot);
        assert_eq!(design_of(&structures, 2), DeckDesign::Road);
        assert_eq!(design_of(&structures, 3), DeckDesign::Motorway);
    }

    fn way_with(id: u64, tags: &[(&str, &str)], points: &[(i32, i32)]) -> ProcessedWay {
        ProcessedWay {
            id,
            nodes: points
                .iter()
                .enumerate()
                .map(|(i, &(x, z))| ProcessedNode {
                    id: id * 100 + i as u64,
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

    const ROAD_BRIDGE: &[(&str, &str)] = &[("highway", "residential"), ("bridge", "yes")];

    /// Structures over a 100x100 world whose terrain Y at column x is `height(x)`.
    fn structures_over(
        ways: &[ProcessedWay],
        height: impl Fn(usize) -> f32,
    ) -> (BridgeStructureMap, BridgeSurfaceMap) {
        let xzbbox = XZBBox::rect_from_xz_lengths(100.0, 100.0).unwrap();
        let mut editor = test_editor(&xzbbox);
        let row: Vec<f32> = (0..100).map(height).collect();
        let ground = crate::ground::Ground::new_elevation_test(vec![row; 100], 100, 100);
        editor.set_ground(std::sync::Arc::new(ground));
        let elements: Vec<ProcessedElement> =
            ways.iter().cloned().map(ProcessedElement::Way).collect();
        let outlines = BridgeOutlineIndex::build(&elements);
        let structures = BridgeStructureMap::build(
            &elements,
            &editor,
            &build_highway_connectivity_map(&elements),
            &outlines,
            1.0,
        );
        let surface = BridgeSurfaceMap::build(&elements, &structures, 1.0);
        (structures, surface)
    }

    fn ys(structures: &BridgeStructureMap, id: u64) -> Vec<i32> {
        let member = structures.lookup_member(id).expect("member exists");
        (0..member.ys.len()).map(|i| member.y_at(i)).collect()
    }

    #[test]
    fn only_a_shared_one_way_fork_can_share_the_width_of_a_ramp() {
        let tags = [("highway", "primary"), ("oneway", "yes"), ("width", "7")];
        let ramp = way_with(1, &tags, &[(10, 10), (30, 10)]);
        let mut arm = way_with(2, &tags, &[(10, 10), (32, 17)]);
        let fits =
            |other: &ProcessedWay| RampFork::at(&ramp, 0, std::iter::once(other), 1.0).is_some();
        assert!(
            !fits(&arm),
            "coincident coordinates with different node IDs"
        );
        arm.nodes[0].id = ramp.nodes[0].id;
        assert!(fits(&arm));
        arm.nodes[1].x = 25;
        assert!(!fits(&arm), "a short arm leaves a wall inside the ramp");
        arm.nodes[1].x = 1010;
        arm.nodes[1].z = 310;
        assert!(!fits(&arm), "a through road keeps its lanes beyond a fork");
        let mut long_ramp = ramp.clone();
        long_ramp.nodes[1].x = 1010;
        arm.nodes[1].x = 970;
        arm.nodes[1].z = 290;
        assert!(RampFork::at(&long_ramp, 0, [&arm].into_iter(), 1.0).is_none());
        arm.nodes[1].x = 32;
        arm.nodes[1].z = 17;
        for (k, v) in [
            ("width", "3"),
            ("oneway", "no"),
            ("oneway", "-1"),
            ("tunnel", "yes"),
        ] {
            let mut other = arm.clone();
            other.tags.insert(k.into(), v.into());
            assert!(!fits(&other), "{k}={v}");
        }
        assert!(RampFork::at(&ramp, 0, [&arm, &arm].into_iter(), 1.0).is_none());
    }

    #[test]
    fn two_node_carriageways_side_by_side_are_one_structure() {
        // Single-segment ways: the middle node is the end node.
        let tags = &[
            ("highway", "secondary"),
            ("bridge", "yes"),
            ("oneway", "yes"),
        ];
        let a = way_with(1, tags, &[(10, 40), (70, 40)]);
        let b = way_with(2, tags, &[(70, 48), (10, 48)]);
        assert!(side_by_side(&a, &b, 1.0));
        let far = way_with(3, tags, &[(70, 90), (10, 90)]);
        assert!(!side_by_side(&a, &far, 1.0));
    }

    #[test]
    fn sidewalk_on_another_layer_shares_the_road_deck() {
        let road = way_with(
            1,
            &[("highway", "primary"), ("bridge", "yes"), ("layer", "2")],
            &[(10, 40), (80, 40)],
        );
        let walk = way_with(
            2,
            &[("highway", "footway"), ("bridge", "yes"), ("layer", "1")],
            &[(10, 48), (80, 48)],
        );
        let (structures, _) = structures_over(&[road, walk], |_| 0.0);
        let road_y = ys(&structures, 1)[35];
        assert!(road_y > 0, "a long deck over flat ground rises");
        assert_eq!(
            ys(&structures, 2)[35],
            road_y,
            "sidewalk rides the road deck"
        );
    }

    #[test]
    fn deck_clears_a_road_passing_underneath() {
        let bridge = way_with(1, ROAD_BRIDGE, &[(10, 40), (34, 40)]);
        let road = way_with(2, &[("highway", "residential")], &[(22, 10), (22, 70)]);
        let (structures, surface) = structures_over(&[bridge, road], |_| 0.0);
        let profile = ys(&structures, 1);
        assert_eq!(profile[0], 0, "meets the ground at its ends");
        assert_eq!(*profile.last().unwrap(), 0);
        // Too short for a gentle ramp: it climbs to the road's least headroom.
        assert!(
            profile[12] >= ROAD_HEADROOM - 1,
            "clears the road: {profile:?}"
        );
        assert!(surface.support_blocked(22, 40, profile[12]));
        assert!(!surface.support_blocked(15, 40, profile[5]));
    }

    // A One World area cuts the way 64 blocks past its edge; the deck must not land there.
    #[test]
    fn a_deck_carries_on_past_the_end_the_clip_cut() {
        let mut bridge = way_with(1, ROAD_BRIDGE, &[(10, 40), (34, 40)]);
        bridge.nodes[1].id = 1 << 62;
        let road = way_with(2, &[("highway", "residential")], &[(22, 10), (22, 70)]);
        let (structures, _) = structures_over(&[bridge, road], |_| 0.0);
        let profile = ys(&structures, 1);
        assert_eq!(profile[0], 0, "the mapped end still lands");
        assert!(
            *profile.last().unwrap() >= ROAD_HEADROOM - 1,
            "stays up at the cut: {profile:?}"
        );
    }

    /// Münchener Straße over the Fehlbach in Erding, with the footbridges either side of
    /// it, at 48.3057, 11.9053: one structure about 30 blocks long, too short for ramps.
    #[test]
    fn a_short_road_bridge_with_footbridges_over_a_river_stays_level() {
        let layer_one = |highway| [("highway", highway), ("bridge", "yes"), ("layer", "1")];
        let ways = [
            way_with(1, &layer_one("tertiary"), &[(60, 46), (39, 58), (38, 59)]),
            way_with(2, &layer_one("footway"), &[(38, 53), (60, 42)]),
            way_with(
                3,
                &layer_one("footway"),
                &[(37, 65), (43, 60), (52, 54), (61, 49)],
            ),
            way_with(4, &[("waterway", "river")], &[(55, 82), (49, 4)]),
            way_with(5, &[("highway", "tertiary")], &[(69, 42), (60, 46)]),
            way_with(
                6,
                &[("highway", "tertiary")],
                &[(38, 59), (37, 60), (30, 65)],
            ),
            way_with(7, &[("highway", "footway")], &[(60, 42), (68, 37)]),
            way_with(
                8,
                &[("highway", "footway")],
                &[(38, 53), (36, 50), (30, 45)],
            ),
            way_with(9, &[("highway", "footway")], &[(61, 49), (69, 46)]),
            way_with(10, &[("highway", "footway")], &[(28, 76), (37, 65)]),
        ];
        let (structures, _) = structures_over(&ways, |_| 0.0);
        for id in 1..=3 {
            let profile = ys(&structures, id);
            assert!(profile.iter().all(|&y| y == 0), "way {id}: {profile:?}");
        }
    }

    #[test]
    fn a_curved_deck_is_as_long_as_it_walks_not_as_its_chord() {
        // A half turn about 44 blocks long whose ends are only 28 apart.
        let curve: Vec<(i32, i32)> = (0..=10)
            .map(|i| {
                let a = f64::from(i) * std::f64::consts::PI / 10.0;
                (
                    20 + (14.0 * (1.0 - a.cos())).round() as i32,
                    40 + (14.0 * a.sin()).round() as i32,
                )
            })
            .collect();
        let bridge = way_with(
            1,
            &[
                ("highway", "residential"),
                ("bridge", "yes"),
                ("layer", "1"),
            ],
            &curve,
        );
        let (structures, _) = structures_over(&[bridge], |_| 0.0);
        assert!(*ys(&structures, 1).iter().max().unwrap() > 0);
    }

    #[test]
    fn a_long_arch_rises_to_a_gentle_camber_but_a_short_one_stays_level() {
        let arch = &[
            ("highway", "residential"),
            ("bridge", "yes"),
            ("bridge:structure", "arch"),
        ];
        let (structures, _) = structures_over(&[way_with(1, arch, &[(10, 40), (80, 40)])], |_| 0.0);
        let profile = ys(&structures, 1);
        assert!(*profile.iter().max().unwrap() > 0, "{profile:?}");
        assert_gentle(&profile, SOFT_RUN as usize - 1);
        let (structures, _) = structures_over(&[way_with(1, arch, &[(10, 40), (44, 40)])], |_| 0.0);
        assert!(ys(&structures, 1).iter().all(|&y| y == 0));
    }

    /// Steps no closer than `run` cells apart, except at a profile's very ends.
    fn assert_gentle(profile: &[i32], run: usize) {
        let steps: Vec<usize> = (1..profile.len())
            .filter(|&i| profile[i] != profile[i - 1])
            .collect();
        for pair in steps.windows(2) {
            assert!(pair[1] - pair[0] >= run, "{profile:?}");
        }
        assert_no_jumps(profile);
    }

    #[test]
    fn a_long_flat_bridge_rises_only_as_far_as_gentle_ramps_reach() {
        let tags = &[("highway", "primary"), ("bridge", "yes"), ("layer", "1")];
        let (structures, _) = structures_over(&[way_with(1, tags, &[(5, 40), (55, 40)])], |_| 0.0);
        let profile = ys(&structures, 1);
        let top = *profile.iter().max().unwrap();
        assert!(top > 0 && top < LAYER_HEIGHT_STEP, "{profile:?}");
        assert_gentle(&profile, SOFT_RUN as usize - 1);
    }

    /// Structures over flat ground at Y 0, with land-cover water across columns `water`.
    fn structures_over_water(
        ways: &[ProcessedWay],
        water: std::ops::RangeInclusive<usize>,
    ) -> BridgeStructureMap {
        use crate::land_cover::{LandCoverData, LC_WATER};
        let xzbbox = XZBBox::rect_from_xz_lengths(100.0, 100.0).unwrap();
        let mut editor = test_editor(&xzbbox);
        let row: Vec<u8> = (0..100)
            .map(|x| if water.contains(&x) { LC_WATER } else { 10 })
            .collect();
        let lc = LandCoverData {
            grid: vec![row; 100],
            water_distance: vec![vec![0; 100]; 100],
            water_blend_cache: once_cell::sync::OnceCell::new(),
            beach_tiles: once_cell::sync::OnceCell::new(),
            inland_water: Default::default(),
            width: 100,
            height: 100,
            cells_per_meter: 1.0,
        };
        let ground = crate::ground::Ground::new_flat_land_cover_test(lc, 100, 100);
        editor.set_ground(std::sync::Arc::new(ground));
        let elements: Vec<ProcessedElement> =
            ways.iter().cloned().map(ProcessedElement::Way).collect();
        BridgeStructureMap::build(
            &elements,
            &editor,
            &build_highway_connectivity_map(&elements),
            &BridgeOutlineIndex::build(&elements),
            1.0,
        )
    }

    #[test]
    fn a_short_bridge_over_water_lets_it_run_on_underneath() {
        let tags = &[("highway", "footway"), ("bridge", "yes")];
        let bridge = || way_with(1, tags, &[(40, 40), (60, 40)]);
        let over_water = ys(&structures_over_water(&[bridge()], 44..=56), 1);
        assert!(over_water[4..=16].iter().all(|&y| y > 0), "{over_water:?}");
        assert!(
            over_water[9..=11].iter().all(|&y| y >= WATER_GAP),
            "{over_water:?}"
        );
        assert_eq!((over_water[0], over_water[20]), (0, 0));
        assert_gentle(&over_water, SHORT_WATER_RUN as usize);
        let over_land = ys(&structures_over_water(&[bridge()], 0..=0), 1);
        assert!(over_land.iter().all(|&y| y == 0), "{over_land:?}");
        let over_a_sliver = ys(&structures_over_water(&[bridge()], 50..=50), 1);
        assert!(over_a_sliver.iter().all(|&y| y == 0), "{over_a_sliver:?}");
    }

    #[test]
    fn sidewalks_beside_a_road_rise_over_water_with_it() {
        let road = &[
            ("highway", "residential"),
            ("bridge", "yes"),
            ("layer", "1"),
        ];
        let foot = &[("highway", "footway"), ("bridge", "yes"), ("layer", "1")];
        let alone = ys(
            &structures_over_water(&[way_with(1, road, &[(40, 40), (55, 40)])], 43..=51),
            1,
        );
        assert!(alone.iter().any(|&y| y >= FLOW_GAP), "{alone:?}");
        let beside = structures_over_water(
            &[
                way_with(1, road, &[(40, 40), (55, 40)]),
                way_with(2, foot, &[(40, 44), (55, 44)]),
                way_with(3, foot, &[(40, 36), (55, 36)]),
            ],
            43..=51,
        );
        assert_eq!(ys(&beside, 1), alone);
        assert_eq!(ys(&beside, 2), alone);
    }

    #[test]
    fn a_platform_along_a_bridge_is_a_deck_but_its_outline_is_not() {
        let platform = &[("highway", "platform"), ("bridge", "yes")];
        assert!(lays_deck(&way_with(1, platform, &[(10, 40), (50, 40)])));
        let outline = [(10, 40), (50, 40), (50, 44), (10, 44), (10, 40)];
        assert!(!lays_deck(&way_with(2, platform, &outline)));
    }

    /// A passage under the street is nothing a viaduct's piers keep clear of.
    #[test]
    fn a_way_under_the_street_is_no_obstacle_to_a_bridge() {
        let obstacle = |tags: &[(&str, &str)]| {
            grade_obstacle(&way_with(1, tags, &[(10, 40), (50, 40)]), 1.0).is_some()
        };
        assert!(obstacle(&[("highway", "footway")]));
        assert!(obstacle(&[("highway", "steps"), ("level", "-1;0")]));
        for level in ["-1", "-0.7", "-1;-0.7", "-2;-1.5"] {
            assert!(!obstacle(&[("highway", "footway"), ("level", level)]));
        }
        assert!(!obstacle(&[("highway", "footway"), ("tunnel", "yes")]));
    }

    #[test]
    fn stairs_down_off_a_terrace_descend_evenly() {
        let tags = &[("highway", "steps"), ("bridge", "yes")];
        let terrace = |x: usize| if x < 20 { 8.0 } else { 0.0 };
        let (structures, _) = structures_over(&[way_with(1, tags, &[(10, 40), (32, 40)])], terrace);
        let profile = ys(&structures, 1);
        let descent = &profile[9..];
        assert!(descent.windows(2).all(|w| w[1] <= w[0]), "{profile:?}");
        let runs: Vec<usize> = descent.chunk_by(|a, b| a == b).map(<[i32]>::len).collect();
        let inner = &runs[1..runs.len() - 1];
        assert!(inner.iter().max() <= Some(&2), "{profile:?}");
    }

    #[test]
    fn stairs_over_the_same_span_climb_to_their_layer() {
        let tags = &[("highway", "steps"), ("bridge", "yes"), ("layer", "1")];
        let (structures, _) = structures_over(&[way_with(1, tags, &[(5, 40), (55, 40)])], |_| 0.0);
        let profile = ys(&structures, 1);
        assert_eq!(
            profile.iter().max(),
            Some(&LAYER_HEIGHT_STEP),
            "{profile:?}"
        );
        assert_eq!((profile[0], profile[profile.len() - 1]), (0, 0));
        assert_gentle(&profile, HARD_RUN as usize - 1);
    }

    #[test]
    fn an_approach_road_climbs_to_a_deck_too_short_to_clear_a_road() {
        let bridge = way_with(1, ROAD_BRIDGE, &[(40, 40), (60, 40)]);
        let west = way_with(2, &[("highway", "residential")], &[(0, 40), (40, 40)]);
        let east = way_with(3, &[("highway", "residential")], &[(60, 40), (99, 40)]);
        let under = way_with(4, &[("highway", "residential")], &[(50, 0), (50, 99)]);
        let (structures, _) = structures_over(&[bridge, west, east, under], |_| 0.0);
        let deck = ys(&structures, 1);
        assert!(deck[10] >= ROAD_HEADROOM, "clears the road: {deck:?}");
        for id in [2, 3] {
            let ramp = structures
                .lookup_ramp(id)
                .expect("the approach climbs")
                .ys();
            assert_gentle(ramp, HARD_RUN as usize);
            assert!(ramp.contains(&0), "lands on the road: {ramp:?}");
        }
        assert_eq!(structures.lookup_ramp(2).unwrap().ys().last(), deck.first());
        assert_eq!(structures.lookup_ramp(3).unwrap().ys().first(), deck.last());
    }

    #[test]
    fn an_approach_with_a_junction_close_by_stays_at_grade() {
        let bridge = way_with(1, ROAD_BRIDGE, &[(40, 40), (60, 40)]);
        let west = way_with(2, &[("highway", "residential")], &[(34, 40), (40, 40)]);
        let side = way_with(
            3,
            &[("highway", "residential")],
            &[(34, 0), (34, 40), (34, 99)],
        );
        let under = way_with(4, &[("highway", "residential")], &[(50, 0), (50, 99)]);
        let (structures, _) = structures_over(&[bridge, west, side, under], |_| 0.0);
        assert!(structures.lookup_ramp(2).is_none());
        assert_eq!(ys(&structures, 1)[0], 0);
    }

    #[test]
    fn short_bridge_rises_no_steeper_than_a_block_per_cell() {
        let bridge = way_with(1, ROAD_BRIDGE, &[(20, 40), (26, 40)]);
        // A road, which even a deck this short has to clear.
        let road = way_with(2, &[("highway", "residential")], &[(23, 10), (23, 70)]);
        let (structures, _) = structures_over(&[bridge, road], |_| 0.0);
        let profile = ys(&structures, 1);
        assert!(*profile.iter().max().unwrap() <= 3, "{profile:?}");
        for pair in profile.windows(2) {
            assert!((pair[0] - pair[1]).abs() <= 1, "{profile:?}");
        }
    }

    #[test]
    fn approach_road_meeting_the_deck_does_not_lift_it() {
        let bridge = way_with(1, ROAD_BRIDGE, &[(10, 40), (34, 40)]);
        let road = way_with(
            2,
            &[("highway", "residential")],
            &[(34, 10), (34, 40), (34, 70)],
        );
        let (structures, _) = structures_over(&[bridge, road], |_| 0.0);
        assert!(ys(&structures, 1).iter().all(|&y| y == 0));
    }

    #[test]
    fn deck_spans_a_valley_instead_of_following_it() {
        let bridge = way_with(1, ROAD_BRIDGE, &[(10, 40), (70, 40)]);
        let (structures, _) =
            structures_over(
                &[bridge],
                |x| {
                    if (25..=55).contains(&x) {
                        0.0
                    } else {
                        20.0
                    }
                },
            );
        assert!(ys(&structures, 1).iter().all(|&y| y == 20));
    }

    #[test]
    fn deck_runs_straight_between_banks_of_different_height() {
        let bridge = way_with(1, ROAD_BRIDGE, &[(10, 40), (70, 40)]);
        let (structures, _) = structures_over(&[bridge], |x| match x {
            ..=15 => 10.0,
            65.. => 30.0,
            _ => 0.0,
        });
        let profile = ys(&structures, 1);
        assert_eq!(profile[0], 10);
        assert_eq!(*profile.last().unwrap(), 30);
        assert!((18..=22).contains(&profile[30]), "{profile:?}");
    }

    #[test]
    fn upper_deck_clears_the_deck_it_crosses() {
        let lower = way_with(
            1,
            &[
                ("highway", "residential"),
                ("bridge", "yes"),
                ("layer", "1"),
            ],
            &[(20, 40), (44, 40)],
        );
        let upper = way_with(
            2,
            &[
                ("highway", "residential"),
                ("bridge", "yes"),
                ("layer", "2"),
            ],
            &[(32, 20), (32, 60)],
        );
        let (structures, surface) = structures_over(&[lower, upper], |_| 0.0);
        let lower_y = ys(&structures, 1)[12];
        let upper_y = ys(&structures, 2)[20];
        assert!(
            upper_y >= lower_y + STACKED_DECK_HEADROOM,
            "{lower_y} vs {upper_y}"
        );
        assert!(surface.support_blocked(32, 40, upper_y));
    }

    #[test]
    fn joint_between_layers_stays_in_the_air() {
        let approach = way_with(
            1,
            &[("highway", "motorway"), ("bridge", "yes"), ("layer", "1")],
            &[(10, 40), (40, 40)],
        );
        let span = way_with(
            2,
            &[("highway", "motorway"), ("bridge", "yes"), ("layer", "2")],
            &[(40, 40), (70, 40)],
        );
        let road = way_with(3, &[("highway", "residential")], &[(36, 10), (36, 70)]);
        let (structures, _) = structures_over(&[approach, span, road], |_| 0.0);
        let approach_end = *ys(&structures, 1).last().unwrap();
        assert!(approach_end > 0, "the joint is not a place to touch down");
        assert_eq!(
            ys(&structures, 2)[0],
            approach_end,
            "both sides meet at the joint"
        );
    }

    #[test]
    fn approach_ramp_slopes_from_the_deck_to_the_road_beyond() {
        let bridge = way_with(
            1,
            &[
                ("highway", "residential"),
                ("bridge", "yes"),
                ("layer", "1"),
            ],
            &[(40, 40), (80, 40)],
        );
        let ramp = way_with(
            2,
            &[("highway", "residential"), ("embankment", "yes")],
            &[(10, 40), (40, 40)],
        );
        let road = way_with(3, &[("highway", "residential")], &[(0, 40), (10, 40)]);
        let (structures, _) = structures_over(&[bridge, ramp, road], |_| 0.0);
        let deck = ys(&structures, 1)[0];
        let ramp = structures.lookup_ramp(2).expect("tagged ramp").ys();
        assert!(deck > 2, "the bridge is raised");
        assert_eq!(ramp.last(), Some(&deck), "the ramp meets the deck");
        assert_eq!(ramp.first(), Some(&0), "and the road beyond at grade");
        assert!(
            ramp.windows(2).all(|w| (0..=1).contains(&(w[1] - w[0]))),
            "{ramp:?}"
        );
    }

    #[test]
    fn a_raised_way_between_two_decks_carries_them_over_level() {
        // As between the towers of a bascule bridge: deck, way on the pier, deck.
        let tags = &[("highway", "trunk"), ("bridge", "yes"), ("layer", "1")];
        let north = way_with(1, tags, &[(5, 40), (40, 40)]);
        let link = way_with(
            2,
            &[("highway", "trunk"), ("layer", "1")],
            &[(40, 40), (60, 40)],
        );
        let south = way_with(3, tags, &[(60, 40), (95, 40)]);
        let under_n = way_with(4, &[("highway", "residential")], &[(25, 0), (25, 99)]);
        let under_s = way_with(5, &[("highway", "residential")], &[(75, 0), (75, 99)]);
        let (structures, _) = structures_over(&[north, link, south, under_n, under_s], |_| 0.0);
        let (n, s) = (ys(&structures, 1), ys(&structures, 3));
        let link = structures.lookup_ramp(2).expect("linking way").ys();
        assert!(*n.last().unwrap() > 0 && s[0] > 0, "{n:?} {s:?}");
        assert_eq!(link.first(), n.last(), "{link:?}");
        assert_eq!(link.last(), s.first(), "{link:?}");
        let (lo, hi) = (n.last().unwrap().min(&s[0]), n.last().unwrap().max(&s[0]));
        assert!(link.iter().all(|y| (lo..=hi).contains(&y)), "{link:?}");
    }

    #[test]
    fn ramp_profile_rides_over_ground_above_its_grade() {
        let mut ground = vec![0; 31];
        ground[10..14].fill(5);
        let ys = ramp_profile(&ground, 6, false);
        assert_eq!((ys[0], ys[30]), (0, 6));
        assert_eq!(ys[20], 4, "a straight grade elsewhere");
        for (i, (y, g)) in ys.iter().zip(&ground).enumerate() {
            assert!(y >= g, "buried at {i}: {ys:?}");
        }
    }

    #[test]
    fn a_long_embankment_way_meets_the_ground_and_follows_it() {
        let ground = vec![0; 200];
        let ys = ramp_profile(&ground, 6, true);
        assert_eq!(ys[0], 6);
        let landed = ys.iter().position(|&y| y == 0).expect("the ramp lands");
        assert!(
            landed <= 6 * RAMP_RUN_PER_BLOCK as usize,
            "landed at {landed}"
        );
        assert!(ys[landed..].iter().all(|&y| y == 0));
    }

    /// The deck and the at-grade road reaching its end at (40, 40), over terrain `height(x)`.
    fn deck_and_road_at_a_landing(height: impl Fn(usize) -> f32) -> (Vec<i32>, Vec<i32>, i32) {
        let bridge = way_with(1, ROAD_BRIDGE, &[(40, 40), (70, 40)]);
        let road = way_with(2, &[("highway", "residential")], &[(10, 40), (40, 40)]);
        let xzbbox = XZBBox::rect_from_xz_lengths(100.0, 100.0).unwrap();
        let mut editor = test_editor(&xzbbox);
        let row: Vec<f32> = (0..100).map(height).collect();
        let ground = crate::ground::Ground::new_elevation_test(vec![row; 100], 100, 100);
        editor.set_ground(Arc::new(ground));
        let elements = [
            ProcessedElement::Way(bridge),
            ProcessedElement::Way(road.clone()),
        ];
        let connectivity = build_highway_connectivity_map(&elements);
        let outlines = BridgeOutlineIndex::build(&elements);
        let structures =
            BridgeStructureMap::build(&elements, &editor, &connectivity, &outlines, 1.0);
        let block_range = highway_block_range("residential", &road.tags, 1.0);
        // Pinned as `at_grade_profile` pins a road's shared nodes.
        let road_ys = road_profile(&editor, &road, block_range, &connectivity, |x, z| {
            connectivity.is_shared(x, z).then(|| {
                structures
                    .landing_y(x, z)
                    .unwrap_or_else(|| junction_level(&editor, x, z))
            })
        });
        (ys(&structures, 1), road_ys, junction_level(&editor, 40, 40))
    }

    #[test]
    fn a_road_reaches_an_anchored_bridge_end_at_its_landing() {
        // The deck starts at the lip of a drop, where the cell and the ground around it differ.
        let (deck, road, junction) =
            deck_and_road_at_a_landing(|x| if x < 40 { 20.0 } else { 10.0 });
        assert_eq!(Some(&deck[0]), road.last());
        assert!(
            (junction..=junction + LANDING_LIFT).contains(&deck[0]),
            "lifted toward the road, but only so far: {deck:?}"
        );
    }

    #[test]
    fn a_deck_landing_on_a_bank_meets_the_road_beyond_without_a_dip() {
        // Half the junction's ground is the bank a block under the road it carries on.
        let (deck, road, junction) =
            deck_and_road_at_a_landing(|x| if x < 40 { 11.0 } else { 10.0 });
        assert_eq!(junction, 10);
        assert_eq!(deck[0], 11, "{deck:?}");
        assert!(road[road.len() - 6..].iter().all(|&y| y == 11), "{road:?}");
    }

    fn assert_no_jumps(profile: &[i32]) {
        for pair in profile.windows(2) {
            assert!((pair[0] - pair[1]).abs() <= 1, "{profile:?}");
        }
    }

    #[test]
    fn decks_forking_off_a_road_come_down_to_it() {
        let tags = &[("highway", "primary"), ("bridge", "yes"), ("layer", "1")];
        let south = way_with(1, tags, &[(50, 20), (50, 80)]);
        let east = way_with(2, tags, &[(50, 20), (80, 70)]);
        let road = way_with(3, &[("highway", "primary")], &[(50, 0), (50, 20)]);
        let under = way_with(4, &[("highway", "residential")], &[(0, 50), (99, 50)]);
        let (structures, _) = structures_over(&[south, east, road, under], |_| 0.0);
        for id in [1, 2] {
            let profile = ys(&structures, id);
            assert_eq!(profile[0], 0, "lands where the road leaves: {profile:?}");
            assert!(*profile.iter().max().unwrap() >= ROAD_HEADROOM - 1);
            assert_no_jumps(&profile);
        }
    }

    #[test]
    fn a_side_road_off_a_continuing_deck_does_not_land_it() {
        let tags = &[("highway", "primary"), ("bridge", "yes"), ("layer", "1")];
        let west = way_with(1, tags, &[(10, 40), (50, 40)]);
        let east = way_with(2, tags, &[(50, 40), (90, 40)]);
        let side = way_with(3, &[("highway", "service")], &[(50, 40), (50, 90)]);
        let under_w = way_with(4, &[("highway", "residential")], &[(35, 0), (35, 99)]);
        let under_e = way_with(5, &[("highway", "residential")], &[(65, 0), (65, 99)]);
        let (structures, _) = structures_over(&[west, east, side, under_w, under_e], |_| 0.0);
        assert!(
            *ys(&structures, 1).last().unwrap() > 0,
            "the joint stays up"
        );
    }

    #[test]
    fn a_wide_deck_continued_by_a_short_way_meets_the_road_at_its_end() {
        let tags = &[
            ("highway", "primary"),
            ("bridge", "yes"),
            ("layer", "1"),
            ("lanes", "6"),
        ];
        let deck = way_with(1, tags, &[(10, 40), (60, 40)]);
        let tail = way_with(2, tags, &[(60, 40), (66, 40)]);
        let road = way_with(3, &[("highway", "primary")], &[(66, 40), (99, 40)]);
        let under = way_with(4, &[("highway", "residential")], &[(50, 0), (50, 99)]);
        let (structures, _) = structures_over(&[deck, tail, road, under], |_| 0.0);
        let end = *ys(&structures, 2).last().unwrap();
        // The road climbs to the deck where the deck could not come down gently enough.
        match structures.lookup_ramp(3) {
            Some(ramp) => {
                assert_eq!(ramp.ys().first(), Some(&end));
                assert!(ramp.ys().contains(&0), "{:?}", ramp.ys());
                assert_no_jumps(ramp.ys());
            }
            None => assert_eq!(end, 0),
        }
        let mut profile = ys(&structures, 1);
        profile.extend(ys(&structures, 2));
        assert_no_jumps(&profile);
    }

    #[test]
    fn a_short_ramp_falls_no_more_than_a_block_a_cell() {
        // Long enough to rise higher than the ramp can fall.
        let bridge = way_with(
            1,
            &[("highway", "footway"), ("bridge", "yes"), ("layer", "2")],
            &[(40, 40), (98, 40)],
        );
        let ramp = way_with(
            2,
            &[("highway", "footway"), ("layer", "1")],
            &[(36, 40), (40, 40)],
        );
        let path = way_with(3, &[("highway", "footway")], &[(0, 40), (36, 40)]);
        let (structures, _) = structures_over(&[bridge, ramp, path], |_| 0.0);
        let ramp = structures
            .lookup_ramp(2)
            .expect("tagged ramp")
            .ys()
            .to_vec();
        assert_eq!(ramp.first(), Some(&0), "{ramp:?}");
        assert_no_jumps(&ramp);
        let deck = ys(&structures, 1);
        assert_eq!(ramp.last(), deck.first());
        assert!(
            *deck.iter().max().unwrap() > *ramp.last().unwrap(),
            "{deck:?}"
        );
        assert_no_jumps(&deck);
    }

    #[test]
    fn a_ramp_at_a_fork_starts_at_the_drawn_deck() {
        let narrow = way_with(
            1,
            &[
                ("highway", "primary"),
                ("bridge", "yes"),
                ("layer", "1"),
                ("lanes", "1"),
            ],
            &[(20, 42), (55, 42), (60, 40)],
        );
        let wide = way_with(
            2,
            &[
                ("highway", "primary"),
                ("bridge", "yes"),
                ("layer", "1"),
                ("lanes", "6"),
            ],
            &[(10, 40), (60, 40)],
        );
        let ramp = way_with(
            3,
            &[("highway", "primary"), ("layer", "1")],
            &[(60, 40), (63, 40)],
        );
        let road = way_with(4, &[("highway", "primary")], &[(63, 40), (99, 40)]);
        let under = way_with(5, &[("highway", "residential")], &[(40, 0), (40, 99)]);
        let (structures, _) = structures_over(&[narrow, wide, ramp, road, under], |_| 0.0);
        if let Some(ramp) = structures.lookup_ramp(3) {
            let ramp = ramp.ys().to_vec();
            assert_eq!(ramp.first(), ys(&structures, 2).last(), "{ramp:?}");
            assert_no_jumps(&ramp);
        }
    }

    #[test]
    fn a_path_off_a_road_fork_does_not_land_it() {
        let tags = &[("highway", "primary"), ("bridge", "yes"), ("layer", "1")];
        for path in ["footway", "construction"] {
            let south = way_with(1, tags, &[(50, 20), (50, 80)]);
            let east = way_with(2, tags, &[(50, 20), (80, 70)]);
            let walk = way_with(3, &[("highway", path)], &[(50, 0), (50, 20)]);
            let under = way_with(4, &[("highway", "residential")], &[(0, 30), (99, 30)]);
            let (structures, _) = structures_over(&[south, east, walk, under], |_| 0.0);
            assert!(ys(&structures, 1)[0] > 0, "{path} lands the fork");
        }
    }

    #[test]
    fn landings_a_cell_or_two_apart_ease_down_as_one() {
        // A raised deck held at its end and, two cells in, by a carriageway landing beside it.
        let cells = vec![(0..40).map(|x| (x, 0)).collect::<Vec<_>>()];
        let mut ys = vec![vec![6; 40]];
        let needs = vec![vec![0; 40]];
        let holds = [
            DeckHold {
                member: 0,
                cell: 0,
                y: 0,
            },
            DeckHold {
                member: 0,
                cell: 2,
                y: 0,
            },
        ];
        settle_deck(&mut ys, &cells, &needs, &[true], &holds);
        let profile = &ys[0];
        assert!(profile[8] <= 3, "a ramp, not a stair: {profile:?}");
        assert_no_jumps(profile);
    }

    #[test]
    fn decks_fan_out_from_a_road_only_away_from_it() {
        let deg = |a: f32| (a.to_radians().cos(), a.to_radians().sin());
        // Decks to the south and south east, the road north: an end.
        assert!(leaves_outside(&[deg(90.0), deg(40.0)], &[deg(260.0)]));
        // An L corner with the road leaving its outer side.
        assert!(leaves_outside(&[deg(90.0), deg(180.0)], &[deg(0.0)]));
        // A deck running on through the node, with a road off its side.
        assert!(!leaves_outside(&[deg(0.0), deg(180.0)], &[deg(90.0)]));
        // A road leaving between the decks runs under them.
        assert!(!leaves_outside(&[deg(0.0), deg(100.0)], &[deg(50.0)]));
    }

    #[test]
    fn ring_of_bridge_ways_stays_grounded() {
        let tags = &[("highway", "footway"), ("bridge", "yes"), ("layer", "1")];
        let a = way_with(1, tags, &[(20, 20), (60, 20), (60, 60)]);
        let b = way_with(2, tags, &[(60, 60), (20, 60), (20, 20)]);
        let (structures, _) = structures_over(&[a, b], |_| 0.0);
        assert!(ys(&structures, 1).iter().all(|&y| y == 0));
    }

    #[test]
    fn rail_viaduct_blocks_road_piers_above_it() {
        let rail = way_with(
            1,
            &[("railway", "rail"), ("bridge", "yes"), ("layer", "1")],
            &[(10, 40), (70, 40)],
        );
        let road = way_with(
            2,
            &[
                ("highway", "residential"),
                ("bridge", "yes"),
                ("layer", "2"),
            ],
            &[(40, 10), (40, 70)],
        );
        let (structures, surface) = structures_over(&[rail, road], |_| 0.0);
        let Some(RailDeck::Own(deck)) = structures.rail_deck(1) else {
            panic!("rail viaduct has its own deck");
        };
        let rail_y = deck.ys[30];
        assert!(surface.support_blocked(40, 40, rail_y + STACKED_DECK_HEADROOM));
        assert!(!surface.support_blocked(40, 40, rail_y));
    }

    #[test]
    fn tram_on_a_road_bridge_rides_its_deck() {
        let road = way_with(
            1,
            &[("highway", "primary"), ("bridge", "yes"), ("layer", "1")],
            &[(10, 40), (70, 40)],
        );
        let tram = way_with(
            2,
            &[("railway", "tram"), ("bridge", "yes"), ("layer", "1")],
            &[(10, 41), (70, 41)],
        );
        let (structures, _) = structures_over(&[road, tram], |_| 0.0);
        let road_mid = ys(&structures, 1)[30];
        match structures.rail_deck(2) {
            Some(RailDeck::Carried(rail)) => assert_eq!(rail[30], road_mid),
            _ => panic!("tram should ride the road deck"),
        }
    }

    #[test]
    fn rail_viaduct_split_into_ways_keeps_one_level() {
        let tags = &[("railway", "rail"), ("bridge", "viaduct")];
        let a = way_with(1, tags, &[(10, 40), (40, 40)]);
        let b = way_with(2, tags, &[(40, 40), (70, 40)]);
        let (structures, _) = structures_over(&[a, b], |x| if x > 50 { 12.0 } else { 0.0 });
        let level = |id| match structures.rail_deck(id) {
            Some(RailDeck::Own(deck)) => deck.ys.iter().copied().max().unwrap_or_default(),
            _ => panic!("rail bridge {id} has its own deck"),
        };
        assert_eq!(level(1), level(2));
        assert!(level(1) >= 12);
    }

    #[test]
    fn decked_gap_between_rail_tracks_blocks_supports_above() {
        let tags = &[("railway", "rail"), ("bridge", "yes")];
        let a = way_with(1, tags, &[(10, 40), (70, 40)]);
        let b = way_with(2, tags, &[(10, 47), (70, 47)]);
        let (structures, surface) = structures_over(&[a, b], |_| 0.0);
        let Some(RailDeck::Own(deck)) = structures.rail_deck(1) else {
            panic!("rail bridge has its own deck");
        };
        let upper = deck.ys[30] + STACKED_DECK_HEADROOM;
        for z in [43, 44] {
            assert!(surface.support_blocked(40, z, upper), "gap column z={z}");
        }
    }

    #[test]
    fn side_by_side_rail_bridges_share_a_level() {
        let tags = &[("railway", "rail"), ("bridge", "yes")];
        let a = way_with(1, tags, &[(10, 40), (70, 40)]);
        let b = way_with(2, tags, &[(10, 46), (45, 46)]);
        let far = way_with(3, tags, &[(10, 70), (45, 70)]);
        let (structures, _) = structures_over(&[a, b, far], |x| if x > 50 { 12.0 } else { 0.0 });
        let level = |id| match structures.rail_deck(id) {
            Some(RailDeck::Own(deck)) => deck.ys.iter().copied().max().unwrap_or_default(),
            _ => panic!("rail bridge {id} has its own deck"),
        };
        assert_eq!(level(1), level(2), "neighbouring tracks line up");
        assert!(level(3) < level(1), "a track further off keeps its own");
    }
}
