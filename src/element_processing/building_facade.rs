//! Street and neighbor awareness: a `FacadePlan` classifies each wall
//! segment against the road and footprint bitmaps (street, rear, party wall,
//! open). Computed from precomputed global inputs only, never world reads,
//! so tile-parallel output stays deterministic.

use std::collections::HashMap;

use fnv::{FnvHashMap, FnvHashSet};

use crate::bresenham::bresenham_line;
use crate::element_processing::buildings::{compute_outward_normal, outward_side};
use crate::element_processing::highways::highway_block_range;
use crate::element_processing::subprocessor::interior::InteriorUseIndex;
use crate::floodfill_cache::{CoordinateBitmap, FloodFillCache};
use crate::osm_parser::{ProcessedElement, ProcessedWay};

/// Farthest outward distance sampled when testing for a fronting street.
fn street_setback_max(scale: f64) -> i32 {
    ((8.0 * scale).round() as i32).clamp(8, 24)
}

/// How far past the first paving a march keeps looking for a better street: a sidewalk
/// mapped on its own lies between a wall and its road.
fn paved_reach(scale: f64) -> i32 {
    ((12.0 * scale).round() as i32).max(4)
}

/// Unpaved cells a march crosses between a sidewalk and its road: a verge or a kerb strip.
fn paved_gap(scale: f64) -> i32 {
    ((2.0 * scale).round() as i32).max(1)
}

