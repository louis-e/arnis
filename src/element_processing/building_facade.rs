//! Street and neighbor awareness: a `FacadePlan` classifies each wall
//! segment against the road and footprint bitmaps (street, rear, party wall,
//! open). Computed from precomputed global inputs only, never world reads,
//! so tile-parallel output stays deterministic.

use std::sync::Arc;

use fnv::{FnvHashMap, FnvHashSet};

use crate::bresenham::bresenham_line;
use crate::coordinate_system::cartesian::XZBBox;
use crate::element_processing::buildings::{compute_outward_normal, outward_side};
use crate::element_processing::highways::{highway_block_range, pack_xz};
use crate::element_processing::subprocessor::interior::InteriorUseIndex;
use crate::floodfill_cache::{CoordinateBitmap, FloodFillCache};
use crate::osm_parser::{ProcessedElement, ProcessedWay};

/// Farthest outward distance sampled when testing for a fronting street.
fn street_setback_max(scale: f64) -> i32 {
    ((8.0 * scale).round() as i32).clamp(8, 24)
}

/// How far past the first paving a march keeps looking for a better street: a sidewalk
/// mapped on its own lies between a wall and its road.
const PAVED_REACH: i32 = 12;

/// Highways a building can front: the street grid and pedestrian streets, not motorways,
/// service ways, tracks or paths.
pub(crate) fn fronting_highway(highway: &str) -> bool {
    matches!(
        highway,
        "trunk"
            | "trunk_link"
            | "primary"
            | "primary_link"
            | "secondary"
            | "secondary_link"
            | "tertiary"
            | "tertiary_link"
            | "unclassified"
            | "residential"
            | "living_street"
            | "pedestrian"
            | "road"
            | "busway"
    )
}

/// A way a building fronts: a street, the sidewalk along one, or the edge of a square.
fn fronting_way(highway: &str, tags: &std::collections::HashMap<String, String>) -> bool {
    let area = tags.get("area").is_some_and(|v| v == "yes");
    if area {
        return highway == "pedestrian";
    }
    fronting_highway(highway)
        || (matches!(highway, "footway" | "path" | "cycleway")
            && ["footway", "path", "cycleway"]
                .iter()
                .any(|k| tags.get(*k).is_some_and(|v| v == "sidewalk")))
}

/// What each paved cell can make of the wall facing it: 1 a street front, 2 a service way
/// (driveway, alley, parking aisle), 3 a footway or path. And where driveways end.
pub struct StreetRanks {
    fronts: CoordinateBitmap,
    carriageway: Arc<CoordinateBitmap>,
    /// Dead ends of service ways, packed and sorted.
    drive_ends: Vec<u64>,
}

impl StreetRanks {
    pub fn build(
        elements: &[ProcessedElement],
        xzbbox: &XZBBox,
        scale: f64,
        carriageway: Arc<CoordinateBitmap>,
    ) -> Self {
        let mut fronts = CoordinateBitmap::new(xzbbox);
        let mut ends: FnvHashMap<(i32, i32), (u32, bool)> = FnvHashMap::default();
        for e in elements {
            let ProcessedElement::Way(w) = e else {
                continue;
            };
            let Some(highway) = w.tags.get("highway").map(String::as_str) else {
                continue;
            };
            let square = highway == "pedestrian" && w.tags.get("area").is_some_and(|v| v == "yes");
            let below = w.tags.get("tunnel").is_some_and(|t| t != "no")
                || w.tags.get("indoor").is_some_and(|v| v == "yes")
                || (w.tags.get("area").is_some_and(|v| v == "yes") && !square)
                || w.tags
                    .get("level")
                    .and_then(|l| l.parse::<i32>().ok())
                    .is_some_and(|l| l < 0);
            if below || w.nodes.len() < 2 {
                continue;
            }
            let last = w.nodes.len() - 1;
            for (k, n) in w.nodes.iter().enumerate() {
                let end = ends.entry((n.x, n.z)).or_default();
                end.0 += if k == 0 || k == last { 1 } else { 2 };
                end.1 |= highway == "service" && (k == 0 || k == last);
            }
            if !fronting_way(highway, &w.tags) {
                continue;
            }
            let r = highway_block_range(highway, &w.tags, scale).max(1);
            for pair in w.nodes.windows(2) {
                for (x, _, z) in bresenham_line(pair[0].x, 0, pair[0].z, pair[1].x, 0, pair[1].z) {
                    for dx in -r..=r {
                        for dz in -r..=r {
                            fronts.set(x + dx, z + dz);
                        }
                    }
                }
            }
        }
        let mut drive_ends: Vec<u64> = ends
            .into_iter()
            .filter(|&(_, (n, service_end))| service_end && n == 1)
            .map(|((x, z), _)| pack_xz(x, z))
            .collect();
        drive_ends.sort_unstable();
        Self {
            fronts,
            carriageway,
            drive_ends,
        }
    }

    /// Rank of a paved cell.
    #[inline]
    fn rank(&self, x: i32, z: i32) -> u8 {
        if self.fronts.contains(x, z) {
            1
        } else if self.carriageway.contains(x, z) {
            2
        } else {
            3
        }
    }

    /// Driveway ends within the box.
    fn drive_ends_in(&self, x0: i32, z0: i32, x1: i32, z1: i32) -> Vec<(i32, i32)> {
        let mut out = Vec::new();
        for x in x0..=x1 {
            let from = self.drive_ends.partition_point(|&p| p < pack_xz(x, z0));
            for &p in &self.drive_ends[from..] {
                let (px, pz) = ((p >> 32) as u32 as i32, p as u32 as i32);
                if px != x || pz > z1 {
                    break;
                }
                out.push((px, pz));
            }
        }
        out
    }
}

/// One line per building and facade feature it got, with `ARNIS_FACADE_STATS` set.
pub(crate) fn facade_stat(kind: &str, id: u64) {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    if *ON.get_or_init(|| std::env::var_os("ARNIS_FACADE_STATS").is_some()) {
        eprintln!("FACADESTAT {kind} {id}");
    }
}

/// Fraction of a segment's columns that must touch a neighbor footprint for
/// the whole segment to classify as a party wall.
const PARTY_SEGMENT_MIN_FRACTION: f32 = 0.5;

/// Buildings smaller than this keep an empty plan (huts, sheds).
pub const MIN_FACADE_FOOTPRINT: usize = 12;

/// Minimum length for both legs of a street corner.
fn corner_min_seg_len(scale: f64) -> i32 {
    ((6.0 * scale) as i32).max(6)
}

/// Where a wall column falls in the window layout of its straight wall run.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum BaySlot {
    /// No layout was planned for this column (setback tiers, tests): the
    /// building's world-aligned lattice decides.
    Lattice,
    /// The solid pier a wall run starts or ends on.
    End,
    /// Solid wall between two windows.
    Pier,
    /// Column `k` of a window `width` columns wide, the `bay`-th along the run.
    Window { k: i32, width: i32, bay: i32 },
}

impl BaySlot {
    #[inline]
    pub fn is_window(self) -> bool {
        matches!(self, BaySlot::Window { .. })
    }

    /// A window two columns wide or more.
    #[inline]
    pub fn is_wide_window(self) -> bool {
        matches!(self, BaySlot::Window { width, .. } if width >= 2)
    }
}

/// Per-column wall context.
#[derive(Copy, Clone)]
pub struct ColumnFacade {
    /// Along-wall ordinate, so the window rhythm holds at any wall angle.
    /// Segment walks must set this; the default only suits tests.
    pub wall_u: i32,
    pub party: bool,
    /// Height up to which the party neighbour covers the wall; above it the wall is in view.
    pub party_top: i32,
    pub street: bool,
    /// Within one block of where this wall run meets the next one.
    ///
    /// A glass tower with glass carried straight around its corners reads as a
    /// box of panes; a real one almost always turns the corner on a pier. The
    /// window patterns use this to put the wall block there instead.
    pub corner: bool,
    /// Upper-floor window layout at this column.
    pub slot: BaySlot,
    /// Shopfront or lobby layout at this column, for the ground floor.
    pub shop: BaySlot,
    /// Past the street dress: a rear wall, or a side beyond its first bay.
    pub plain: bool,
    /// A slab's stair, lit by landing windows half a storey up.
    pub stair: bool,
}

impl ColumnFacade {
    /// Whether the party neighbour covers this column at row `h`, rounded up to whole storeys of
    /// `cycle` rows from `start` so no window is cut short.
    #[inline]
    pub fn party_at(self, h: i32, start: i32, cycle: i32) -> bool {
        if !self.party || self.party_top == i32::MAX {
            return self.party;
        }
        let cycle = cycle.max(1);
        let storeys = (self.party_top - start + cycle).div_euclid(cycle).max(0);
        h <= start + storeys * cycle
    }

    /// A party column covered all the way up, which never takes a window.
    #[inline]
    pub fn party_throughout(self) -> bool {
        self.party && self.party_top == i32::MAX
    }
}

impl Default for ColumnFacade {
    fn default() -> Self {
        Self {
            wall_u: 0,
            party: false,
            party_top: i32::MAX,
            street: true,
            corner: false,
            slot: BaySlot::Lattice,
            shop: BaySlot::Lattice,
            plain: false,
            stair: false,
        }
    }
}

/// Shared read-only context handed to the building generator.
pub struct BuildingContext<'a> {
    pub flood_fill_cache: &'a FloodFillCache,
    pub building_passages: &'a CoordinateBitmap,
    /// Of the passages, those of track, and what it does in each building.
    pub rail_passages: &'a crate::element_processing::railways::RailPassages,
    pub road_mask: &'a CoordinateBitmap,
    pub building_footprints: &'a CoordinateBitmap,
    /// group_seed -> sorted member way ids; only groups with >= 2 members.
    pub group_members: &'a FnvHashMap<u64, Vec<u64>>,
    /// building:part relation id -> the shared style seed of its building.
    pub relation_part_groups: &'a crate::osm_parser::RelationPartGroups,
    /// Untagged buildings and the wall height of the tagged ones they share a wall with.
    pub neighbour_heights: &'a crate::element_processing::buildings::NeighbourHeights,
    /// Wall tops of mapped neighbours, so a party wall above a lower one can open up.
    pub party_tops: &'a crate::element_processing::buildings::PartyTops,
    /// Which walls of attached buildings step in under the eave.
    pub inset_plan: &'a crate::element_processing::buildings::InsetPlan,
    /// Tenants and surrounding areas per building, for interiors.
    pub interior_uses: &'a InteriorUseIndex,
    /// Which paving makes a street front; without, every road and path does.
    pub streets: Option<&'a StreetRanks>,
    /// Eras of the dated buildings around, for the undated ones.
    pub eras: Option<&'a crate::element_processing::building_eras::EraIndex>,
}

#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub enum FacadeClass {
    /// Faces a rendered road/path surface within the setback distance.
    Street,
    /// No street on this side while another side has one.
    Rear,
    /// Attached to a neighboring building (terraced row, sloppy overlap).
    Party,
    /// Free-standing side with no street anywhere (rural default).
    Open,
}