/// Highways a building can front: the street grid and pedestrian streets, not motorways,
/// service ways, tracks or paths.
fn fronting_highway(highway: &str) -> bool {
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

/// A way a building fronts: a street, or the sidewalk along one.
fn fronting_way(highway: &str, tags: &HashMap<String, String>) -> bool {
    fronting_highway(highway)
        || (matches!(highway, "footway" | "path" | "cycleway")
            && ["footway", "path", "cycleway"]
                .iter()
                .any(|k| tags.get(*k).is_some_and(|v| v == "sidewalk")))
}

/// A square: a pedestrian area or a mapped place=square.
fn is_square(tags: &HashMap<String, String>) -> bool {
    (tags.get("area").is_some_and(|v| v == "yes")
        && tags.get("highway").is_some_and(|h| h == "pedestrian"))
        || tags.get("place").is_some_and(|p| p == "square")
}

/// Under ground, indoors or in a tunnel: nothing a facade faces.
fn below_ground(tags: &HashMap<String, String>) -> bool {
    tags.get("tunnel").is_some_and(|t| t != "no")
        || tags.get("indoor").is_some_and(|v| v == "yes")
        || tags
            .get("location")
            .is_some_and(|v| v == "underground" || v == "indoor")
        || tags
            .get("level")
            .and_then(|l| l.split(';').next()?.trim().parse::<i32>().ok())
            .is_some_and(|l| l < 0)
}

/// Service ways a building turns its back to: alleys, driveways and parking aisles.
fn back_way(highway: &str, tags: &HashMap<String, String>) -> bool {
    highway == "service"
        && tags
            .get("service")
            .is_some_and(|s| matches!(s.as_str(), "alley" | "driveway" | "parking_aisle"))
}

/// Bits on 64-cell tiles made on first use: a street map costs what its streets cover.
#[derive(Default)]
struct TiledBits {
    tiles: FnvHashMap<(i32, i32), Box<[u64; 64]>>,
}

impl TiledBits {
    #[cfg(test)]
    fn set(&mut self, x: i32, z: i32) {
        let tile = self
            .tiles
            .entry((x >> 6, z >> 6))
            .or_insert_with(|| Box::new([0; 64]));
        tile[(z & 63) as usize] |= 1 << (x & 63);
    }

    /// Marks `x0..=x1` in row `z` with one tile lookup per tile.
    fn set_span(&mut self, x0: i32, x1: i32, z: i32) {
        let mut x = x0;
        while x <= x1 {
            let last = (x | 63).min(x1);
            let tile = self
                .tiles
                .entry((x >> 6, z >> 6))
                .or_insert_with(|| Box::new([0; 64]));
            let n = last - x + 1;
            let bits = if n == 64 { u64::MAX } else { (1u64 << n) - 1 };
            tile[(z & 63) as usize] |= bits << (x & 63);
            if last == i32::MAX {
                break;
            }
            x = last + 1;
        }
    }

    fn contains(&self, x: i32, z: i32) -> bool {
        self.tiles
            .get(&(x >> 6, z >> 6))
            .is_some_and(|t| (t[(z & 63) as usize] >> (x & 63)) & 1 == 1)
    }

    /// Marks a square `r` around every cell of a polyline.
    fn stamp_line(&mut self, nodes: &[crate::osm_parser::ProcessedNode], r: i32) {
        for pair in nodes.windows(2) {
            for (x, _, z) in bresenham_line(pair[0].x, 0, pair[0].z, pair[1].x, 0, pair[1].z) {
                for dz in -r..=r {
                    self.set_span(x - r, x + r, z + dz);
                }
            }
        }
    }

    /// Marks a closed ring and everything inside it.
    fn fill_ring(&mut self, nodes: &[crate::osm_parser::ProcessedNode]) {
        self.stamp_line(nodes, 0);
        let (z0, z1) = nodes
            .iter()
            .fold((i32::MAX, i32::MIN), |(a, b), n| (a.min(n.z), b.max(n.z)));
        for z in z0..=z1 {
            let zc = f64::from(z) + 0.5;
            let mut xs: Vec<f64> = nodes
                .windows(2)
                .filter_map(|e| {
                    let (a, b) = (&e[0], &e[1]);
                    let (za, zb) = (f64::from(a.z), f64::from(b.z));
                    ((za <= zc) != (zb <= zc))
                        .then(|| f64::from(a.x) + (zc - za) / (zb - za) * f64::from(b.x - a.x))
                })
                .collect();
            xs.sort_by(f64::total_cmp);
            for [from, to] in xs.as_chunks::<2>().0 {
                self.set_span(from.ceil() as i32, to.floor() as i32, z);
            }
        }
    }
}

/// What each paved cell can make of the wall facing it: 1 a street, a sidewalk or a square;
/// 2 a footway, path or service way; 3 an alley, driveway or parking aisle. And where
/// driveways end.
pub struct StreetRanks {
    fronts: TiledBits,
    backs: TiledBits,
    /// Dead ends of service ways, by 32-block cell.
    drive_ends: FnvHashMap<(i32, i32), Vec<(i32, i32)>>,
}

impl StreetRanks {
    pub fn build(elements: &[ProcessedElement], scale: f64) -> Self {
        let mut fronts = TiledBits::default();
        let mut backs = TiledBits::default();
        let mut candidates: FnvHashSet<(i32, i32)> = FnvHashSet::default();
        let ways = || {
            elements.iter().filter_map(|e| match e {
                ProcessedElement::Way(w) if w.nodes.len() >= 2 => Some(w),
                _ => None,
            })
        };
        for w in ways() {
            if below_ground(&w.tags) {
                continue;
            }
            if is_square(&w.tags) {
                fronts.fill_ring(&w.nodes);
                continue;
            }
            let Some(highway) = w.tags.get("highway").map(String::as_str) else {
                continue;
            };
            // Other paved areas, a footway area among them, rank with the footways.
            if w.tags.get("area").is_some_and(|v| v == "yes") {
                continue;
            }
            if highway == "service" {
                for n in [&w.nodes[0], &w.nodes[w.nodes.len() - 1]] {
                    candidates.insert((n.x, n.z));
                }
            }
            let r = highway_block_range(highway, &w.tags, scale).max(1);
            if fronting_way(highway, &w.tags) {
                fronts.stamp_line(&w.nodes, r);
            } else if back_way(highway, &w.tags) {
                backs.stamp_line(&w.nodes, r);
            }
        }
        // A service way's end is a dead end where no other way, above or below, meets it.
        let mut degree: FnvHashMap<(i32, i32), u32> = FnvHashMap::default();
        for w in ways().filter(|w| w.tags.contains_key("highway")) {
            let last = w.nodes.len() - 1;
            for (k, n) in w.nodes.iter().enumerate() {
                if candidates.contains(&(n.x, n.z)) {
                    *degree.entry((n.x, n.z)).or_default() +=
                        if k == 0 || k == last { 1 } else { 2 };
                }
            }
        }
        let mut drive_ends: FnvHashMap<(i32, i32), Vec<(i32, i32)>> = FnvHashMap::default();
        for ((x, z), _) in degree.into_iter().filter(|&(_, n)| n == 1) {
            drive_ends.entry((x >> 5, z >> 5)).or_default().push((x, z));
        }
        Self {
            fronts,
            backs,
            drive_ends,
        }
    }

    /// Rank of a paved cell.
    #[inline]
    fn rank(&self, x: i32, z: i32) -> u8 {
        if self.fronts.contains(x, z) {
            1
        } else if self.backs.contains(x, z) {
            3
        } else {
            2
        }
    }

    /// A street, sidewalk or square cell, paved or not in the road mask.
    #[inline]
    pub fn is_front(&self, x: i32, z: i32) -> bool {
        self.fronts.contains(x, z)
    }

    /// Driveway ends within the box.
    fn drive_ends_in(&self, x0: i32, z0: i32, x1: i32, z1: i32) -> Vec<(i32, i32)> {
        let mut out = Vec::new();
        for cx in (x0 >> 5)..=(x1 >> 5) {
            for cz in (z0 >> 5)..=(z1 >> 5) {
                out.extend(
                    self.drive_ends
                        .get(&(cx, cz))
                        .into_iter()
                        .flatten()
                        .copied()
                        .filter(|&(x, z)| (x0..=x1).contains(&x) && (z0..=z1).contains(&z)),
                );
            }
        }
        out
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
    /// A slab's stair, lit by landing windows half a storey up.
    pub stair: bool,
    /// On a wall run whose upper windows are loggias.
    pub loggia: bool,
    /// In the window bay an entrance door takes: plain wall on the ground floor.
    pub door_bay: bool,
}

impl ColumnFacade {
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
            stair: false,
            loggia: false,
            door_bay: false,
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
    /// The street and run of each building fronting a street of old rows.
    pub row_runs: &'a crate::element_processing::buildings::RowRuns,
    /// Tenants and surrounding areas per building, for interiors.
    pub interior_uses: &'a InteriorUseIndex,
    /// Which paving makes a street front; without, every road and path does.
    pub streets: Option<&'a StreetRanks>,
    /// Eras of the dated buildings around, for the undated ones.
    pub eras: Option<&'a crate::element_processing::building_eras::EraIndex>,
    /// Bridge decks, which a mapped bridge support stands up to and leaves clear.
    pub bridge_decks: Option<&'a crate::element_processing::bridges::BridgeSurfaceMap>,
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
#[derive(Clone)]
pub struct SegmentFacade {
    pub class: FacadeClass,
    /// Minimum sampled outward distance to a road surface, if any.
    pub road_dist: Option<i32>,
    /// The same to the nearest mapped way within the setback, ranked or not: what the
    /// roof turns its ridge to.
    pub way_dist: Option<i32>,
    /// Axis-snapped outward normal.
    pub normal: (i32, i32),
    /// Step direction along the segment.
    pub tangent: (i32, i32),
    /// Chebyshev length of the segment.
    pub len: i32,
    /// Best street the wall faces: 1 a street, 2 a service way, 3 a path, 0 none.
    pub rank: u8,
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
    /// Walls some way reaches: they keep the street dress, balconies and window life.
    street_columns: FnvHashSet<(i32, i32)>,
    /// Walls on the building's best street: its shop glass and lobby.
    front_columns: FnvHashSet<(i32, i32)>,
    /// Keep-clear columns, filled by the entrance planner.
    pub door_columns: FnvHashSet<(i32, i32)>,
    /// Wall columns behind a projecting bay, which carries its own dressing.
    pub bay_columns: FnvHashSet<(i32, i32)>,
    /// Wall columns a row house's false front raises, which keep no cornice of their own.
    pub false_front_columns: FnvHashSet<(i32, i32)>,
    /// Street segment closest to a road (tie-break: longer, then first).
    pub front_segment: Option<usize>,
    pub corner: Option<CornerPlan>,
    pub has_any_street: bool,
    /// The wall a terraced roof turns its ridge along: the nearest way of any kind.
    pub ridge_front: Option<usize>,
    /// Stair columns of a block of flats and the door row they climb from.
    pub stair_columns: FnvHashSet<(i32, i32)>,
    /// Columns of the window bays entrance doors stand in, with their wall's normal.
    pub door_bay_columns: FnvHashSet<((i32, i32), (i32, i32))>,
    /// Walls of the long side a slab of flats turns to the sun, where its balconies hang.
    pub sun_columns: FnvHashSet<(i32, i32)>,
}

impl FacadePlan {
    pub fn empty() -> Self {
        Self {
            segments: Vec::new(),
            party_columns: FnvHashMap::default(),
            street_columns: FnvHashSet::default(),
            front_columns: FnvHashSet::default(),
            door_columns: FnvHashSet::default(),
            bay_columns: FnvHashSet::default(),
            false_front_columns: FnvHashSet::default(),
            front_segment: None,
            corner: None,
            has_any_street: false,
            ridge_front: None,
            stair_columns: FnvHashSet::default(),
            door_bay_columns: FnvHashSet::default(),
            sun_columns: FnvHashSet::default(),
        }
    }

    /// Keyed by the wall's normal too: a corner cell belongs to two walls.
    #[inline]
    pub fn is_door_bay(&self, x: i32, z: i32, normal: (i32, i32)) -> bool {
        !self.door_bay_columns.is_empty() && self.door_bay_columns.contains(&((x, z), normal))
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
                // On the wall or in front of it: an end on a corner node counts too.
                if !(0..=REACH).contains(&out) || along < 0 || along > tx * tx + tz * tz {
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
        // The driveway's wall is the one front: walls on paths and lanes go to the back.
        for (j, seg) in self.segments.iter_mut().enumerate() {
            let Some(seg) = seg.as_mut() else { continue };
            if j == i {
                seg.class = FacadeClass::Street;
                seg.rank = 2;
                seg.road_dist = Some(d);
            } else if matches!(seg.class, FacadeClass::Open | FacadeClass::Street) {
                seg.class = FacadeClass::Rear;
            }
        }
        self.front_segment = Some(i);
        self.has_any_street = true;
        self.corner = None;
        let (a, b) = (&element.nodes[i], &element.nodes[i + 1]);
        let wall: Vec<(i32, i32)> = bresenham_line(a.x, 0, a.z, b.x, 0, b.z)
            .into_iter()
            .map(|(x, _, z)| (x, z))
            .collect();
        self.street_columns.extend(wall.iter().copied());
        self.front_columns = wall.into_iter().collect();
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
    pub fn is_front(&self, x: i32, z: i32) -> bool {
        self.front_columns.contains(&(x, z))
    }

    /// Where a band of balconies hangs: the sunny long side if one is set, else street walls.
    #[inline]
    pub fn is_balcony_front(&self, x: i32, z: i32) -> bool {
        if self.sun_columns.is_empty() {
            self.is_street(x, z)
        } else {
            self.sun_columns.contains(&(x, z))
        }
    }

    /// Keeps the front glass to the street sides shop points lie against, else to the front's.
    pub fn keep_shop_sides(&mut self, element: &ProcessedWay, points: &[(i32, i32)], reach: i32) {
        let side_of = |(px, pz): (i32, i32)| {
            let mut best: Option<(f64, (i32, i32))> = None;
            for (i, seg) in self.segments.iter().enumerate() {
                let (Some(seg), Some(a), Some(b)) =
                    (seg, element.nodes.get(i), element.nodes.get(i + 1))
                else {
                    continue;
                };
                let (tx, tz) = (f64::from(b.x - a.x), f64::from(b.z - a.z));
                let len = tx.hypot(tz);
                if seg.class != FacadeClass::Street || len == 0.0 {
                    continue;
                }
                let (dx, dz) = (f64::from(px - a.x), f64::from(pz - a.z));
                // Distance in from the wall line, on whichever side the snapped normal faces out.
                let out = f64::from(seg.normal.0) * tz - f64::from(seg.normal.1) * tx;
                let inside = (tx * dz - tz * dx) / len * out.signum();
                let along = (dx * tx + dz * tz) / len;
                // A point in the eave strip of a stepped wall lies a block outside it.
                if !(-1.0..=f64::from(reach)).contains(&inside) || !(0.0..=len).contains(&along) {
                    continue;
                }
                if best.is_none_or(|(d, _)| inside < d) {
                    best = Some((inside, seg.normal));
                }
            }
            best.map(|(_, n)| n)
        };
        let front = self
            .front_segment
            .and_then(|i| self.segments[i].as_ref())
            .map(|s| s.normal);
        let normals: Vec<(i32, i32)> = points
            .iter()
            .filter_map(|&p| side_of(p).or(front))
            .collect();
        let wall: FnvHashSet<(i32, i32)> = self
            .segments
            .iter()
            .enumerate()
            .filter(|(_, s)| {
                s.as_ref()
                    .is_some_and(|s| s.class == FacadeClass::Street && normals.contains(&s.normal))
            })
            .filter_map(|(i, _)| Some((element.nodes.get(i)?, element.nodes.get(i + 1)?)))
            .flat_map(|(a, b)| bresenham_line(a.x, 0, a.z, b.x, 0, b.z))
            .map(|(x, _, z)| (x, z))
            .collect();
        if self.front_columns.iter().any(|c| wall.contains(c)) {
            self.front_columns.retain(|c| wall.contains(c));
        }
    }

    #[inline]
    pub fn is_door(&self, x: i32, z: i32) -> bool {
        !self.door_columns.is_empty() && self.door_columns.contains(&(x, z))
    }

    pub fn mark_door_column(&mut self, x: i32, z: i32) {
        self.door_columns.insert((x, z));
    }

    #[inline]
    pub fn is_bay(&self, x: i32, z: i32) -> bool {
        !self.bay_columns.is_empty() && self.bay_columns.contains(&(x, z))
    }

    #[inline]
    pub fn is_false_front(&self, x: i32, z: i32) -> bool {
        !self.false_front_columns.is_empty() && self.false_front_columns.contains(&(x, z))
    }
}

/// Wall segments carrying a mapped entrance other than a service or garage door: both
/// walls at a corner node.
fn door_segments(element: &ProcessedWay, segments: &[Option<SegmentFacade>]) -> FnvHashSet<usize> {
    let mut out = FnvHashSet::default();
    let n = segments.len();
    for (k, node) in element.nodes.iter().enumerate() {
        let door = node.tags.get("entrance").is_some_and(|e| {
            !matches!(
                e.as_str(),
                "no" | "service" | "garage" | "emergency" | "exit" | "fire_exit"
            )
        });
        if !door {
            continue;
        }
        for i in [k.checked_sub(1), (k < n).then_some(k)]
            .into_iter()
            .flatten()
        {
            if segments[i]
                .as_ref()
                .is_some_and(|s| s.class != FacadeClass::Party)
            {
                out.insert(i);
            }
        }
    }
    out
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
    let (reach, gap_max) = (paved_reach(scale), paved_gap(scale));

    let mut segments: Vec<Option<SegmentFacade>> = Vec::new();
    let mut party_columns: FnvHashMap<(i32, i32), i32> = FnvHashMap::default();
    // Whether this building opens the wall it shows above a lower neighbour.
    let opens_above = {
        let roll =
            (element.id.wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 40) as f64 / (1u64 << 24) as f64;
        roll < ctx.party_tops.window_share
    };
    let own_walls = element
        .nodes
        .first()
        .and_then(|n| ctx.party_tops.own_walls(n.x, n.z, element.id));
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
            // foreign footprint. A lower garage, carport or shed, or a roof on posts, is none.
            let mut party_cols = 0usize;
            for &(bx, bz) in &points {
                let neighbours: Vec<(i32, i32)> = (1..=2)
                    .map(|d| (bx + nx * d, bz + nz * d))
                    .filter(|c| {
                        ctx.building_footprints.contains(c.0, c.1)
                            && !own_cells.contains(c)
                            && !ctx
                                .party_tops
                                .outbuildings_at(c.0, c.1, element.id, own_walls, scale)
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
            let (mut way_hits, mut way_dist) = (0usize, None::<i32>);
            for &i in &sample_idx {
                let (bx, bz) = points[i.min(points.len().saturating_sub(1))];
                let mut best = 4u8;
                let mut first: Option<i32> = None;
                // As before the ranking: the first road within the setback, short of a neighbour.
                for d in 1..=setback_max {
                    let (px, pz) = (bx + nx * d, bz + nz * d);
                    if ctx.road_mask.contains(px, pz) {
                        way_hits += 1;
                        way_dist = Some(way_dist.map_or(d, |w: i32| w.min(d)));
                        break;
                    }
                    if ctx.building_footprints.contains(px, pz) && !own_cells.contains(&(px, pz)) {
                        break;
                    }
                }
                let mut gap = 0;
                for d in 1..=setback_max + reach {
                    let (px, pz) = (bx + nx * d, bz + nz * d);
                    // A neighbour in the way means the road behind it belongs to that
                    // building, not to this wall.
                    if ctx.building_footprints.contains(px, pz) && !own_cells.contains(&(px, pz)) {
                        break;
                    }
                    let paved = ctx.road_mask.contains(px, pz)
                        || ctx.streets.is_some_and(|s| s.is_front(px, pz));
                    if paved {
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
                    } else if first.is_some() {
                        gap += 1;
                        if gap > gap_max {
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
                way_dist: way_dist.filter(|_| way_hits >= needed),
                normal: (nx, nz),
                tangent,
                len,
                rank: rank.unwrap_or(0),
            }));
            segment_columns.push(points);
        }
        previous_node = Some((x2, z2));
    }

    // A wall with a mapped entrance is a front whatever paving it meets; a service or
    // garage door is not.
    let door_segments: FnvHashSet<usize> = if ctx.streets.is_some() {
        door_segments(element, &segments)
    } else {
        FnvHashSet::default()
    };
    // The walls on the best street the building has are its fronts: a footway or service
    // way only where no street comes near, an alley, driveway or aisle where nothing else does.
    // A door wall ranks as a street, but only on a building some way reaches.
    let reached = segments
        .iter()
        .flatten()
        .any(|s| s.class != FacadeClass::Party && s.rank > 0);
    let ranks: Vec<u8> = segments
        .iter()
        .enumerate()
        .map(|(i, s)| match s {
            Some(s) if reached && door_segments.contains(&i) => 1,
            Some(s) => s.rank,
            None => 0,
        })
        .collect();
    let best_rank = segments
        .iter()
        .zip(&ranks)
        .filter(|(s, &r)| s.as_ref().is_some_and(|s| s.class != FacadeClass::Party) && r > 0)
        .map(|(_, &r)| r)
        .min();
    // The roof keeps to the nearest way of any kind, as the front was before the ranking.
    let ridge_front = segments
        .iter()
        .enumerate()
        .filter_map(|(i, s)| {
            let s = s.as_ref().filter(|s| s.class != FacadeClass::Party)?;
            Some((i, s.way_dist?, s.len))
        })
        .min_by(|a, b| a.1.cmp(&b.1).then(b.2.cmp(&a.2)))
        .map(|(i, _, _)| i);
    for (seg, &r) in segments.iter_mut().zip(&ranks) {
        let Some(seg) = seg.as_mut() else { continue };
        if seg.class != FacadeClass::Party && best_rank.is_some_and(|b| r == b) {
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
    }

    // Street columns: every wall a way reaches, as before the ranking; front columns: the
    // walls on the best street. Both minus party cells.
    let mut street_columns: FnvHashSet<(i32, i32)> = FnvHashSet::default();
    let mut front_columns: FnvHashSet<(i32, i32)> = FnvHashSet::default();
    for (seg, cols) in segments.iter().zip(&segment_columns) {
        let Some(s) = seg.as_ref().filter(|s| s.class != FacadeClass::Party) else {
            continue;
        };
        let free = cols.iter().filter(|c| !party_columns.contains_key(*c));
        if s.class == FacadeClass::Street {
            front_columns.extend(free.clone());
        }
        if s.rank > 0 {
            street_columns.extend(free);
        }
    }

    // Front segment: a street side with a mapped door, else the one closest to the road,
    // longer winning ties.
    let mut front_segment: Option<usize> = None;
    let doors_on_street = door_segments.iter().any(|&i| {
        segments[i]
            .as_ref()
            .is_some_and(|s| s.class == FacadeClass::Street)
    });
    for (i, seg) in segments.iter().enumerate() {
        let Some(s) = seg else { continue };
        if s.class != FacadeClass::Street || (doors_on_street && !door_segments.contains(&i)) {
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

    // A wall that is a front only for its door turns no street corner.
    let corner = {
        let mut ways_only = segments.clone();
        for (seg, i) in ways_only.iter_mut().zip(0..) {
            if let Some(seg) = seg
                .as_mut()
                .filter(|s| s.rank == 0 && door_segments.contains(&i))
            {
                seg.class = FacadeClass::Rear;
            }
        }
        detect_street_corner(element, &ways_only, own_cells, ctx, scale, inset)
    };

    FacadePlan {
        segments,
        party_columns,
        street_columns,
        front_columns,
        door_columns: FnvHashSet::default(),
        bay_columns: FnvHashSet::default(),
        false_front_columns: FnvHashSet::default(),
        front_segment,
        corner,
        has_any_street,
        ridge_front,
        stair_columns: FnvHashSet::default(),
        door_bay_columns: FnvHashSet::default(),
        sun_columns: FnvHashSet::default(),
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

    #[test]
    fn spans_mark_what_cells_mark() {
        for (x0, x1) in [(-130, -60), (-1, 0), (5, 5), (60, 200), (-64, 63), (3, 2)] {
            let (mut spans, mut cells) = (TiledBits::default(), TiledBits::default());
            spans.set_span(x0, x1, -7);
            for x in x0..=x1 {
                cells.set(x, -7);
            }
            for x in -200..=260 {
                assert_eq!(
                    spans.contains(x, -7),
                    cells.contains(x, -7),
                    "{x} in {x0}..={x1}"
                );
            }
        }
    }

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
                row_runs: crate::element_processing::buildings::no_row_runs(),
                interior_uses: InteriorUseIndex::empty(),
                streets: None,
                eras: None,
                bridge_decks: None,
            }
        }
    }

    // rect_way segments: 0 = north (z0), 1 = east (x1), 2 = south (z1), 3 = west (x0)
    fn seg_class(plan: &FacadePlan, i: usize) -> FacadeClass {
        plan.segments[i].as_ref().unwrap().class
    }

    /// Ranks with a street in `fronts`, a service way in `service` and driveway ends.
    fn ranks(
        fronts: &[(i32, i32, i32, i32)],
        backs: &[(i32, i32, i32, i32)],
        ends: &[(i32, i32)],
    ) -> StreetRanks {
        let mut ranks = StreetRanks {
            fronts: TiledBits::default(),
            backs: TiledBits::default(),
            drive_ends: FnvHashMap::default(),
        };
        for (bits, boxes) in [(&mut ranks.fronts, fronts), (&mut ranks.backs, backs)] {
            for &(x0, z0, x1, z1) in boxes {
                for x in x0..=x1 {
                    for z in z0..=z1 {
                        bits.set(x, z);
                    }
                }
            }
        }
        for &(x, z) in ends {
            ranks
                .drive_ends
                .entry((x >> 5, z >> 5))
                .or_default()
                .push((x, z));
        }
        ranks
    }

    #[test]
    fn a_sidewalk_or_square_fronts_and_a_plain_footway_does_not() {
        let tags = |kv: &[(&str, &str)]| -> std::collections::HashMap<String, String> {
            kv.iter()
                .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
                .collect()
        };
        assert!(fronting_way("footway", &tags(&[("footway", "sidewalk")])));
        assert!(is_square(&tags(&[
            ("highway", "pedestrian"),
            ("area", "yes")
        ])));
        assert!(is_square(&tags(&[("place", "square")])));
        assert!(!is_square(&tags(&[("highway", "pedestrian")])));
        assert!(!is_square(&tags(&[
            ("highway", "footway"),
            ("area", "yes")
        ])));
        assert!(below_ground(&tags(&[("level", "-1")])));
        assert!(below_ground(&tags(&[("tunnel", "building_passage")])));
        assert!(!below_ground(&tags(&[("tunnel", "no")])));
        assert!(fronting_way("residential", &tags(&[])));
        assert!(!fronting_way("footway", &tags(&[])));
        assert!(!fronting_way("footway", &tags(&[("footway", "crossing")])));
        assert!(!fronting_way("service", &tags(&[("service", "alley")])));
        assert!(!fronting_way("footway", &tags(&[("area", "yes")])));
    }

    /// A rectangle with a mapped entrance on its south wall, at x 30.
    fn shop_with_door(entrance: &str) -> ProcessedWay {
        let mut way = rect_way(8, 20, 20, 40, 32, &[("building", "retail")]);
        let mut door = way.nodes[2].clone();
        door.x = 30;
        door.tags.insert("entrance".into(), entrance.into());
        way.nodes.insert(3, door);
        way
    }

    #[test]
    fn a_precinct_shop_fronts_its_footway_not_the_service_yard_behind() {
        let xz = XZBBox::rect_from_xz_lengths(60.0, 60.0).unwrap();
        // The precinct footway south, the service yard north: one tier.
        let mut road = bitmap_with_rect(&xz, 0, 34, 59, 35);
        for x in 0..=59 {
            for z in 16..=17 {
                road.set(x, z);
            }
        }
        let footprints = CoordinateBitmap::new(&xz);
        let fx = Fixtures::new();
        let own = own_cells_rect(20, 20, 40, 32);
        let none = ranks(&[], &[], &[]);
        let mut ctx = fx.ctx(&road, &footprints);
        ctx.streets = Some(&none);
        let plan = compute_facade_plan(&shop_with_door("main"), &ctx, 1.0, &own);
        // The door wall is the front; the yard is the back.
        assert_eq!(seg_class(&plan, 2), FacadeClass::Street);
        assert_eq!(seg_class(&plan, 3), FacadeClass::Street);
        assert_eq!(seg_class(&plan, 0), FacadeClass::Rear);
        assert!(matches!(plan.front_segment, Some(2 | 3)));
        assert!(plan.corner.is_none());
        // A service door decides nothing: both walls stay fronts, as without a door.
        let plan = compute_facade_plan(&shop_with_door("service"), &ctx, 1.0, &own);
        assert_eq!(seg_class(&plan, 0), FacadeClass::Street);
        assert_eq!(seg_class(&plan, 2), FacadeClass::Street);
    }

    #[test]
    fn a_stair_door_on_a_blind_gable_turns_no_street_corner() {
        let xz = XZBBox::rect_from_xz_lengths(60.0, 60.0).unwrap();
        let road = bitmap_with_rect(&xz, 0, 12, 59, 14);
        let ranks = ranks(&[(0, 12, 59, 14)], &[], &[]);
        let footprints = CoordinateBitmap::new(&xz);
        let fx = Fixtures::new();
        let own = own_cells_rect(20, 20, 40, 32);
        let mut ctx = fx.ctx(&road, &footprints);
        ctx.streets = Some(&ranks);
        // A detached block of flats, the street north, its stair door on the east gable.
        let mut way = rect_way(13, 20, 20, 40, 32, &[("building", "apartments")]);
        let mut door = way.nodes[1].clone();
        door.z = 26;
        door.tags.insert("entrance".into(), "staircase".into());
        way.nodes.insert(2, door);
        let plan = compute_facade_plan(&way, &ctx, 1.0, &own);
        assert!(plan.corner.is_none());
        assert!(!plan.is_street(40, 29));
        assert_eq!(seg_class(&plan, 0), FacadeClass::Street);
        // The same with the door on the corner node.
        let mut way = rect_way(14, 20, 20, 40, 32, &[("building", "apartments")]);
        way.nodes[1]
            .tags
            .insert("entrance".into(), "staircase".into());
        let plan = compute_facade_plan(&way, &ctx, 1.0, &own);
        assert!(plan.corner.is_none());
        assert!(!plan.is_street(40, 26));
    }

    #[test]
    fn a_strip_mall_fronts_its_parking_aisle_door_not_the_arterial_behind() {
        let xz = XZBBox::rect_from_xz_lengths(60.0, 60.0).unwrap();
        // The parking aisle south, the arterial north.
        let mut road = bitmap_with_rect(&xz, 0, 34, 59, 35);
        for x in 0..=59 {
            for z in 12..=15 {
                road.set(x, z);
            }
        }
        let ranks = ranks(&[(0, 12, 59, 15)], &[(0, 34, 59, 35)], &[]);
        let footprints = CoordinateBitmap::new(&xz);
        let fx = Fixtures::new();
        let own = own_cells_rect(20, 20, 40, 32);
        let mut ctx = fx.ctx(&road, &footprints);
        ctx.streets = Some(&ranks);
        let plan = compute_facade_plan(&shop_with_door("main"), &ctx, 1.0, &own);
        assert!(matches!(plan.front_segment, Some(2 | 3)));
        // Without the mapped door the arterial is the front and the aisle the back.
        let way = rect_way(9, 20, 20, 40, 32, &[("building", "retail")]);
        let plan = compute_facade_plan(&way, &ctx, 1.0, &own);
        assert_eq!(plan.front_segment, Some(0));
        assert_eq!(seg_class(&plan, 2), FacadeClass::Rear);
    }

    #[test]
    fn a_town_hall_fronts_its_market_square_not_the_yard_behind() {
        let xz = XZBBox::rect_from_xz_lengths(60.0, 60.0).unwrap();
        // The square south is an area, not in the road mask; the yard north is paved.
        let road = bitmap_with_rect(&xz, 0, 16, 59, 17);
        let ranks = ranks(&[(0, 33, 59, 59)], &[], &[]);
        let footprints = CoordinateBitmap::new(&xz);
        let fx = Fixtures::new();
        let own = own_cells_rect(20, 20, 40, 32);
        let way = rect_way(10, 20, 20, 40, 32, &[("building", "townhall")]);
        let mut ctx = fx.ctx(&road, &footprints);
        ctx.streets = Some(&ranks);
        let plan = compute_facade_plan(&way, &ctx, 1.0, &own);
        assert_eq!(seg_class(&plan, 2), FacadeClass::Street);
        assert_eq!(seg_class(&plan, 0), FacadeClass::Rear);
        assert_eq!(plan.front_segment, Some(2));
    }

    #[test]
    fn the_roof_keeps_to_the_nearest_way_of_any_kind() {
        let xz = XZBBox::rect_from_xz_lengths(60.0, 60.0).unwrap();
        // A street six blocks north, a footway four blocks east.
        let mut road = bitmap_with_rect(&xz, 0, 12, 59, 14);
        for z in 0..=59 {
            road.set(44, z);
        }
        let ranks = ranks(&[(0, 12, 59, 14)], &[], &[]);
        let footprints = CoordinateBitmap::new(&xz);
        let fx = Fixtures::new();
        let own = own_cells_rect(20, 20, 40, 32);
        let way = rect_way(11, 20, 20, 40, 32, &[("building", "yes")]);
        let mut ctx = fx.ctx(&road, &footprints);
        ctx.streets = Some(&ranks);
        let plan = compute_facade_plan(&way, &ctx, 1.0, &own);
        assert_eq!(plan.front_segment, Some(0));
        assert_eq!(plan.ridge_front, Some(1));
    }

    #[test]
    fn driveway_ends_are_found_on_either_side_of_zero() {
        let ranks = ranks(&[], &[], &[(5, -3), (-40, 7)]);
        assert_eq!(ranks.drive_ends_in(0, -10, 10, 10), vec![(5, -3)]);
        assert_eq!(ranks.drive_ends_in(-50, 0, -30, 10), vec![(-40, 7)]);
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
        let ranks = ranks(&[(0, 12, 59, 14)], &[(0, 36, 59, 37)], &[]);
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
        assert!(!plan.is_front(30, 32));
        assert!(!plan.is_front(40, 26));

        // With nothing but the footway near, it fronts that lane.
        let path_only = bitmap_with_rect(&xz, 44, 0, 44, 59);
        let no_streets = StreetRanks {
            fronts: TiledBits::default(),
            backs: TiledBits::default(),
            drive_ends: FnvHashMap::default(),
        };
        let mut ctx = fx.ctx(&path_only, &footprints);
        ctx.streets = Some(&no_streets);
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
        let ranks_service = ranks(&[], &[(0, 36, 59, 37)], &[]);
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
        let ranks_street = ranks(&[(0, 41, 59, 45)], &[], &[]);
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
        let ranks = ranks(&[], &[(24, 34, 26, 70)], &[(25, 34)]);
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
    fn outbuildings_and_open_roofs_make_no_party_wall() {
        use crate::element_processing::buildings::PartyTops;
        use crate::osm_parser::ProcessedElement;
        let xz = XZBBox::rect_from_xz_lengths(60.0, 60.0).unwrap();
        let no_road = CoordinateBitmap::new(&xz);
        let flats = [("building", "apartments"), ("building:levels", "3")];
        let way = rect_way(1, 20, 20, 32, 40, &flats);
        let mut footprints = CoordinateBitmap::new(&xz);
        for (x0, z0, x1, z1) in [
            (20, 20, 32, 40),
            (32, 20, 34, 40),
            (20, 12, 32, 19),
            (8, 20, 19, 40),
            (20, 41, 32, 50),
        ] {
            for x in x0..=x1 {
                for z in z0..=z1 {
                    footprints.set(x, z);
                }
            }
        }
        let fx = Fixtures::new();
        // An access gallery's roof east, `north` north, flats as tall west, a lower house south.
        let plan_beside = |north: &[(&str, &str)]| {
            let elements: Vec<ProcessedElement> = [
                way.clone(),
                rect_way(2, 32, 20, 34, 40, &[("building", "roof")]),
                rect_way(3, 20, 12, 32, 19, north),
                rect_way(4, 8, 20, 19, 40, &flats),
                rect_way(
                    5,
                    20,
                    41,
                    32,
                    50,
                    &[("building", "house"), ("building:levels", "1")],
                ),
            ]
            .into_iter()
            .map(ProcessedElement::Way)
            .collect();
            let tops = PartyTops::build(&elements, &footprints, &Default::default(), 1.0, 0.3);
            let ctx = BuildingContext {
                party_tops: &tops,
                ..fx.ctx(&no_road, &footprints)
            };
            compute_facade_plan(&way, &ctx, 1.0, &own_cells_rect(20, 20, 32, 40))
        };
        let plan = plan_beside(&[("building", "carport"), ("building:levels", "1")]);
        assert_ne!(
            seg_class(&plan, 0),
            FacadeClass::Party,
            "beside the carport"
        );
        assert!(!plan.is_party(26, 20));
        assert_ne!(
            seg_class(&plan, 1),
            FacadeClass::Party,
            "beside the open roof"
        );
        assert!(!plan.is_party(32, 30));
        assert_eq!(seg_class(&plan, 3), FacadeClass::Party);
        assert!(plan.is_party(20, 30));
        // A lower house is still a neighbour, whose fire wall may stay blank.
        assert_eq!(seg_class(&plan, 2), FacadeClass::Party);
        // So is a multi-storey car park mapped as a garage.
        let plan = plan_beside(&[("building", "garage"), ("parking", "multi-storey")]);
        assert_eq!(seg_class(&plan, 0), FacadeClass::Party);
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

    #[test]
    fn a_shop_inside_keeps_its_glass_on_the_street_it_lies_against() {
        let xz = XZBBox::rect_from_xz_lengths(60.0, 60.0).unwrap();
        let mut road = bitmap_with_rect(&xz, 0, 12, 59, 14);
        for x in 12..=14 {
            for z in 0..=59 {
                road.set(x, z);
            }
        }
        let footprints = CoordinateBitmap::new(&xz);
        let fx = Fixtures::new();
        let way = rect_way(9, 20, 20, 40, 32, &[("building", "yes")]);
        let own = own_cells_rect(20, 20, 40, 32);
        let mut plan = compute_facade_plan(&way, &fx.ctx(&road, &footprints), 1.0, &own);
        assert!(plan.is_front(30, 20) && plan.is_front(20, 26));
        // A point against the west wall: its glass goes there only.
        plan.keep_shop_sides(&way, &[(21, 27)], 3);
        assert!(plan.is_front(20, 26) && !plan.is_front(30, 20));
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