/// Classification of one wall segment (nodes\[i\] → nodes\[i+1\]).
pub struct SegmentFacade {
    pub class: FacadeClass,
    /// Minimum sampled outward distance to a road surface, if any.
    pub road_dist: Option<i32>,
    /// Axis-snapped outward normal.
    pub normal: (i32, i32),
    /// Step direction along the segment.
    pub tangent: (i32, i32),
    /// Chebyshev length of the segment.
    pub len: i32,
    /// Best street the wall faces: 1 a street, 2 a service way, 3 a path, 0 none.
    pub rank: u8,
    /// A rear wall turning a visible corner off a street wall, at its start and end node.
    pub side: [bool; 2],
}

/// Marks the rear walls that turn a convex corner off a street wall.
fn mark_sides(
    element: &ProcessedWay,
    segments: &mut [Option<SegmentFacade>],
    own_cells: &FnvHashSet<(i32, i32)>,
    ctx: &BuildingContext<'_>,
    inset: i32,
) {
    let n = segments.len();
    let closed = match (element.nodes.first(), element.nodes.last()) {
        (Some(a), Some(b)) => a.x == b.x && a.z == b.z,
        _ => false,
    };
    let street = |k: usize| {
        segments[k]
            .as_ref()
            .filter(|s| s.class == FacadeClass::Street)
            .map(|s| s.normal)
    };
    let mut marks = vec![[false; 2]; n];
    for (i, mark) in marks.iter_mut().enumerate() {
        let Some(seg) = segments[i]
            .as_ref()
            .filter(|s| s.class == FacadeClass::Rear)
        else {
            continue;
        };
        let before = if i > 0 {
            Some(i - 1)
        } else {
            closed.then(|| n - 1)
        };
        let after = if i + 1 < n {
            Some(i + 1)
        } else {
            closed.then_some(0)
        };
        for (end, other, node) in [(0, before, i), (1, after, i + 1)] {
            let Some(normal) = other.and_then(street) else {
                continue;
            };
            let Some(v) = element.nodes.get(node) else {
                continue;
            };
            if normal == seg.normal {
                continue;
            }
            let dx = v.x + (normal.0 + seg.normal.0) * (1 + inset);
            let dz = v.z + (normal.1 + seg.normal.1) * (1 + inset);
            mark[end] = !own_cells.contains(&(dx, dz)) && !ctx.building_footprints.contains(dx, dz);
        }
    }
    for (seg, mark) in segments.iter_mut().zip(marks) {
        if let Some(seg) = seg {
            seg.side = mark;
        }
    }
}

/// A street corner: two consecutive perpendicular street-facing segments.
pub struct CornerPlan {
    pub vertex: (i32, i32),
    pub seg_a: usize,
    pub seg_b: usize,
}

/// Where a facade sign belongs. Only the building generator knows the wall base, the floor
/// grammar and where the entrance ended up.
#[derive(Copy, Clone, Debug)]
pub struct FacadeAnchor {
    /// Entrance column if there is one, else the middle of the street-facing wall.
    pub x: i32,
    pub z: i32,
    /// Axis-snapped outward normal of that wall.
    pub normal: (i32, i32),
    /// Fascia band, clear of the storefront glazing, awning and entrance canopy.
    pub fascia_y: i32,
    /// Absolute Y for a house-number plate, beside the door at door height.
    pub number_y: i32,
    /// Door column, if the building has an entrance on this wall.
    pub door: Option<(i32, i32)>,
}

/// Per-building facade classification, computed once before wall placement.
pub struct FacadePlan {
    /// Aligned with node pairs: segments\[i\] covers nodes\[i\]..nodes\[i+1\].
    /// None for degenerate segments (zero normal).
    pub segments: Vec<Option<SegmentFacade>>,
    /// Party columns and how high the neighbour covers each.
    party_columns: FnvHashMap<(i32, i32), i32>,
    street_columns: FnvHashSet<(i32, i32)>,
    /// Keep-clear columns, filled by the entrance planner.
    pub door_columns: FnvHashSet<(i32, i32)>,
    /// Street segment closest to a road (tie-break: longer, then first).
    pub front_segment: Option<usize>,
    pub corner: Option<CornerPlan>,
    pub has_any_street: bool,
    /// The wall a terraced roof turns its ridge along: the nearest way of any kind.
    pub ridge_front: Option<usize>,
    /// Columns past the street dress: rear walls and sides beyond their first bay.
    pub plain_columns: FnvHashSet<(i32, i32)>,
    /// Stair columns of a block of flats and the door row they climb from.
    pub stair_columns: FnvHashSet<(i32, i32)>,
}

impl FacadePlan {
    pub fn empty() -> Self {
        Self {
            segments: Vec::new(),
            party_columns: FnvHashMap::default(),
            street_columns: FnvHashSet::default(),
            door_columns: FnvHashSet::default(),
            front_segment: None,
            corner: None,
            has_any_street: false,
            ridge_front: None,
            plain_columns: FnvHashSet::default(),
            stair_columns: FnvHashSet::default(),
        }
    }

    #[inline]
    pub fn is_plain(&self, x: i32, z: i32) -> bool {
        !self.plain_columns.is_empty() && self.plain_columns.contains(&(x, z))
    }

    #[inline]
    pub fn is_stair(&self, x: i32, z: i32) -> bool {
        !self.stair_columns.is_empty() && self.stair_columns.contains(&(x, z))
    }

    /// A house with no street near takes the wall a driveway ends at as its front.
    pub fn take_driveway_front(&mut self, element: &ProcessedWay, ctx: &BuildingContext<'_>) {
        let Some(streets) = ctx.streets else {
            return;
        };
        if self.segments.is_empty()
            || self.segments.iter().flatten().any(|s| {
                s.class == FacadeClass::Party || (s.class == FacadeClass::Street && s.rank == 1)
            })
        {
            return;
        }
        const REACH: i32 = 3;
        let (mut x0, mut z0, mut x1, mut z1) = (i32::MAX, i32::MAX, i32::MIN, i32::MIN);
        for n in &element.nodes {
            (x0, z0, x1, z1) = (x0.min(n.x), z0.min(n.z), x1.max(n.x), z1.max(n.z));
        }
        let mut best: Option<(i32, usize)> = None;
        for (px, pz) in streets.drive_ends_in(x0 - REACH, z0 - REACH, x1 + REACH, z1 + REACH) {
            for (i, seg) in self.segments.iter().enumerate() {
                let (Some(seg), Some(a), Some(b)) =
                    (seg, element.nodes.get(i), element.nodes.get(i + 1))
                else {
                    continue;
                };
                // In front of the wall, within reach of it and between its ends.
                let out = (px - a.x) * seg.normal.0 + (pz - a.z) * seg.normal.1;
                let (tx, tz) = (b.x - a.x, b.z - a.z);
                let along = (px - a.x) * tx + (pz - a.z) * tz;
                if !(1..=REACH).contains(&out) || along < 0 || along > tx * tx + tz * tz {
                    continue;
                }
                if best.is_none_or(|(d, _)| out < d) {
                    best = Some((out, i));
                }
            }
        }
        let Some((d, i)) = best else {
            return;
        };
        if let Some(seg) = self.segments[i].as_mut() {
            seg.class = FacadeClass::Street;
            seg.rank = 2;
            seg.road_dist = Some(d);
            seg.side = [false; 2];
        }
        for seg in self.segments.iter_mut().flatten() {
            if seg.class == FacadeClass::Open {
                seg.class = FacadeClass::Rear;
            }
        }
        self.front_segment = Some(i);
        self.has_any_street = true;
        let (a, b) = (&element.nodes[i], &element.nodes[i + 1]);
        self.street_columns.extend(
            bresenham_line(a.x, 0, a.z, b.x, 0, b.z)
                .into_iter()
                .map(|(x, _, z)| (x, z)),
        );
    }

    #[inline]
    pub fn is_party(&self, x: i32, z: i32) -> bool {
        !self.party_columns.is_empty() && self.party_columns.contains_key(&(x, z))
    }

    /// How high the neighbour covers a party column; `i32::MAX` where unknown or kept blank.
    #[inline]
    pub fn party_top(&self, x: i32, z: i32) -> i32 {
        self.party_columns.get(&(x, z)).copied().unwrap_or(i32::MAX)
    }

    #[inline]
    pub fn is_street(&self, x: i32, z: i32) -> bool {
        self.street_columns.contains(&(x, z))
    }

    #[inline]
    pub fn is_door(&self, x: i32, z: i32) -> bool {
        !self.door_columns.is_empty() && self.door_columns.contains(&(x, z))
    }

    pub fn mark_door_column(&mut self, x: i32, z: i32) {
        self.door_columns.insert((x, z));
    }
}

/// Classifies every wall segment. `own_cells` must include the building's
/// own cells plus its part group mates.
pub fn compute_facade_plan(
    element: &ProcessedWay,
    ctx: &BuildingContext<'_>,
    scale: f64,
    own_cells: &FnvHashSet<(i32, i32)>,
) -> FacadePlan {
    compute_stepped_facade_plan(element, ctx, scale, own_cells, 0)
}

/// `compute_facade_plan` for walls stepped `inset` blocks in from the
/// outline under an eave: they reach the streets and turn the corners the
/// outline's walls would, so a shopfront or a corner entrance stays.
pub fn compute_stepped_facade_plan(
    element: &ProcessedWay,
    ctx: &BuildingContext<'_>,
    scale: f64,
    own_cells: &FnvHashSet<(i32, i32)>,
    inset: i32,
) -> FacadePlan {
    if element.nodes.len() < 3 {
        return FacadePlan::empty();
    }
    let outward = outward_side(&element.nodes);
    let setback_max = street_setback_max(scale) + inset;

    let mut segments: Vec<Option<SegmentFacade>> = Vec::new();
    let mut party_columns: FnvHashMap<(i32, i32), i32> = FnvHashMap::default();
    // Whether this building opens the wall it shows above a lower neighbour.
    let opens_above = {
        let roll =
            (element.id.wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 40) as f64 / (1u64 << 24) as f64;
        roll < ctx.party_tops.window_share
    };
    let mut segment_columns: Vec<Vec<(i32, i32)>> = Vec::new();

    let mut previous_node: Option<(i32, i32)> = None;
    for node in &element.nodes {
        let (x2, z2) = (node.x, node.z);
        if let Some((x1, z1)) = previous_node {
            let (nx, nz) = compute_outward_normal(x1, z1, x2, z2, outward);
            if nx == 0 && nz == 0 {
                segments.push(None);
                segment_columns.push(Vec::new());
                previous_node = Some((x2, z2));
                continue;
            }
            let tangent = ((x2 - x1).signum(), (z2 - z1).signum());
            let len = (x2 - x1).abs().max((z2 - z1).abs());
            let points: Vec<(i32, i32)> = bresenham_line(x1, 0, z1, x2, 0, z2)
                .into_iter()
                .map(|(x, _, z)| (x, z))
                .collect();

            // Party detection: outward cells at depth 1-2 belonging to a
            // foreign footprint.
            let mut party_cols = 0usize;
            for &(bx, bz) in &points {
                let neighbours: Vec<(i32, i32)> = (1..=2)
                    .map(|d| (bx + nx * d, bz + nz * d))
                    .filter(|c| {
                        ctx.building_footprints.contains(c.0, c.1) && !own_cells.contains(c)
                    })
                    .collect();
                if !neighbours.is_empty() {
                    let top = if opens_above {
                        neighbours
                            .iter()
                            .map(|c| {
                                ctx.party_tops
                                    .top_at(c.0, c.1, element.id)
                                    .unwrap_or(i32::MAX)
                            })
                            .max()
                            .unwrap_or(i32::MAX)
                    } else {
                        i32::MAX
                    };
                    // A corner column takes the higher of its two walls' neighbours.
                    party_columns
                        .entry((bx, bz))
                        .and_modify(|t: &mut i32| *t = (*t).max(top))
                        .or_insert(top);
                    party_cols += 1;
                }
            }
            let party_fraction = if points.is_empty() {
                0.0
            } else {
                party_cols as f32 / points.len() as f32
            };

            // Street detection: march outward from sample points along the
            // segment; a majority of samples must reach road surface. Past the
            // first paving the march goes on over paving for a better street.
            let sample_idx: Vec<usize> = if points.len() > 24 {
                (0..points.len()).step_by(8).collect()
            } else {
                let n = points.len();
                let mut v = vec![n / 4, n / 2, (3 * n) / 4];
                v.dedup();
                v
            };
            // Samples reaching a street of each rank or better, 1 to 3.
            let mut hits = [0usize; 4];
            let mut min_dist: Option<i32> = None;
            for &i in &sample_idx {
                let (bx, bz) = points[i.min(points.len().saturating_sub(1))];
                let mut best = 4u8;
                let mut first: Option<i32> = None;
                let mut gap = 0;
                for d in 1..=setback_max + PAVED_REACH {
                    let (px, pz) = (bx + nx * d, bz + nz * d);
                    if ctx.road_mask.contains(px, pz) {
                        if first.is_none() {
                            if d > setback_max {
                                break;
                            }
                            first = Some(d);
                        }
                        gap = 0;
                        best = best.min(ctx.streets.map_or(1, |s| s.rank(px, pz)));
                        if best == 1 {
                            break;
                        }
                    } else if ctx.building_footprints.contains(px, pz)
                        && !own_cells.contains(&(px, pz))
                    {
                        // A neighbour in the way means the road behind it belongs
                        // to that building, not to this wall.
                        break;
                    } else if first.is_some() {
                        gap += 1;
                        if gap > 2 {
                            break;
                        }
                    } else if d >= setback_max {
                        break;
                    }
                }
                if let Some(d) = first {
                    min_dist = Some(min_dist.map_or(d, |m: i32| m.min(d)));
                    for (r, h) in hits.iter_mut().enumerate().skip(1) {
                        if usize::from(best) <= r {
                            *h += 1;
                        }
                    }
                }
            }
            let needed = if len < 6 {
                1
            } else {
                sample_idx.len().div_ceil(2)
            };
            let rank = (1..=3u8)
                .find(|&r| hits[usize::from(r)] >= needed)
                .filter(|_| min_dist.is_some());

            let class = if party_fraction >= PARTY_SEGMENT_MIN_FRACTION {
                // Party beats street: a road behind the attached neighbor
                // must not open a storefront into a shared wall.
                FacadeClass::Party
            } else {
                FacadeClass::Open // placeholder; ranked below
            };

            segments.push(Some(SegmentFacade {
                class,
                road_dist: rank.and(min_dist),
                normal: (nx, nz),
                tangent,
                len,
                rank: rank.unwrap_or(0),
                side: [false; 2],
            }));
            segment_columns.push(points);
        }
        previous_node = Some((x2, z2));
    }

    // The walls on the best street the building has are its fronts: a service way only
    // where no street comes near, a footway or lane only where neither does.
    let best_rank = segments
        .iter()
        .flatten()
        .filter(|s| s.class != FacadeClass::Party && s.rank > 0)
        .map(|s| s.rank)
        .min();
    // The roof keeps to the nearest way of any kind, as the front was before the ranking.
    let ridge_front = segments
        .iter()
        .enumerate()
        .filter_map(|(i, s)| {
            let s = s
                .as_ref()
                .filter(|s| s.class != FacadeClass::Party && s.rank > 0)?;
            Some((i, s.road_dist?, s.len))
        })
        .min_by(|a, b| a.1.cmp(&b.1).then(b.2.cmp(&a.2)))
        .map(|(i, _, _)| i);
    for seg in segments.iter_mut().flatten() {
        if seg.class != FacadeClass::Party && best_rank.is_some_and(|r| seg.rank == r) {
            seg.class = FacadeClass::Street;
        } else if seg.class == FacadeClass::Open {
            seg.road_dist = None;
        }
    }
    let has_any_street = best_rank.is_some();

    // Non-street, non-party sides read as Rear once any street exists.
    if has_any_street {
        for seg in segments.iter_mut().flatten() {
            if seg.class == FacadeClass::Open {
                seg.class = FacadeClass::Rear;
            }
        }
        mark_sides(element, &mut segments, own_cells, ctx, inset);
    }

    // Street columns: bresenham columns of street segments, minus party cells.
    let mut street_columns: FnvHashSet<(i32, i32)> = FnvHashSet::default();
    for (seg, cols) in segments.iter().zip(&segment_columns) {
        if seg.as_ref().is_some_and(|s| s.class == FacadeClass::Street) {
            street_columns.extend(cols.iter().filter(|c| !party_columns.contains_key(*c)));
        }
    }

    // Front segment: street side closest to the road, longer wins ties.
    let mut front_segment: Option<usize> = None;
    for (i, seg) in segments.iter().enumerate() {
        let Some(s) = seg else { continue };
        if s.class != FacadeClass::Street {
            continue;
        }
        let better = match front_segment.and_then(|j| segments[j].as_ref()) {
            None => true,
            Some(best) => match (s.road_dist, best.road_dist) {
                (Some(a), Some(b)) => a < b || (a == b && s.len > best.len),
                (Some(_), None) => true,
                _ => false,
            },
        };
        if better {
            front_segment = Some(i);
        }
    }

    let corner = detect_street_corner(element, &segments, own_cells, ctx, scale, inset);

    FacadePlan {
        segments,
        party_columns,
        street_columns,
        door_columns: FnvHashSet::default(),
        front_segment,
        corner,
        has_any_street,
        ridge_front,
        plain_columns: FnvHashSet::default(),
        stair_columns: FnvHashSet::default(),
    }
}

/// Two consecutive street segments with perpendicular normals and a convex
/// shared vertex make an urban corner.
fn detect_street_corner(
    element: &ProcessedWay,
    segments: &[Option<SegmentFacade>],
    own_cells: &FnvHashSet<(i32, i32)>,
    ctx: &BuildingContext<'_>,
    scale: f64,
    inset: i32,
) -> Option<CornerPlan> {
    let min_len = corner_min_seg_len(scale) - 2 * inset;
    // The wrap pair (last segment -> first) only exists on closed rings.
    let closed = match (element.nodes.first(), element.nodes.last()) {
        (Some(a), Some(b)) => a.x == b.x && a.z == b.z,
        _ => false,
    };
    let mut best: Option<(i32, CornerPlan)> = None;
    for i in 0..segments.len() {
        let j = (i + 1) % segments.len();
        if j < i && !closed {
            continue;
        }
        let (Some(a), Some(b)) = (&segments[i], &segments[j]) else {
            continue;
        };
        if a.class != FacadeClass::Street || b.class != FacadeClass::Street {
            continue;
        }
        if a.len < min_len || b.len < min_len {
            continue;
        }
        // Perpendicular, distinct normals.
        if a.normal.0 * b.normal.0 + a.normal.1 * b.normal.1 != 0 {
            continue;
        }
        // Shared vertex is nodes[j] (end of segment i).
        let vertex_node = element.nodes.get(j)?;
        let (vx, vz) = (vertex_node.x, vertex_node.z);
        // Convexity: the diagonal outward cell is outside the building, past
        // the eave strip of stepped walls.
        let dx = vx + (a.normal.0 + b.normal.0) * (1 + inset);
        let dz = vz + (a.normal.1 + b.normal.1) * (1 + inset);
        if own_cells.contains(&(dx, dz)) || ctx.building_footprints.contains(dx, dz) {
            continue;
        }
        let score = a.road_dist.unwrap_or(i32::MAX / 2) + b.road_dist.unwrap_or(i32::MAX / 2);
        if best.as_ref().is_none_or(|(s, _)| score < *s) {
            best = Some((
                score,
                CornerPlan {
                    vertex: (vx, vz),
                    seg_a: i,
                    seg_b: j,
                },
            ));
        }
    }
    best.map(|(_, plan)| plan)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::coordinate_system::cartesian::XZBBox;
    use crate::element_processing::building_test_support::{
        bitmap_with_rect, rect_way, test_editor,
    };
    use crate::floodfill_cache::FloodFillCache;

    fn own_cells_rect(x0: i32, z0: i32, x1: i32, z1: i32) -> FnvHashSet<(i32, i32)> {
        let mut set = FnvHashSet::default();
        for x in x0..=x1 {
            for z in z0..=z1 {
                set.insert((x, z));
            }
        }
        set
    }

    struct Fixtures {
        cache: FloodFillCache,
        passages: CoordinateBitmap,
        groups: FnvHashMap<u64, Vec<u64>>,
        relation_parts: crate::osm_parser::RelationPartGroups,
    }

    impl Fixtures {
        fn new() -> Self {
            Self {
                cache: FloodFillCache::new(),
                passages: CoordinateBitmap::new_empty(),
                groups: FnvHashMap::default(),
                relation_parts: Default::default(),
            }
        }
        fn ctx<'a>(
            &'a self,
            road: &'a CoordinateBitmap,
            footprints: &'a CoordinateBitmap,
        ) -> BuildingContext<'a> {
            BuildingContext {
                flood_fill_cache: &self.cache,
                building_passages: &self.passages,
                rail_passages: crate::element_processing::railways::RailPassages::none(),
                road_mask: road,
                building_footprints: footprints,
                group_members: &self.groups,
                relation_part_groups: &self.relation_parts,
                neighbour_heights: crate::element_processing::buildings::no_neighbour_heights(),
                party_tops: crate::element_processing::buildings::no_party_tops(),
                inset_plan: crate::element_processing::buildings::no_inset_plan(),
                interior_uses: InteriorUseIndex::empty(),
                streets: None,
                eras: None,
            }
        }
    }

    // rect_way segments: 0 = north (z0), 1 = east (x1), 2 = south (z1), 3 = west (x0)
    fn seg_class(plan: &FacadePlan, i: usize) -> FacadeClass {
        plan.segments[i].as_ref().unwrap().class
    }

    /// Ranks with a street in `fronts`, a service way in `service` and driveway ends.
    fn ranks(
        xz: &XZBBox,
        fronts: &[(i32, i32, i32, i32)],
        service: &[(i32, i32, i32, i32)],
        ends: &[(i32, i32)],
    ) -> StreetRanks {
        let mut f = CoordinateBitmap::new(xz);
        let mut c = CoordinateBitmap::new(xz);
        for &(x0, z0, x1, z1) in fronts {
            for x in x0..=x1 {
                for z in z0..=z1 {
                    f.set(x, z);
                    c.set(x, z);
                }
            }
        }
        for &(x0, z0, x1, z1) in service {
            for x in x0..=x1 {
                for z in z0..=z1 {
                    c.set(x, z);
                }
            }
        }
        let mut drive_ends: Vec<u64> = ends.iter().map(|&(x, z)| pack_xz(x, z)).collect();
        drive_ends.sort_unstable();
        StreetRanks {
            fronts: f,
            carriageway: Arc::new(c),
            drive_ends,
        }
    }

    #[test]
    fn a_sidewalk_or_square_fronts_and_a_plain_footway_does_not() {
        let tags = |kv: &[(&str, &str)]| -> std::collections::HashMap<String, String> {
            kv.iter()
                .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
                .collect()
        };
        assert!(fronting_way("footway", &tags(&[("footway", "sidewalk")])));
        assert!(fronting_way("pedestrian", &tags(&[("area", "yes")])));
        assert!(fronting_way("residential", &tags(&[])));
        assert!(!fronting_way("footway", &tags(&[])));
        assert!(!fronting_way("footway", &tags(&[("footway", "crossing")])));
        assert!(!fronting_way("service", &tags(&[("service", "alley")])));
        assert!(!fronting_way("footway", &tags(&[("area", "yes")])));
    }

    #[test]
    fn a_footway_or_alley_behind_is_no_street_front() {
        let xz = XZBBox::rect_from_xz_lengths(60.0, 60.0).unwrap();
        // A street north, an alley south, a footway east.
        let mut road = bitmap_with_rect(&xz, 0, 12, 59, 14);
        for x in 0..=59 {
            for z in 36..=37 {
                road.set(x, z);
            }
        }
        for z in 0..=59 {
            road.set(44, z);
        }
        let ranks = ranks(&xz, &[(0, 12, 59, 14)], &[(0, 36, 59, 37)], &[]);
        let footprints = CoordinateBitmap::new(&xz);
        let fx = Fixtures::new();
        let way = rect_way(7, 20, 20, 40, 32, &[("building", "retail")]);
        let own = own_cells_rect(20, 20, 40, 32);
        let mut ctx = fx.ctx(&road, &footprints);
        ctx.streets = Some(&ranks);
        let plan = compute_facade_plan(&way, &ctx, 1.0, &own);
        assert_eq!(seg_class(&plan, 0), FacadeClass::Street);
        assert_eq!(seg_class(&plan, 1), FacadeClass::Rear);
        assert_eq!(seg_class(&plan, 2), FacadeClass::Rear);
        assert!(!plan.is_street(30, 32));
        assert!(!plan.is_street(40, 26));
        // The east and west walls turn the street corner.
        assert_eq!(plan.segments[1].as_ref().unwrap().side, [true, false]);
        assert_eq!(plan.segments[3].as_ref().unwrap().side, [false, true]);
        assert_eq!(plan.segments[2].as_ref().unwrap().side, [false, false]);

        // With nothing but the footway near, it fronts that lane, though not as a shop street.
        let path_only = bitmap_with_rect(&xz, 44, 0, 44, 59);
        let mut ctx = fx.ctx(&path_only, &footprints);
        ctx.streets = Some(&ranks);
        let plan = compute_facade_plan(&way, &ctx, 1.0, &own);
        assert_eq!(seg_class(&plan, 1), FacadeClass::Street);
        // Without ranks the footway is a street, as before.
        let plan = compute_facade_plan(&way, &fx.ctx(&path_only, &footprints), 1.0, &own);
        assert_eq!(seg_class(&plan, 1), FacadeClass::Street);
    }

    #[test]
    fn a_service_way_fronts_where_no_street_does_and_a_sidewalk_is_crossed() {
        let xz = XZBBox::rect_from_xz_lengths(60.0, 60.0).unwrap();
        let service = bitmap_with_rect(&xz, 0, 36, 59, 37);
        let ranks_service = ranks(&xz, &[], &[(0, 36, 59, 37)], &[]);
        let footprints = CoordinateBitmap::new(&xz);
        let fx = Fixtures::new();
        let way = rect_way(7, 20, 20, 40, 32, &[("building", "industrial")]);
        let own = own_cells_rect(20, 20, 40, 32);
        let mut ctx = fx.ctx(&service, &footprints);
        ctx.streets = Some(&ranks_service);
        let plan = compute_facade_plan(&way, &ctx, 1.0, &own);
        assert_eq!(seg_class(&plan, 2), FacadeClass::Street);

        // A sidewalk two blocks out, the street seven blocks past it, paved between.
        let paved = bitmap_with_rect(&xz, 0, 34, 59, 45);
        let ranks_street = ranks(&xz, &[(0, 41, 59, 45)], &[], &[]);
        let mut ctx = fx.ctx(&paved, &footprints);
        ctx.streets = Some(&ranks_street);
        let plan = compute_facade_plan(&way, &ctx, 1.0, &own);
        assert_eq!(seg_class(&plan, 2), FacadeClass::Street);
        assert_eq!(plan.segments[2].as_ref().unwrap().road_dist, Some(2));
    }

    #[test]
    fn a_house_far_from_the_street_fronts_its_driveway() {
        let xz = XZBBox::rect_from_xz_lengths(80.0, 80.0).unwrap();
        // The driveway comes up from the south and ends two blocks off the south wall.
        let drive = bitmap_with_rect(&xz, 24, 34, 26, 70);
        let ranks = ranks(&xz, &[], &[(24, 34, 26, 70)], &[(25, 34)]);
        let footprints = CoordinateBitmap::new(&xz);
        let fx = Fixtures::new();
        let way = rect_way(7, 20, 20, 40, 32, &[("building", "house")]);
        let own = own_cells_rect(20, 20, 40, 32);
        let mut ctx = fx.ctx(&drive, &footprints);
        ctx.streets = Some(&ranks);
        let mut plan = compute_facade_plan(&way, &ctx, 1.0, &own);
        // One sample of three on the driveway: no street by the march.
        assert!(!plan.has_any_street);
        plan.take_driveway_front(&way, &ctx);
        assert_eq!(plan.front_segment, Some(2));
        assert_eq!(seg_class(&plan, 2), FacadeClass::Street);
        assert_eq!(seg_class(&plan, 0), FacadeClass::Rear);
    }

    #[test]
    fn street_rear_and_open_classification() {
        let xz = XZBBox::rect_from_xz_lengths(60.0, 60.0).unwrap();
        // keep the editor helper linked into this module's test build
        let _ = test_editor(&xz);
        let road = bitmap_with_rect(&xz, 0, 12, 59, 14);
        let footprints = CoordinateBitmap::new(&xz);
        let fx = Fixtures::new();
        let way = rect_way(7, 20, 20, 40, 32, &[("building", "house")]);
        let own = own_cells_rect(20, 20, 40, 32);

        let plan = compute_facade_plan(&way, &fx.ctx(&road, &footprints), 1.0, &own);
        assert!(plan.has_any_street);
        assert_eq!(seg_class(&plan, 0), FacadeClass::Street);
        assert_eq!(seg_class(&plan, 2), FacadeClass::Rear);
        assert_eq!(plan.front_segment, Some(0));

        // Without any road everything is Open.
        let no_road = CoordinateBitmap::new(&xz);
        let plan = compute_facade_plan(&way, &fx.ctx(&no_road, &footprints), 1.0, &own);
        assert!(!plan.has_any_street);
        assert_eq!(seg_class(&plan, 0), FacadeClass::Open);
        assert_eq!(seg_class(&plan, 2), FacadeClass::Open);
    }

    #[test]
    fn attached_neighbor_makes_a_party_wall_unless_grouped() {
        let xz = XZBBox::rect_from_xz_lengths(60.0, 60.0).unwrap();
        let road = bitmap_with_rect(&xz, 0, 12, 59, 14);
        let footprints = bitmap_with_rect(&xz, 41, 20, 52, 32);
        let fx = Fixtures::new();
        let way = rect_way(8, 20, 20, 40, 32, &[("building", "house")]);
        let own = own_cells_rect(20, 20, 40, 32);

        let plan = compute_facade_plan(&way, &fx.ctx(&road, &footprints), 1.0, &own);
        assert_eq!(seg_class(&plan, 1), FacadeClass::Party);
        assert!(plan.is_party(40, 26));

        // Same cells inside own_cells (a building:part group mate): no party wall.
        let mut own_with_mate = own.clone();
        own_with_mate.extend(own_cells_rect(41, 20, 52, 32));
        let plan = compute_facade_plan(&way, &fx.ctx(&road, &footprints), 1.0, &own_with_mate);
        assert_ne!(seg_class(&plan, 1), FacadeClass::Party);
        assert!(!plan.is_party(40, 26));
    }

    #[test]
    fn perpendicular_streets_make_a_corner() {
        let xz = XZBBox::rect_from_xz_lengths(60.0, 60.0).unwrap();
        let mut road = bitmap_with_rect(&xz, 0, 12, 59, 14);
        for x in 12..=14 {
            for z in 0..=59 {
                road.set(x, z);
            }
        }
        let footprints = CoordinateBitmap::new(&xz);
        let fx = Fixtures::new();
        let way = rect_way(9, 20, 20, 40, 32, &[("building", "commercial")]);
        let own = own_cells_rect(20, 20, 40, 32);

        let plan = compute_facade_plan(&way, &fx.ctx(&road, &footprints), 1.0, &own);
        let corner = plan
            .corner
            .expect("two perpendicular streets form a corner");
        assert_eq!(corner.vertex, (20, 20));

        // Streets on opposite sides only: no corner.
        let mut opposite = bitmap_with_rect(&xz, 0, 12, 59, 14);
        for x in 0..=59 {
            for z in 38..=40 {
                opposite.set(x, z);
            }
        }
        let plan = compute_facade_plan(&way, &fx.ctx(&opposite, &footprints), 1.0, &own);
        assert!(plan.corner.is_none());
    }

    // Walls stepped a block in under an eave keep the streets and the corner
    // of the outline, whose strip is the building's own and in the footprints.
    #[test]
    fn stepped_walls_keep_the_outline_streets_and_corner() {
        let xz = XZBBox::rect_from_xz_lengths(60.0, 60.0).unwrap();
        // Nine blocks out from the stepped walls, eight from the outline.
        let mut road = bitmap_with_rect(&xz, 0, 12, 59, 12);
        for z in 0..=59 {
            road.set(12, z);
        }
        let footprints = bitmap_with_rect(&xz, 20, 20, 40, 32);
        let fx = Fixtures::new();
        let way = rect_way(9, 21, 21, 39, 31, &[("building", "commercial")]);
        let own = own_cells_rect(20, 20, 40, 32);
        let ctx = fx.ctx(&road, &footprints);

        // The same ring taken as walls on the outline sees no street.
        let flat = compute_facade_plan(&way, &ctx, 1.0, &own);
        assert!(!flat.has_any_street);
        let stepped = compute_stepped_facade_plan(&way, &ctx, 1.0, &own, 1);
        assert_eq!(stepped.corner.map(|c| c.vertex), Some((21, 21)));
        assert!(stepped.has_any_street);
    }
}
