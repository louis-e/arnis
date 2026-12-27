//! Flood fill cache shared by the element handlers and the tile threads.
//!
//! Fills are computed on first read and released after their last reader, so only the
//! fills of the tiles in flight are held at once.

use crate::bresenham::bresenham_line;
use crate::coordinate_system::cartesian::XZBBox;
use crate::element_processing::highways::{aeroway_area, aeroway_area_block};
use crate::element_processing::RelationArea;
use crate::floodfill::{flood_fill_area, MAX_FLOOD_FILL_AREA};
use crate::osm_parser::{ProcessedElement, ProcessedMemberRole, ProcessedWay};
use fnv::FnvHashMap;
use rayon::prelude::*;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

/// Shared, reference-counted flood fill result.
///
/// Using `Arc<Vec<...>>` lets handlers grab a cached result without deep-copying
/// the coordinate list — a single refcount bump instead of a `Vec::clone` that
/// would memcpy 8 bytes per cell (large forests/farmland easily hit 100k+ cells).
pub type FloodFillResult = Arc<Vec<(i32, i32)>>;

/// Whether a way is a closed ring whose bounding box is past the flood fill's cap.
///
/// Handlers that paint an outline before filling pair this with an empty fill to decide
/// whether to paint at all. Three different things fill to nothing and only one of them is a
/// refusal: an open way like a ridge renders as a line by design, a sliver too thin to hold a
/// lattice point has no interior to find, and a ring past the cap was given up on. Only the
/// last should drop its outline, since a border around ground nothing filled reads as a bug.
pub fn is_oversized_ring(way: &ProcessedWay) -> bool {
    let closed = way.nodes.len() >= 4
        && way.nodes.first().map(|n| (n.x, n.z)) == way.nodes.last().map(|n| (n.x, n.z));
    if !closed {
        return false;
    }

    let (mut min_x, mut max_x) = (i32::MAX, i32::MIN);
    let (mut min_z, mut max_z) = (i32::MAX, i32::MIN);
    for n in &way.nodes {
        min_x = min_x.min(n.x);
        max_x = max_x.max(n.x);
        min_z = min_z.min(n.z);
        max_z = max_z.max(n.z);
    }

    let area = (max_x as i64 - min_x as i64 + 1) * (max_z as i64 - min_z as i64 + 1);
    area > MAX_FLOOD_FILL_AREA
}

/// Returns a reference to a process-wide shared empty flood-fill result.
///
/// Used as the sentinel for Node/Relation elements that don't produce a flood
/// fill, so we don't allocate a fresh empty `Arc<Vec<_>>` on every call.
fn empty_flood_fill_result() -> &'static FloodFillResult {
    static EMPTY: OnceLock<FloodFillResult> = OnceLock::new();
    EMPTY.get_or_init(|| Arc::new(Vec::new()))
}

/// A memory-efficient bitmap for storing coordinates.
///
/// Instead of storing each coordinate individually (~24 bytes per entry in a HashSet),
/// this uses 1 bit per coordinate in the world bounds, reducing memory usage by ~200x.
///
/// For a world of size W x H blocks, the bitmap uses only (W * H) / 8 bytes.
#[derive(Clone)]
pub struct CoordinateBitmap {
    /// The bitmap data, where each bit represents one (x, z) coordinate
    bits: Vec<u8>,
    /// Minimum x coordinate (offset for indexing)
    min_x: i32,
    /// Minimum z coordinate (offset for indexing)
    min_z: i32,
    /// Width of the world (max_x - min_x + 1)
    width: usize,
    /// Height of the world (max_z - min_z + 1)
    #[allow(dead_code)]
    height: usize,
    /// Number of coordinates marked
    count: usize,
}

impl CoordinateBitmap {
    /// Creates a new empty bitmap covering the given world bounds.
    pub fn new(xzbbox: &XZBBox) -> Self {
        let min_x = xzbbox.min_x();
        let min_z = xzbbox.min_z();
        // Use i64 to avoid overflow when world spans more than i32::MAX in either dimension
        let width = (i64::from(xzbbox.max_x()) - i64::from(min_x) + 1) as usize;
        let height = (i64::from(xzbbox.max_z()) - i64::from(min_z) + 1) as usize;

        // Calculate number of bytes needed (round up to nearest byte)
        let total_bits = width
            .checked_mul(height)
            .expect("CoordinateBitmap: world size too large (width * height overflowed)");
        let num_bytes = total_bits.div_ceil(8);

        Self {
            bits: vec![0u8; num_bytes],
            min_x,
            min_z,
            width,
            height,
            count: 0,
        }
    }

    /// Creates a zero-size bitmap that contains nothing and allocates no memory.
    pub const fn new_empty() -> Self {
        Self {
            bits: Vec::new(),
            min_x: 0,
            min_z: 0,
            width: 0,
            height: 0,
            count: 0,
        }
    }

    /// Converts (x, z) coordinate to bit index, returning None if out of bounds.
    #[inline]
    fn coord_to_index(&self, x: i32, z: i32) -> Option<usize> {
        // Use i64 arithmetic to avoid overflow when coordinates span large ranges
        let local_x = i64::from(x) - i64::from(self.min_x);
        let local_z = i64::from(z) - i64::from(self.min_z);

        if local_x < 0 || local_z < 0 {
            return None;
        }

        let local_x = local_x as usize;
        let local_z = local_z as usize;

        if local_x >= self.width || local_z >= self.height {
            return None;
        }

        // Safe: bounds checks above ensure this won't overflow (max = total_bits - 1)
        Some(local_z * self.width + local_x)
    }

    /// Sets a coordinate.
    #[inline]
    pub fn set(&mut self, x: i32, z: i32) {
        if let Some(bit_index) = self.coord_to_index(x, z) {
            let byte_index = bit_index / 8;
            let bit_offset = bit_index % 8;

            // Safety: coord_to_index already validates bounds, so byte_index is always valid
            let mask = 1u8 << bit_offset;
            // Only increment count if bit wasn't already set
            if self.bits[byte_index] & mask == 0 {
                self.bits[byte_index] |= mask;
                self.count += 1;
            }
        }
    }

    /// Clears a coordinate.
    #[inline]
    pub fn clear(&mut self, x: i32, z: i32) {
        if let Some(bit_index) = self.coord_to_index(x, z) {
            let byte_index = bit_index / 8;
            let mask = 1u8 << (bit_index % 8);
            if self.bits[byte_index] & mask != 0 {
                self.bits[byte_index] &= !mask;
                self.count -= 1;
            }
        }
    }

    /// Whether a coordinate lies in the area the bitmap covers.
    #[inline]
    pub fn in_bounds(&self, x: i32, z: i32) -> bool {
        self.coord_to_index(x, z).is_some()
    }

    /// Checks if a coordinate is set.
    #[inline]
    pub fn contains(&self, x: i32, z: i32) -> bool {
        if let Some(bit_index) = self.coord_to_index(x, z) {
            let byte_index = bit_index / 8;
            let bit_offset = bit_index % 8;

            // Safety: coord_to_index already validates bounds, so byte_index is always valid
            return (self.bits[byte_index] >> bit_offset) & 1 == 1;
        }
        false
    }

    /// The cells of row `z` from `x0` along x, `n` of them (at most 32), as bits from the
    /// lowest up; a cell outside the bitmap reads as unset, as `contains` has it.
    pub fn row_bits(&self, x0: i32, z: i32, n: u32) -> u32 {
        debug_assert!(n <= 32);
        let local_z = i64::from(z) - i64::from(self.min_z);
        if n == 0 || local_z < 0 || local_z >= self.height as i64 {
            return 0;
        }
        let first = i64::from(x0) - i64::from(self.min_x);
        let (a, b) = (
            first.max(0),
            (first + i64::from(n) - 1).min(self.width as i64 - 1),
        );
        if a > b {
            return 0;
        }
        let start = local_z as usize * self.width + a as usize;
        let byte = start / 8;
        let mut word = 0u64;
        for (k, &v) in self.bits[byte..(byte + 5).min(self.bits.len())]
            .iter()
            .enumerate()
        {
            word |= u64::from(v) << (8 * k);
        }
        let run = (word >> (start % 8)) & ((1u64 << ((b - a + 1) as u32)) - 1);
        (run << ((a - first) as u32)) as u32
    }

    /// Marks every coordinate `other` marks. Both cover the same bounds, or either is empty.
    pub fn union_with(&mut self, other: &CoordinateBitmap) {
        if other.is_empty() {
            return;
        }
        if self.bits.is_empty() {
            *self = other.clone();
            return;
        }
        debug_assert!(
            self.min_x == other.min_x && self.min_z == other.min_z && self.width == other.width,
            "bitmaps over different bounds"
        );
        for (a, b) in self.bits.iter_mut().zip(&other.bits) {
            *a |= *b;
        }
        self.count = self.bits.iter().map(|b| b.count_ones() as usize).sum();
    }

    /// Checks if a coordinate is inside the bitmap and not set yet.
    #[inline]
    fn is_unset_in_bounds(&self, x: i32, z: i32) -> bool {
        self.coord_to_index(x, z)
            .is_some_and(|i| (self.bits[i / 8] >> (i % 8)) & 1 == 0)
    }

    /// Whether any coordinate in the rectangle from (`min_x`, `min_z`) to
    /// (`max_x`, `max_z`) is set; the part outside the bitmap counts as unset.
    pub fn any_in(&self, min_x: i32, min_z: i32, max_x: i32, max_z: i32) -> bool {
        if self.count == 0 {
            return false;
        }
        let last_x = i64::from(self.min_x) + self.width as i64 - 1;
        let last_z = i64::from(self.min_z) + self.height as i64 - 1;
        let (x0, z0) = (min_x.max(self.min_x), min_z.max(self.min_z));
        let (x1, z1) = (i64::from(max_x).min(last_x), i64::from(max_z).min(last_z));
        if i64::from(x0) > x1 || i64::from(z0) > z1 {
            return false;
        }
        self.count_in_range(x0, z0, x1 as i32, z1 as i32).0 > 0
    }

    /// Returns true if no coordinates are marked.
    #[must_use]
    #[allow(dead_code)]
    pub fn is_empty(&self) -> bool {
        self.count == 0
    }

    /// Returns the number of coordinates that are set.
    #[inline]
    #[allow(dead_code)]
    pub fn count(&self) -> usize {
        self.count
    }

    /// Counts how many coordinates from the given iterator are set in this bitmap.
    #[inline]
    #[allow(dead_code)]
    pub fn count_contained<'a, I>(&self, coords: I) -> usize
    where
        I: Iterator<Item = &'a (i32, i32)>,
    {
        coords.filter(|(x, z)| self.contains(*x, *z)).count()
    }

    /// Counts the number of set bits in a rectangular range.
    ///
    /// This is optimized to iterate row-by-row and use `count_ones()` on bytes
    /// where possible, which is much faster than checking individual coordinates.
    ///
    /// Returns `(urban_count, total_count)` for the given range.
    #[inline]
    #[allow(dead_code)]
    pub fn count_in_range(&self, min_x: i32, min_z: i32, max_x: i32, max_z: i32) -> (usize, usize) {
        let mut urban_count = 0usize;
        let mut total_count = 0usize;

        for z in min_z..=max_z {
            // Calculate local z coordinate
            let local_z = i64::from(z) - i64::from(self.min_z);
            if local_z < 0 || local_z >= self.height as i64 {
                // Row is out of bounds, still counts toward total
                total_count += (i64::from(max_x) - i64::from(min_x) + 1) as usize;
                continue;
            }
            let local_z = local_z as usize;

            // Calculate x range in local coordinates
            let local_min_x = (i64::from(min_x) - i64::from(self.min_x)).max(0) as usize;
            let local_max_x =
                ((i64::from(max_x) - i64::from(self.min_x)) as usize).min(self.width - 1);

            // Count out-of-bounds x coordinates toward total
            let x_start_offset = (i64::from(self.min_x) - i64::from(min_x)).max(0) as usize;
            let x_end_offset = (i64::from(max_x) - i64::from(self.min_x) - (self.width as i64 - 1))
                .max(0) as usize;
            total_count += x_start_offset + x_end_offset;

            if local_min_x > local_max_x {
                continue;
            }

            // Process this row
            let row_start_bit = local_z * self.width + local_min_x;
            let row_end_bit = local_z * self.width + local_max_x;
            let num_bits = row_end_bit - row_start_bit + 1;
            total_count += num_bits;

            // Count set bits using byte-wise popcount where possible
            let start_byte = row_start_bit / 8;
            let end_byte = row_end_bit / 8;
            let start_bit_in_byte = row_start_bit % 8;
            let end_bit_in_byte = row_end_bit % 8;

            if start_byte == end_byte {
                // All bits are in the same byte
                let byte = self.bits[start_byte];
                // Create mask for bits from start_bit to end_bit (inclusive)
                let num_bits_in_mask = end_bit_in_byte - start_bit_in_byte + 1;
                let mask = if num_bits_in_mask >= 8 {
                    0xFFu8
                } else {
                    ((1u16 << num_bits_in_mask) - 1) as u8
                };
                let masked = (byte >> start_bit_in_byte) & mask;
                urban_count += masked.count_ones() as usize;
            } else {
                // First partial byte
                let first_byte = self.bits[start_byte];
                let first_mask = !((1u8 << start_bit_in_byte) - 1); // bits from start_bit to 7
                urban_count += (first_byte & first_mask).count_ones() as usize;

                // Full bytes in between
                for byte in self.bits.iter().take(end_byte).skip(start_byte + 1) {
                    urban_count += byte.count_ones() as usize;
                }

                // Last partial byte
                let last_byte = self.bits[end_byte];
                // Handle case where end_bit_in_byte is 7 (would overflow 1u8 << 8)
                let last_mask = if end_bit_in_byte >= 7 {
                    0xFFu8
                } else {
                    (1u8 << (end_bit_in_byte + 1)) - 1
                };
                urban_count += (last_byte & last_mask).count_ones() as usize;
            }
        }

        (urban_count, total_count)
    }
}

/// Bitmaps over small boxes of their own, found through the chunks each one covers.
pub struct HeldColumns {
    masks: Vec<CoordinateBitmap>,
    /// The masks' boxes together: min x, min z, max x, max z.
    bounds: (i32, i32, i32, i32),
    chunks: FnvHashMap<(i32, i32), Vec<u32>>,
}

impl HeldColumns {
    /// None without a mask, so a world without any pays nothing.
    pub fn new(masks: Vec<CoordinateBitmap>) -> Option<Self> {
        let masks: Vec<CoordinateBitmap> = masks.into_iter().filter(|m| m.count > 0).collect();
        let mut bounds = (i32::MAX, i32::MAX, i32::MIN, i32::MIN);
        let mut chunks: FnvHashMap<(i32, i32), Vec<u32>> = FnvHashMap::default();
        for (i, m) in masks.iter().enumerate() {
            let (x0, z0) = (m.min_x, m.min_z);
            let (x1, z1) = (x0 + m.width as i32 - 1, z0 + m.height as i32 - 1);
            bounds = (
                bounds.0.min(x0),
                bounds.1.min(z0),
                bounds.2.max(x1),
                bounds.3.max(z1),
            );
            for cx in (x0 >> 4)..=(x1 >> 4) {
                for cz in (z0 >> 4)..=(z1 >> 4) {
                    chunks.entry((cx, cz)).or_default().push(i as u32);
                }
            }
        }
        (!masks.is_empty()).then_some(HeldColumns {
            masks,
            bounds,
            chunks,
        })
    }

    pub fn contains(&self, x: i32, z: i32) -> bool {
        let (x0, z0, x1, z1) = self.bounds;
        if x < x0 || x > x1 || z < z0 || z > z1 {
            return false;
        }
        let on = self.chunks.get(&(x >> 4, z >> 4));
        on.is_some_and(|on| on.iter().any(|&i| self.masks[i as usize].contains(x, z)))
    }
}

/// Type alias for building footprint bitmap (for backwards compatibility).
pub type BuildingFootprintBitmap = CoordinateBitmap;

/// Type alias for the road surface bitmap used by amenity processors.
/// Built by `highways::collect_road_and_carriageway_coords` using the same Bresenham +
/// block_range geometry as the renderer, so every placed road/path block coordinate
/// is marked as 1 and everything else is 0.
pub type RoadMaskBitmap = CoordinateBitmap;

/// Type alias for the sealed-surface bitmap: every column owned by a man-made
/// ground cover that vegetation must stay off (roads and paths plus sport
/// pitches, courts, playgrounds and similar paved areas).
///
/// The block under a column is not enough to decide this on its own. OSM
/// surface values map onto blocks that also occur as natural ground, so a
/// `surface=dirt` track and a dirt field look identical to a block check, and
/// an area painted before a smaller one on top of it has already lost its
/// original block by the time the later element runs. The bitmap is resolved
/// once from the element list instead, before anything is placed.
pub type SealedSurfaceBitmap = CoordinateBitmap;

/// One bit per `CELL` x `CELL` columns over a box, for marks that need not be exact.
pub struct CoarseMask {
    bits: Vec<u64>,
    min_x: i32,
    min_z: i32,
    width: i32,
    height: i32,
}

// Cells sit on the world grid, not the box's corner, so overlapping tile editors agree.
impl CoarseMask {
    pub const CELL: i32 = 4;

    pub fn new(xzbbox: &XZBBox) -> Self {
        let (min_x, min_z) = (
            xzbbox.min_x().div_euclid(Self::CELL),
            xzbbox.min_z().div_euclid(Self::CELL),
        );
        let (width, height) = (
            xzbbox.max_x().div_euclid(Self::CELL) - min_x + 1,
            xzbbox.max_z().div_euclid(Self::CELL) - min_z + 1,
        );
        let n = (width as usize) * (height as usize);
        Self {
            bits: vec![0; n.div_ceil(64)],
            min_x,
            min_z,
            width,
            height,
        }
    }

    fn cell(&self, cx: i32, cz: i32) -> Option<usize> {
        ((0..self.width).contains(&cx) && (0..self.height).contains(&cz))
            .then(|| cz as usize * self.width as usize + cx as usize)
    }

    fn cell_of(&self, x: i32, z: i32) -> (i32, i32) {
        (
            x.div_euclid(Self::CELL) - self.min_x,
            z.div_euclid(Self::CELL) - self.min_z,
        )
    }

    pub fn set(&mut self, x: i32, z: i32) {
        let (cx, cz) = self.cell_of(x, z);
        if let Some(i) = self.cell(cx, cz) {
            self.bits[i / 64] |= 1 << (i % 64);
        }
    }

    fn cell_set(&self, cx: i32, cz: i32) -> bool {
        self.cell(cx, cz)
            .is_some_and(|i| self.bits[i / 64] & (1 << (i % 64)) != 0)
    }

    pub fn contains(&self, x: i32, z: i32) -> bool {
        let (cx, cz) = self.cell_of(x, z);
        self.cell_set(cx, cz)
    }

    /// The world-grid cell holding block coordinate `v`.
    pub fn cell_index(v: i32) -> i32 {
        v.div_euclid(Self::CELL)
    }

    /// Whether a marked cell lies in the inclusive range of world-grid cells.
    pub fn any_in(&self, cx: (i32, i32), cz: (i32, i32)) -> bool {
        let (ox, oz) = (self.min_x, self.min_z);
        (cz.0..=cz.1).any(|z| (cx.0..=cx.1).any(|x| self.cell_set(x - ox, z - oz)))
    }

    /// Marks every cell a block of the inclusive x range in row `z` falls in.
    pub fn set_span(&mut self, x0: i32, x1: i32, z: i32) {
        let cz = z.div_euclid(Self::CELL) - self.min_z;
        for cx in x0.div_euclid(Self::CELL)..=x1.div_euclid(Self::CELL) {
            if let Some(i) = self.cell(cx - self.min_x, cz) {
                self.bits[i / 64] |= 1 << (i % 64);
            }
        }
    }
}

/// Leisure areas rendered as a managed or paved surface. Trees, flowers and
/// grass tufts on these read as a bug, so they join the sealed-surface mask.
pub(crate) const SEALED_LEISURE: &[&str] = &[
    "pitch",
    "track",
    "playground",
    "recreation_ground",
    "schoolyard",
    "ice_rink",
    "water_park",
    "slipway",
    "outdoor_seating",
    "bathing_place",
    "fitness_station",
];

/// Amenity areas that pave their footprint.
const SEALED_AMENITY: &[&str] = &[
    "parking",
    "parking_space",
    "bicycle_parking",
    "motorcycle_parking",
    "fuel",
    "charging_station",
    "car_wash",
    "taxi",
    "marketplace",
];

/// Whether a way paints a sealed surface over its whole footprint.
pub(crate) fn is_sealed_surface_way(way: &ProcessedWay) -> bool {
    if let Some(v) = way.tags.get("leisure") {
        if SEALED_LEISURE.contains(&v.as_str()) {
            return true;
        }
    }
    if let Some(v) = way.tags.get("amenity") {
        // A garage or an underground lot leaves the ground it is mapped over as it is.
        if SEALED_AMENITY.contains(&v.as_str())
            && (v != "parking"
                || crate::element_processing::parking_lots::is_surface_lot(&way.tags))
        {
            return true;
        }
    }
    if crate::element_processing::golf::is_managed(&way.tags) {
        return true;
    }
    // Pedestrian plazas and other highway=* areas are flood-filled, not stamped
    // along a centerline, so the road mask does not cover them.
    (way.tags.contains_key("highway")
        && way.tags.get("area").is_some_and(|v| v == "yes")
        && !crate::element_processing::highways::area_under_ground(&way.tags))
        || aeroway_area_block(way).is_some()
}

/// Paving that yields to planted areas mapped inside it. Pitches, tracks and
/// playgrounds keep their whole footprint.
fn paving_yields_to_nested_areas(way: &ProcessedWay) -> bool {
    (way.tags.contains_key("highway") && way.tags.get("area").is_some_and(|v| v == "yes"))
        || way
            .tags
            .get("amenity")
            .is_some_and(|v| SEALED_AMENITY.contains(&v.as_str()))
        || way.tags.get("leisure").map(String::as_str) == Some("schoolyard")
        || aeroway_area_block(way).is_some()
}

const PLANTED_LANDUSE: &[&str] = &[
    "grass",
    "flowerbed",
    "meadow",
    "greenfield",
    "village_green",
    "forest",
    "orchard",
    "allotments",
    "plant_nursery",
];

/// A lawn, bed, wood or pond, as dispatched by `process_element`.
fn is_planted_way(way: &ProcessedWay) -> bool {
    let tags = &way.tags;
    if ["building", "building:part", "highway"]
        .iter()
        .any(|k| tags.contains_key(*k))
    {
        return false;
    }
    if let Some(landuse) = tags.get("landuse") {
        return PLANTED_LANDUSE.contains(&landuse.as_str());
    }
    if let Some(natural) = tags.get("natural") {
        return !matches!(natural.as_str(), "tree" | "tree_row")
            && tags.get("amenity").map(String::as_str) != Some("fountain");
    }
    !tags.contains_key("amenity")
        && matches!(
            tags.get("leisure").map(String::as_str),
            Some("park" | "garden")
        )
}

/// A cached way fill: computed on first read, dropped once its last reader is done.
enum CachedFill {
    Pending,
    Ready(FloodFillResult),
    Released,
}

/// A way's ring and the fill made from it.
struct WayFill {
    ring: Box<[(i32, i32)]>,
    fill: Mutex<CachedFill>,
}

/// Which elements a pass keeps, by their tags.
type TagFilter = fn(&std::collections::HashMap<String, String>) -> bool;

/// Whether a building's walls come down to the ground: not a roof on posts, nor a part that
/// starts above the street, which a road runs on under.
fn walls_to_ground(tags: &std::collections::HashMap<String, String>) -> bool {
    let raised = |key: &str| {
        tags.get(key)
            .and_then(|v| v.trim().parse::<f64>().ok())
            .is_some_and(|v| v > 0.0)
    };
    !matches!(
        tags.get("building").map(String::as_str),
        Some("roof" | "carport")
    ) && !["min_level", "building:min_level", "min_height"]
        .iter()
        .any(|k| raised(k))
}

/// Fills prepared per pass, so a pre-pass never holds every fill of the world at once.
const PREPASS_BATCH: usize = 512;
/// Cells a pass that applies fills in order holds at once (8 bytes each).
const PREPASS_BATCH_CELLS: usize = 1 << 22;

/// Flood fills shared between handlers and tiles, keyed by way ID.
///
/// Each fill is computed on first read and kept until released, so a large world holds
/// only the fills of the tiles in flight rather than every fill at once.
pub struct FloodFillCache {
    /// Ring and fill per way (shared via Arc so handler fetches are O(1) refcount bumps
    /// instead of deep clones). Releasable through `&self`, so tile threads can free
    /// fills mid-run.
    way_cache: FnvHashMap<u64, WayFill>,
    timeout: Option<Duration>,
}

/// Marks a closed ring's edges. The polygon fill covers only the interior; buildings draw
/// their walls along these lines.
fn mark_closed_outline(mask: &mut BuildingFootprintBitmap, ring: &[(i32, i32)]) {
    if ring.len() < 4 || ring.first() != ring.last() {
        return;
    }
    for edge in ring.windows(2) {
        let (x0, z0) = edge[0];
        let (x1, z1) = edge[1];
        for (x, _, z) in bresenham_line(x0, 0, z0, x1, 0, z1) {
            mask.set(x, z);
        }
    }
}

/// Fills a ring, sharing one allocation for every empty result.
fn fill_ring(ring: &[(i32, i32)], timeout: Option<&Duration>) -> FloodFillResult {
    let filled = flood_fill_area(ring, timeout);
    if filled.is_empty() {
        Arc::clone(empty_flood_fill_result())
    } else {
        Arc::new(filled)
    }
}

impl FloodFillCache {
    /// Creates an empty cache.
    pub fn new() -> Self {
        Self {
            way_cache: FnvHashMap::default(),
            timeout: None,
        }
    }

    /// Registers every way whose fill a handler may read. Nothing is filled yet.
    pub fn precompute(elements: &[ProcessedElement], timeout: Option<&Duration>) -> Self {
        // Collect all ways that need flood fill
        let mut ways_needing_fill: Vec<&ProcessedWay> = elements
            .iter()
            .filter_map(|el| match el {
                ProcessedElement::Way(way) => {
                    if Self::way_needs_flood_fill(way) {
                        Some(way)
                    } else {
                        None
                    }
                }
                _ => None,
            })
            .collect();

        // The outer rings of the relations filled member by member. Every tile a relation
        // overlaps used to fill them again, which for a large beach or dune field meant a
        // full-size fill per tile thread; once here they are shared like a way's.
        let mut seen: fnv::FnvHashSet<u64> = ways_needing_fill.iter().map(|w| w.id).collect();
        for element in elements {
            let ProcessedElement::Relation(rel) = element else {
                continue;
            };
            if !Self::relation_fills_members(rel) {
                continue;
            }
            // Inner rings too: their fills cut the holes out of the outer ones.
            for member in &rel.members {
                let wanted = matches!(
                    member.role,
                    ProcessedMemberRole::Outer | ProcessedMemberRole::Inner
                );
                if wanted && seen.insert(member.way.id) {
                    ways_needing_fill.push(&member.way);
                }
            }
        }

        let way_cache = ways_needing_fill
            .into_iter()
            .map(|way| {
                let ring = way.nodes.iter().map(|n| (n.x, n.z)).collect();
                let fill = Mutex::new(CachedFill::Pending);
                (way.id, WayFill { ring, fill })
            })
            .collect();
        Self {
            way_cache,
            timeout: timeout.copied(),
        }
    }

    /// Fill for a registered way id, computed on first read; None when absent or released.
    /// Concurrent readers of a fill still being computed wait for it instead of repeating it.
    pub fn get_cached(&self, way_id: u64) -> Option<FloodFillResult> {
        let way = self.way_cache.get(&way_id)?;
        let mut slot = way.fill.lock().unwrap_or_else(|p| p.into_inner());
        match &*slot {
            CachedFill::Ready(fill) => Some(Arc::clone(fill)),
            CachedFill::Released => None,
            CachedFill::Pending => {
                let fill = fill_ring(&way.ring, self.timeout.as_ref());
                *slot = CachedFill::Ready(Arc::clone(&fill));
                Some(fill)
            }
        }
    }

    /// A registered way's fill for a pre-pass: shared if a reader already made it,
    /// otherwise computed without being kept.
    pub(crate) fn transient_fill(&self, way_id: u64) -> Option<FloodFillResult> {
        let way = self.way_cache.get(&way_id)?;
        if let CachedFill::Ready(fill) = &*way.fill.lock().unwrap_or_else(|p| p.into_inner()) {
            return Some(Arc::clone(fill));
        }
        Some(fill_ring(&way.ring, self.timeout.as_ref()))
    }

    /// Whether a fill is registered for this way id, released or not.
    pub fn contains(&self, way_id: u64) -> bool {
        self.way_cache.contains_key(&way_id)
    }

    /// Frees a way's fill once nothing reads it again; `get_cached` is None afterwards.
    pub fn release(&self, way_id: u64) {
        if let Some(way) = self.way_cache.get(&way_id) {
            *way.fill.lock().unwrap_or_else(|p| p.into_inner()) = CachedFill::Released;
        }
    }

    /// Gets cached flood fill result for a way, or computes it if not cached.
    ///
    /// Note: Combined ways created from relations (e.g., in `generate_natural_from_relation`)
    /// will miss the cache and fall back to on-demand computation. This is by design,
    /// these synthetic ways don't exist in the original element list and have relation IDs
    /// rather than way IDs. The individual member ways are still cached.
    pub fn get_or_compute(
        &self,
        way: &ProcessedWay,
        timeout: Option<&Duration>,
    ) -> FloodFillResult {
        if let Some(cached) = self.get_cached(way.id) {
            // Cheap refcount bump — the underlying Vec is shared between the
            // cache and the caller.
            cached
        } else {
            // Fallback: compute on demand for synthetic/combined ways from relations.
            // These are rare (only relations with tag-inherited members), so the
            // extra Arc allocation here is fine. Empty results still go through
            // the shared sentinel to stay consistent with the cached path.
            let polygon_coords: Vec<(i32, i32)> = way.nodes.iter().map(|n| (n.x, n.z)).collect();
            let filled = flood_fill_area(&polygon_coords, timeout);
            if filled.is_empty() {
                Arc::clone(empty_flood_fill_result())
            } else {
                Arc::new(filled)
            }
        }
    }

    /// The holes the inner rings cut in `outer`, or None when none of them do.
    ///
    /// An inner ring around the outer one (an island in a lake) leaves it whole. The masks
    /// cover the holes whole, not one tile, so every tile drops the same cells.
    pub fn holes_in(
        &self,
        outer: &ProcessedWay,
        inners: &InnerRings,
        timeout: Option<&Duration>,
    ) -> Option<Holes> {
        if inners.rings.is_empty() {
            return None;
        }
        let ob = ring_bounds(&outer.nodes, node_xz)?;
        let (ox0, oz0, ox1, oz1) = ob;
        let cutting: Vec<(&ProcessedWay, Bounds)> = inners
            .rings
            .iter()
            .copied()
            .filter(|&(inner, ib)| {
                let (x0, z0, x1, z1) = ib;
                x0 <= ox1
                    && x1 >= ox0
                    && z0 <= oz1
                    && z1 >= oz0
                    && !vertices_inside(&outer.nodes, ob, &inner.nodes, ib, node_xz)
            })
            .collect();
        if cutting.is_empty() {
            return None;
        }
        let (mut x0, mut z0, mut x1, mut z1) = (i32::MAX, i32::MAX, i32::MIN, i32::MIN);
        for &(_, (a, b, c, d)) in &cutting {
            (x0, z0, x1, z1) = (x0.min(a), z0.min(b), x1.max(c), z1.max(d));
        }
        let bounds =
            XZBBox::rect_from_min_max(x0.max(ox0), z0.max(oz0), x1.min(ox1), z1.min(oz1)).ok()?;
        let mut holes = Holes {
            cells: CoordinateBitmap::new(&bounds),
            edges: CoordinateBitmap::new(&bounds),
        };
        for (inner, _) in cutting {
            for &(x, z) in self.get_or_compute(inner, timeout).iter() {
                holes.cells.set(x, z);
            }
            for pair in inner.nodes.windows(2) {
                let (a, b) = (&pair[0], &pair[1]);
                for (x, _, z) in bresenham_line(a.x, 0, a.z, b.x, 0, b.z) {
                    holes.edges.set(x, z);
                }
            }
        }
        (!holes.cells.is_empty() || !holes.edges.is_empty()).then_some(holes)
    }

    /// Gets cached flood fill result for a ProcessedElement (Way only).
    /// For Nodes/Relations, returns a process-wide shared empty vec (no alloc).
    pub fn get_or_compute_element(
        &self,
        element: &ProcessedElement,
        timeout: Option<&Duration>,
    ) -> FloodFillResult {
        match element {
            ProcessedElement::Way(way) => self.get_or_compute(way, timeout),
            _ => Arc::clone(empty_flood_fill_result()),
        }
    }

    /// Determines if a way element needs flood fill based on its tags.
    ///
    /// Mostly tag presence, so most values are cached whether read or not; the big
    /// polygons whose fill is never read are left out by `fill_goes_unread`.
    ///
    /// Covered cases:
    /// - building/building:part -> buildings::generate_buildings (includes bridge)
    /// - landuse -> landuse::generate_landuse
    /// - leisure -> leisure::generate_leisure
    /// - amenity -> amenities::generate_amenities
    /// - natural (except tree and tree_row) -> natural::generate_natural
    /// - highway with area=yes -> highways::generate_highways (area fill)
    /// - aeroway areas (aprons, runway and taxiway areas) -> highways::generate_aeroway
    fn way_needs_flood_fill(way: &ProcessedWay) -> bool {
        (way.tags.contains_key("building")
            || way.tags.contains_key("building:part")
            || way.tags.contains_key("landuse")
            || way.tags.contains_key("leisure")
            || way.tags.contains_key("amenity")
            || way
                .tags
                .get("natural")
                .map(|v| v != "tree" && v != "tree_row")
                .unwrap_or(false)
            // Highway areas (like pedestrian plazas) use flood fill when area=yes
            || (way.tags.contains_key("highway")
                && way.tags.get("area").map(|v| v == "yes").unwrap_or(false))
            // Aprons and other airport areas -> highways::generate_aeroway
            || aeroway_area(way).is_some()
            // Historic tomb polygons (e.g. tomb=pyramid)
            || way.tags.get("tomb").map(|v| v == "pyramid").unwrap_or(false)
            // Pier and breakwater areas -> waterfront
            || Self::is_waterfront(&way.tags)
            // Golf turf -> golf::generate_golf
            || crate::element_processing::golf::claims(&way.tags)
            // Grave fields -> cemetery::generate_cemetery
            || crate::element_processing::cemetery::claims(&way.tags)
            // Camp sites -> camp_sites::generate_camp_site
            || crate::element_processing::camp_sites::claims(&way.tags)
            // Solar farm areas -> power::generate_solar_farm
            || (way.tags.get("power").map(String::as_str) == Some("generator")
                && way.tags.get("generator:source").map(String::as_str) == Some("solar")))
            && !Self::fill_goes_unread(way)
    }

    /// Ways `process_element` hands to a branch that never reads their fill, and no pre-pass
    /// reads either. Residential and commercial landuse are the largest polygons around.
    fn fill_goes_unread(way: &ProcessedWay) -> bool {
        let tags = &way.tags;
        if ["building", "building:part", "highway", "power"]
            .iter()
            .any(|k| tags.contains_key(*k))
            || Self::is_waterfront(tags)
            || is_sealed_surface_way(way)
        {
            return false;
        }
        if let Some(landuse) = tags.get("landuse") {
            return crate::element_processing::LANDUSE_FROM_LAND_COVER.contains(&landuse.as_str());
        }
        if tags.contains_key("natural")
            && tags.get("amenity").map(String::as_str) != Some("fountain")
        {
            return false;
        }
        tags.get("amenity").is_some_and(|amenity| {
            !matches!(
                amenity.as_str(),
                "bicycle_parking" | "shelter" | "fountain" | "parking" | "grave_yard"
            )
        })
    }

    /// Relations `process_element` renders by filling each outer member: natural, landuse
    /// that paints ground, parks, piers and breakwaters.
    fn relation_fills_members(rel: &crate::osm_parser::ProcessedRelation) -> bool {
        RelationArea::of(&rel.tags).is_some_and(|area| area.fills_members(&rel.tags))
    }

    /// Piers, breakwaters and groynes, which the waterfront code fills as decks and mounds.
    fn is_waterfront(tags: &std::collections::HashMap<String, String>) -> bool {
        matches!(
            tags.get("man_made").map(String::as_str),
            Some("pier" | "breakwater" | "groyne")
        )
    }

    /// Collects all building footprint coordinates, filling in batches that are dropped
    /// after use. Call before elements are processed.
    /// Returns a memory-efficient bitmap of all (x, z) coordinates that are part of buildings.
    ///
    /// The bitmap uses only 1 bit per coordinate in the world bounds, compared to ~24 bytes
    /// per entry in a HashSet, reducing memory usage by ~200x for large worlds. A run takes
    /// it with the wall footprints, `collect_building_and_wall_footprints`.
    #[cfg(test)]
    pub fn collect_building_footprints(
        &self,
        elements: &[ProcessedElement],
        xzbbox: &XZBBox,
    ) -> BuildingFootprintBitmap {
        self.collect_footprints(elements, xzbbox, |_| true, None, None)
            .0
    }

    /// The footprints of the buildings whose walls come down to the ground: not a roof on
    /// posts, nor a part that starts above the street, which a road runs on under.
    #[cfg(test)]
    pub fn collect_wall_footprints(
        &self,
        elements: &[ProcessedElement],
        xzbbox: &XZBBox,
    ) -> BuildingFootprintBitmap {
        self.collect_footprints(elements, xzbbox, walls_to_ground, None, None)
            .0
    }

    /// Every building's footprint (`collect_building_footprints`) and, apart, those of the
    /// buildings whose walls come down to the ground (`collect_wall_footprints`), each
    /// building filled once for both. `ruins`, if given, gets the outlines the walls stand
    /// on, which the fills leave out.
    pub fn collect_building_and_wall_footprints(
        &self,
        elements: &[ProcessedElement],
        xzbbox: &XZBBox,
        ruins: Option<&mut BuildingFootprintBitmap>,
    ) -> (BuildingFootprintBitmap, BuildingFootprintBitmap) {
        let (all, walls) =
            self.collect_footprints(elements, xzbbox, |_| true, Some(walls_to_ground), ruins);
        (
            all,
            walls.unwrap_or_else(BuildingFootprintBitmap::new_empty),
        )
    }

    /// The footprints of the buildings `keep` lets through and, with `also`, apart, those of
    /// the buildings it lets through.
    fn collect_footprints(
        &self,
        elements: &[ProcessedElement],
        xzbbox: &XZBBox,
        keep: impl Fn(&std::collections::HashMap<String, String>) -> bool,
        also: Option<TagFilter>,
        mut ruins: Option<&mut BuildingFootprintBitmap>,
    ) -> (BuildingFootprintBitmap, Option<BuildingFootprintBitmap>) {
        let mut footprints = BuildingFootprintBitmap::new(xzbbox);
        let mut second = also.map(|_| BuildingFootprintBitmap::new(xzbbox));
        let wanted = |tags: &std::collections::HashMap<String, String>| {
            (keep(tags), also.is_some_and(|f| f(tags)))
        };

        // Relations first (outer fills, courtyards clear), ways second so courtyard buildings re-mark.
        for element in elements {
            if let ProcessedElement::Relation(rel) = element {
                let is_building = (rel.tags.contains_key("building")
                    || rel.tags.contains_key("building:part")
                    || rel.tags.get("type").map(|t| t.as_str()) == Some("building"))
                    && !crate::element_processing::buildings::is_underground_building(&rel.tags);
                let (first, apart) = wanted(&rel.tags);
                if !is_building || !(first || apart) {
                    continue;
                }
                // Each outer less the courtyards that cut it, so a keep mapped as an outer in
                // a courtyard, or another building standing in one, keeps its footprint.
                let outers = relation_rings(rel, ProcessedMemberRole::Outer, xzbbox);
                let courtyards = relation_rings(rel, ProcessedMemberRole::Inner, xzbbox);
                for (members, cutting) in hole_groups(&outers, &courtyards, |&p| p) {
                    let mut courtyard = CoordinateBitmap::new_empty();
                    let cells = cutting.iter().flat_map(|&i| courtyards[i].iter().copied());
                    if let Some(bounds) = points_bounds(cells) {
                        courtyard = CoordinateBitmap::new(&bounds);
                        for &i in &cutting {
                            for (x, z) in flood_fill_area(&courtyards[i], None) {
                                courtyard.set(x, z);
                            }
                        }
                    }
                    if let Some(mask) = ruins.as_deref_mut() {
                        for &i in &cutting {
                            mark_closed_outline(mask, &courtyards[i]);
                        }
                        for &o in &members {
                            mark_closed_outline(mask, &outers[o]);
                        }
                    }
                    for &o in &members {
                        for (x, z) in flood_fill_area(&outers[o], None) {
                            if !courtyard.contains(x, z) {
                                if first {
                                    footprints.set(x, z);
                                }
                                if let Some(second) = second.as_mut().filter(|_| apart) {
                                    second.set(x, z);
                                }
                            }
                        }
                    }
                }
            }
        }

        let buildings: Vec<(u64, bool, bool)> = elements
            .iter()
            .filter_map(|element| match element {
                ProcessedElement::Way(way)
                    if (way.tags.contains_key("building")
                        || way.tags.contains_key("building:part"))
                        && !crate::element_processing::buildings::is_underground_building(
                            &way.tags,
                        ) =>
                {
                    let (first, apart) = wanted(&way.tags);
                    (first || apart).then_some((way.id, first, apart))
                }
                _ => None,
            })
            .collect();
        for batch in buildings.chunks(PREPASS_BATCH) {
            let fills: Vec<Option<FloodFillResult>> = batch
                .par_iter()
                .map(|&(id, _, _)| self.transient_fill(id))
                .collect();
            // Each mask on a thread of its own.
            let mark = |bits: &mut BuildingFootprintBitmap,
                        wants: fn(&(u64, bool, bool)) -> bool| {
                for (fill, building) in fills.iter().zip(batch) {
                    if wants(building) {
                        for &(x, z) in fill.iter().flat_map(|f| f.iter()) {
                            bits.set(x, z);
                        }
                    }
                }
            };
            match second.as_mut() {
                Some(second) => {
                    rayon::join(|| mark(&mut footprints, |b| b.1), || mark(second, |b| b.2));
                }
                None => mark(&mut footprints, |b| b.1),
            }
            if let Some(mask) = ruins.as_deref_mut() {
                for &(id, _, _) in batch {
                    if let Some(way) = self.way_cache.get(&id) {
                        mark_closed_outline(mask, &way.ring);
                    }
                }
            }
        }

        (footprints, second)
    }

    /// Builds the sealed-surface mask: the road mask plus every cached footprint
    /// of a leisure, amenity or highway area that paves its ground, less the
    /// planted areas mapped inside paving.
    ///
    /// Returns `None` when no such area contributes a column the roads do not
    /// already own, so the caller can share the road mask instead of paying for a
    /// second full-world bitmap. Only fill sizes are kept between passes: each fill is made
    /// again, a bounded batch at a time, when its layer is applied.
    /// What a strip paved between a sidewalk and its road must not pave over: every mapped
    /// lawn, planting and paved area, and every hedge, fence and wall.
    /// The cells of the water OSM maps as areas, block for block where the land cover's
    /// grid is coarser: lakes, canals, docks, the water a multipolygon outlines less its
    /// islands. Nothing below ground.
    pub fn collect_water_areas(
        &self,
        elements: &[ProcessedElement],
        xzbbox: &XZBBox,
    ) -> CoordinateBitmap {
        let below = |tags: &std::collections::HashMap<String, String>| {
            tags.get("layer")
                .and_then(|l| l.trim().parse::<i32>().ok())
                .is_some_and(|l| l < 0)
        };
        let mut water = CoordinateBitmap::new(xzbbox);
        let mut any = false;
        for element in elements {
            let ProcessedElement::Relation(rel) = element else {
                continue;
            };
            if RelationArea::of(&rel.tags) != Some(RelationArea::Water) || below(&rel.tags) {
                continue;
            }
            let outers = relation_rings(rel, ProcessedMemberRole::Outer, xzbbox);
            let islands = relation_rings(rel, ProcessedMemberRole::Inner, xzbbox);
            let mut island = CoordinateBitmap::new_empty();
            if let Some(bounds) = points_bounds(islands.iter().flat_map(|r| r.iter().copied())) {
                island = CoordinateBitmap::new(&bounds);
                for ring in &islands {
                    for (x, z) in flood_fill_area(ring, None) {
                        island.set(x, z);
                    }
                }
            }
            for ring in &outers {
                for (x, z) in flood_fill_area(ring, None) {
                    if !island.contains(x, z) {
                        water.set(x, z);
                        any = true;
                    }
                }
            }
        }
        let ways: Vec<u64> = elements
            .iter()
            .filter_map(|element| match element {
                ProcessedElement::Way(way)
                    if (matches!(
                        way.tags.get("natural").map(String::as_str),
                        Some("water" | "bay")
                    ) || matches!(
                        way.tags.get("waterway").map(String::as_str),
                        Some("dock" | "riverbank")
                    ) || is_fountain_basin(&way.tags))
                        && !below(&way.tags)
                        && self.contains(way.id) =>
                {
                    Some(way.id)
                }
                _ => None,
            })
            .collect();
        for batch in ways.chunks(PREPASS_BATCH) {
            let fills: Vec<Option<FloodFillResult>> = batch
                .par_iter()
                .map(|&id| self.transient_fill(id))
                .collect();
            for fill in fills.iter().flatten() {
                for &(x, z) in fill.iter() {
                    water.set(x, z);
                    any = true;
                }
            }
        }
        if any {
            water
        } else {
            CoordinateBitmap::new_empty()
        }
    }

    pub fn collect_kerb_blockers(
        &self,
        elements: &[ProcessedElement],
        xzbbox: &XZBBox,
    ) -> CoordinateBitmap {
        let mut bits = CoordinateBitmap::new(xzbbox);
        // The areas' fills are made a batch at a time on every thread, as the other
        // pre-passes make theirs.
        let mut areas: Vec<u64> = Vec::new();
        for element in elements {
            let ProcessedElement::Way(w) = element else {
                continue;
            };
            if w.tags
                .get("barrier")
                .is_some_and(|b| b != "kerb" && b != "no")
            {
                for pair in w.nodes.windows(2) {
                    let (a, b) = (&pair[0], &pair[1]);
                    for (x, _, z) in crate::bresenham::bresenham_line(a.x, 0, a.z, b.x, 0, b.z) {
                        bits.set(x, z);
                    }
                }
            } else if self.contains(w.id) && (is_sealed_surface_way(w) || is_planted_way(w)) {
                areas.push(w.id);
            }
        }
        for batch in areas.chunks(PREPASS_BATCH) {
            let fills: Vec<Option<FloodFillResult>> = batch
                .par_iter()
                .map(|&id| self.transient_fill(id))
                .collect();
            for &(x, z) in fills.iter().flatten().flat_map(|f| f.iter()) {
                bits.set(x, z);
            }
        }
        bits
    }

    pub fn collect_sealed_surfaces(
        &self,
        elements: &[ProcessedElement],
        roads: &RoadMaskBitmap,
    ) -> Option<SealedSurfaceBitmap> {
        let mut planted_ids: Vec<u64> = Vec::new();
        let mut sealed_ids: Vec<(u64, bool)> = Vec::new();
        // Turf multipolygons seal their outers, reopen their own holes, then golf ways seal theirs.
        let mut turf_outers: fnv::FnvHashSet<u64> = Default::default();
        let mut turf_holes: Vec<u64> = Vec::new();
        for element in elements {
            if let ProcessedElement::Relation(r) = element {
                if crate::element_processing::golf::is_managed(&r.tags) {
                    for m in r.members.iter().filter(|m| self.contains(m.way.id)) {
                        match m.role {
                            ProcessedMemberRole::Outer => {
                                sealed_ids.push((m.way.id, false));
                                turf_outers.insert(m.way.id);
                            }
                            ProcessedMemberRole::Inner => turf_holes.push(m.way.id),
                            ProcessedMemberRole::Part => {}
                        }
                    }
                }
                // Parking lots mapped as multipolygons pave their outers like the closed ways,
                // yielding to lawns inside; their holes, which the fill leaves out, open again
                // as a lawn inside would.
                if RelationArea::of(&r.tags) == Some(RelationArea::Parking) {
                    for m in r.members.iter().filter(|m| self.contains(m.way.id)) {
                        match m.role {
                            ProcessedMemberRole::Outer => sealed_ids.push((m.way.id, true)),
                            ProcessedMemberRole::Inner => planted_ids.push(m.way.id),
                            ProcessedMemberRole::Part => {}
                        }
                    }
                }
                continue;
            }
            let ProcessedElement::Way(w) = element else {
                continue;
            };
            if !self.contains(w.id) {
                continue;
            }
            if is_sealed_surface_way(w) {
                sealed_ids.push((w.id, paving_yields_to_nested_areas(w)));
            } else if is_planted_way(w) {
                planted_ids.push(w.id);
            }
        }

        // A tagged area whose fill came back empty (degenerate ring, fill timeout) or that
        // sits entirely on columns the roads already own would clone a full second bitmap
        // for nothing, so bail out before allocating.
        let off_roads = AtomicBool::new(false);
        let sealed_lens: Vec<Option<usize>> = sealed_ids
            .par_iter()
            .map(|&(id, _)| {
                let fill = self.transient_fill(id)?;
                if !off_roads.load(Ordering::Relaxed)
                    && fill.iter().any(|&(x, z)| roads.is_unset_in_bounds(x, z))
                {
                    off_roads.store(true, Ordering::Relaxed);
                }
                Some(fill.len())
            })
            .collect();
        if !off_roads.into_inner() {
            return None;
        }
        // (cells, paved, way id)
        let mut layers: Vec<(usize, bool, u64)> = Vec::new();
        let mut managed: Vec<(usize, bool, u64)> = Vec::new();
        let mut turf: Vec<(usize, bool, u64)> = Vec::new();
        for (&(id, yields), len) in sealed_ids.iter().zip(sealed_lens) {
            match len {
                Some(len) if yields => layers.push((len, true, id)),
                Some(len) if turf_outers.contains(&id) => turf.push((len, true, id)),
                Some(len) => managed.push((len, true, id)),
                None => {}
            }
        }

        // Anything as large as all the paving changes nothing, so planted areas that big are
        // dropped as soon as their size is known.
        let largest = layers.iter().map(|l| l.0).max().unwrap_or(0);
        if largest > 0 {
            let planted_lens: Vec<Option<usize>> = planted_ids
                .par_iter()
                .map(|&id| self.transient_fill(id).map(|f| f.len()))
                .collect();
            layers.extend(
                planted_ids
                    .iter()
                    .zip(planted_lens)
                    .filter_map(|(&id, len)| {
                        len.filter(|&len| len < largest).map(|len| (len, false, id))
                    }),
            );
        }

        // Largest first, so each column takes the state of the smallest area over it; paving
        // wins a tie. The other sealed areas pave their whole footprint after that.
        layers.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
        layers.extend(turf);
        layers.extend(turf_holes.iter().map(|&id| (0, false, id)));
        layers.extend(managed);

        let mut mask = roads.clone();
        let mut rest = &layers[..];
        while !rest.is_empty() {
            let mut cells = 0;
            let n = rest
                .iter()
                .take_while(|l| {
                    cells += l.0;
                    cells <= PREPASS_BATCH_CELLS
                })
                .count()
                .max(1);
            let (batch, tail) = rest.split_at(n);
            let fills: Vec<Option<FloodFillResult>> = batch
                .par_iter()
                .map(|&(_, _, id)| self.transient_fill(id))
                .collect();
            for (&(_, paved, _), fill) in batch.iter().zip(fills) {
                for &(x, z) in fill.iter().flat_map(|f| f.iter()) {
                    if paved {
                        mask.set(x, z);
                    } else if !roads.contains(x, z) {
                        mask.clear(x, z);
                    }
                }
            }
            rest = tail;
        }

        Some(mask)
    }

    /// Removes a way's cached flood fill result, freeing memory.
    ///
    /// Call this after processing an element to release its cached data.
    pub fn remove_way(&mut self, way_id: u64) {
        self.way_cache.remove(&way_id);
    }
}

impl Default for FloodFillCache {
    fn default() -> Self {
        Self::new()
    }
}

/// A relation's inner rings with their bounds, gathered once for all its outer rings.
pub struct InnerRings<'a> {
    rings: Vec<(&'a ProcessedWay, Bounds)>,
}

impl<'a> InnerRings<'a> {
    pub fn of(rel: &'a crate::osm_parser::ProcessedRelation) -> Self {
        let rings = rel
            .members
            .iter()
            .filter(|m| m.role == ProcessedMemberRole::Inner)
            .filter_map(|m| Some((m.way.as_ref(), ring_bounds(&m.way.nodes, node_xz)?)))
            .collect();
        Self { rings }
    }
}

/// The holes inner rings cut in an outer ring: the cells inside them, and their outlines.
pub struct Holes {
    cells: CoordinateBitmap,
    edges: CoordinateBitmap,
}

impl Holes {
    /// Whether a cell lies inside a hole. The outline stays with the area, as its edge.
    pub fn contains(&self, x: i32, z: i32) -> bool {
        self.cells.contains(x, z)
    }

    /// Whether a cell lies inside a hole or on its outline, where no edge of the outer ring
    /// may run, as one clipped along the world edge across a hole would.
    pub fn covers(&self, x: i32, z: i32) -> bool {
        self.cells.contains(x, z) || self.edges.contains(x, z)
    }
}

/// Whether a cell lies inside a hole.
pub fn in_hole(holes: Option<&Holes>, x: i32, z: i32) -> bool {
    holes.is_some_and(|h| h.contains(x, z))
}

/// Whether an edge of the outer ring at a cell would run through a hole.
pub fn edge_in_hole(holes: Option<&Holes>, x: i32, z: i32) -> bool {
    holes.is_some_and(|h| h.covers(x, z))
}

/// A fill less the cells inside its holes, for the callers that need the cells as a list.
/// Copies only when there are holes.
pub fn without_holes(fill: &FloodFillResult, holes: Option<&Holes>) -> FloodFillResult {
    match holes {
        Some(h) => Arc::new(
            fill.iter()
                .copied()
                .filter(|&(x, z)| !h.contains(x, z))
                .collect(),
        ),
        None => Arc::clone(fill),
    }
}

pub fn node_xz(node: &crate::osm_parser::ProcessedNode) -> (i32, i32) {
    (node.x, node.z)
}

type Bounds = (i32, i32, i32, i32);

fn ring_bounds<T>(ring: &[T], xz: impl Fn(&T) -> (i32, i32)) -> Option<Bounds> {
    let (x, z) = xz(ring.first()?);
    Some(
        ring.iter()
            .map(xz)
            .fold((x, z, x, z), |(x0, z0, x1, z1), (x, z)| {
                (x0.min(x), z0.min(z), x1.max(x), z1.max(z))
            }),
    )
}

/// Whether most vertices of `ring` lie inside `around`, as an island's lie inside its lake.
pub fn mostly_inside<T>(ring: &[T], around: &[T], xz: impl Fn(&T) -> (i32, i32) + Copy) -> bool {
    match (ring_bounds(ring, xz), ring_bounds(around, xz)) {
        (Some(r), Some(a)) => vertices_inside(ring, r, around, a, xz),
        _ => false,
    }
}

fn vertices_inside<T>(
    ring: &[T],
    (rx0, rz0, rx1, rz1): Bounds,
    around: &[T],
    (ax0, az0, ax1, az1): Bounds,
    xz: impl Fn(&T) -> (i32, i32),
) -> bool {
    // A ring inside another fits in its bounds, which spares the big rings a vertex test.
    if around.len() < 3 || rx0 < ax0 - 1 || rz0 < az0 - 1 || rx1 > ax1 + 1 || rz1 > az1 + 1 {
        return false;
    }
    // A vertex on the other ring's outline counts as neither: an island touching its hole,
    // or both rings clipped along the same world edge.
    let (mut inside, mut outside) = (0usize, 0usize);
    for p in ring {
        let (x, z) = xz(p);
        let (mut hit, mut on_edge) = (false, false);
        let mut j = around.len() - 1;
        for i in 0..around.len() {
            let ((ax, az), (bx, bz)) = (xz(&around[i]), xz(&around[j]));
            j = i;
            let cross = (bx - ax) as i64 * (z - az) as i64 - (bz - az) as i64 * (x - ax) as i64;
            if cross == 0
                && (ax.min(bx)..=ax.max(bx)).contains(&x)
                && (az.min(bz)..=az.max(bz)).contains(&z)
            {
                on_edge = true;
                break;
            }
            if (az > z) != (bz > z)
                && (x as f64) < (bx - ax) as f64 * (z - az) as f64 / (bz - az) as f64 + ax as f64
            {
                hit = !hit;
            }
        }
        match (on_edge, hit) {
            (true, _) => {}
            (false, true) => inside += 1,
            (false, false) => outside += 1,
        }
    }
    inside > outside
}

/// Outer rings grouped by the inner rings that cut them, as (outers, cutting inners) index
/// lists. An outer ring inside an inner one, an island in a lake's hole, is not cut by it,
/// so it fills again. Usually there is one group with every inner ring.
pub fn hole_groups<T, R: AsRef<[T]>>(
    outers: &[R],
    inners: &[R],
    xz: impl Fn(&T) -> (i32, i32) + Copy,
) -> Vec<(Vec<usize>, Vec<usize>)> {
    let inner_bounds: Vec<Option<Bounds>> =
        inners.iter().map(|r| ring_bounds(r.as_ref(), xz)).collect();
    let mut groups: Vec<(Vec<usize>, Vec<usize>)> = Vec::new();
    for (o, outer) in outers.iter().enumerate() {
        let outer = outer.as_ref();
        let bounds = ring_bounds(outer, xz);
        let cutting: Vec<usize> = (0..inners.len())
            .filter(|&i| match (bounds, inner_bounds[i]) {
                (Some(ob), Some(ib)) => !vertices_inside(outer, ob, inners[i].as_ref(), ib, xz),
                _ => true,
            })
            .collect();
        match groups.iter_mut().find(|(_, c)| *c == cutting) {
            Some((members, _)) => members.push(o),
            None => groups.push((vec![o], cutting)),
        }
    }
    groups
}

fn points_bounds(mut points: impl Iterator<Item = (i32, i32)>) -> Option<XZBBox> {
    let (x, z) = points.next()?;
    let (x0, z0, x1, z1) = points.fold((x, z, x, z), |(x0, z0, x1, z1), (x, z)| {
        (x0.min(x), z0.min(z), x1.max(x), z1.max(z))
    });
    XZBBox::rect_from_min_max(x0, z0, x1, z1).ok()
}

/// A fountain's basin mapped as an area, which a point fountain inside it does not repeat.
fn is_fountain_basin(tags: &std::collections::HashMap<String, String>) -> bool {
    tags.get("amenity").is_some_and(|a| a == "fountain")
        && !tags
            .get("fountain")
            .is_some_and(|f| f.split(';').any(|v| v.trim() == "splash_pad"))
}

/// What of a mapped feature measured trees keep clear of.
enum KeptWater {
    /// Water filling the area: a swimming pool, a pond, lake or river mapped as an
    /// area, a reservoir, covered or not.
    Area,
    /// A fountain, as far as its model reaches.
    Fountain,
    /// A stream, river or ditch drawn along its line, this many blocks either side.
    Channel(i32),
}

fn kept_water(
    tags: &std::collections::HashMap<String, String>,
    scale: f64,
    channel_width_cap: Option<i32>,
) -> Option<KeptWater> {
    use crate::element_processing::waterways;
    let is = |k: &str, v: &str| tags.get(k).is_some_and(|t| t == v);
    if is("amenity", "fountain") {
        return Some(KeptWater::Fountain);
    }
    if is("leisure", "swimming_pool")
        || is("natural", "water")
        || tags.contains_key("water")
        || is("landuse", "reservoir")
        || is("man_made", "reservoir_covered")
        || is("waterway", "riverbank")
        || is("waterway", "dock")
    {
        return Some(KeptWater::Area);
    }
    let kind = tags.get("waterway")?;
    (waterways::is_channel_waterway(kind) && !waterways::is_underground_waterway(tags)).then(|| {
        // As `create_water_channel` draws it around each point of the line.
        let width = waterways::capped_waterway_width(kind, tags, scale, channel_width_cap);
        KeptWater::Channel(width / 2 + 1)
    })
}

/// The columns of mapped water that measured trees keep clear of, and `margin`
/// blocks around them: pools (the survey's own among them), ponds, lakes and
/// rivers mapped as areas, reservoirs, covered ones too, streams and ditches as
/// wide as they are drawn, and fountains, as far as the model stamped for each
/// reaches. A lake's islands are not water. `None` when the area has none.
pub fn collect_tree_keep_clear(
    elements: &[ProcessedElement],
    xzbbox: &XZBBox,
    scale: f64,
    channel_width_cap: Option<i32>,
    margin: i32,
    room: Option<&dyn Fn(i32, i32) -> crate::structures::fountain::Room>,
) -> Option<CoordinateBitmap> {
    use crate::structures::fountain;
    let mut keep = CoordinateBitmap::new(xzbbox);
    let mut mark = |x: i32, z: i32, r: i32| {
        for dx in -r..=r {
            for dz in -r..=r {
                keep.set(x + dx, z + dz);
            }
        }
    };
    // As `generate_fountain` picks it where the room is known, else as far as any could reach.
    let point_fountain = |mark: &mut dyn FnMut(i32, i32, i32),
                          tags: &std::collections::HashMap<String, String>,
                          x: i32,
                          z: i32| match room {
        Some(room) => {
            for (cx, cz) in fountain::node_columns(tags, x, z, scale, room) {
                mark(cx, cz, margin);
            }
        }
        None => mark(x, z, fountain::node_reach_bound(tags, scale) + margin),
    };
    for element in elements {
        let Some(kind) = kept_water(element.tags(), scale, channel_width_cap) else {
            continue;
        };
        match (element, kind) {
            (ProcessedElement::Node(n), KeptWater::Fountain) => {
                point_fountain(&mut mark, &n.tags, n.x, n.z)
            }
            (ProcessedElement::Node(_), _) => {}
            (ProcessedElement::Way(w), KeptWater::Channel(half)) => {
                let r = half + margin;
                for pair in w.nodes.windows(2) {
                    let (a, b) = (pair[0].xz(), pair[1].xz());
                    // A long river runs far past the area; only what can reach it counts.
                    if a.x.max(b.x) + r < xzbbox.min_x()
                        || a.x.min(b.x) - r > xzbbox.max_x()
                        || a.z.max(b.z) + r < xzbbox.min_z()
                        || a.z.min(b.z) - r > xzbbox.max_z()
                    {
                        continue;
                    }
                    for (x, _, z) in bresenham_line(a.x, 0, a.z, b.x, 0, b.z) {
                        mark(x, z, r);
                    }
                }
            }
            // As `generate_fountain` builds it: at its first node, as a point.
            (ProcessedElement::Way(w), KeptWater::Fountain) if w.nodes.len() < 3 => {
                if let Some(n) = w.nodes.first() {
                    point_fountain(&mut mark, &w.tags, n.x, n.z);
                }
            }
            (ProcessedElement::Way(w), kind) => {
                let ring = crate::clipping::clip_way_to_bbox(&w.nodes, xzbbox);
                let coords: Vec<(i32, i32)> = ring.iter().map(|n| (n.x, n.z)).collect();
                let mut cells = flood_fill_area(&coords, None);
                // An area fountain stays inside its outline, its ring included.
                if matches!(kind, KeptWater::Fountain) {
                    cells = fountain::with_ring(&cells, &coords);
                }
                for (x, z) in cells {
                    mark(x, z, margin);
                }
            }
            // A waterway relation's channels are drawn from its member ways.
            (ProcessedElement::Relation(_), KeptWater::Channel(_)) => {}
            (ProcessedElement::Relation(rel), _) => {
                let outers = relation_rings(rel, ProcessedMemberRole::Outer, xzbbox);
                let inners = relation_rings(rel, ProcessedMemberRole::Inner, xzbbox);
                for (members, cutting) in hole_groups(&outers, &inners, |&p| p) {
                    let holes: Vec<(i32, i32)> = cutting
                        .iter()
                        .flat_map(|&i| flood_fill_area(&inners[i], None))
                        .collect();
                    let mut island = CoordinateBitmap::new_empty();
                    if let Some(bounds) = points_bounds(holes.iter().copied()) {
                        island = CoordinateBitmap::new(&bounds);
                        for &(x, z) in &holes {
                            island.set(x, z);
                        }
                    }
                    for &o in &members {
                        let cells: Vec<(i32, i32)> = flood_fill_area(&outers[o], None)
                            .into_iter()
                            .filter(|&(x, z)| !island.contains(x, z))
                            .collect();
                        for (x, z) in cells {
                            mark(x, z, margin);
                        }
                    }
                }
            }
        }
    }
    (!keep.is_empty()).then_some(keep)
}

/// A relation's merged, clipped, closed rings of one role.
pub(crate) fn relation_rings(
    rel: &crate::osm_parser::ProcessedRelation,
    role: ProcessedMemberRole,
    xzbbox: &XZBBox,
) -> Vec<Vec<(i32, i32)>> {
    let mut closed = Vec::new();
    let mut rings: Vec<Vec<crate::osm_parser::ProcessedNode>> = rel
        .members
        .iter()
        .filter(|m| m.role == role)
        .map(|m| m.way.nodes.clone())
        .collect();
    crate::element_processing::merge_way_segments(&mut rings);

    for ring in rings {
        let ring = crate::clipping::clip_way_to_bbox(&ring, xzbbox);
        if ring.len() < 4 {
            continue;
        }
        let mut coords: Vec<(i32, i32)> = ring.iter().map(|n| (n.x, n.z)).collect();
        if coords.first() != coords.last() {
            let (fx, fz) = coords[0];
            let (lx, lz) = *coords.last().unwrap();
            if (fx - lx).abs() <= 1 && (fz - lz).abs() <= 1 {
                coords.push((fx, fz));
            } else {
                continue;
            }
        }
        closed.push(coords);
    }
    closed
}

/// `--threads`: the global Rayon pool with exactly `threads` workers, over RAYON_NUM_THREADS.
pub fn configure_rayon_threads(threads: usize) {
    let _ = rayon::ThreadPoolBuilder::new()
        .num_threads(threads.max(1))
        .build_global();
}

/// Configures the global Rayon thread pool with a CPU usage cap.
///
/// Call this once at startup before any parallel operations.
///
/// # Arguments
/// * `cpu_fraction` - Fraction of available cores to use (e.g., 0.9 for 90%).
///   Values are clamped to the range [0.1, 1.0].
pub fn configure_rayon_thread_pool(cpu_fraction: f64) {
    // Respect an explicit RAYON_NUM_THREADS override (benchmarking / power users);
    // leaving the global pool unbuilt lets rayon honor the env var.
    if std::env::var_os("RAYON_NUM_THREADS").is_some() {
        return;
    }

    // Clamp cpu_fraction to valid range
    let cpu_fraction = cpu_fraction.clamp(0.1, 1.0);

    let available_cores = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4);

    let target_threads = ((available_cores as f64) * cpu_fraction).floor() as usize;
    let target_threads = target_threads.max(1); // At least 1 thread

    // Only configure if we haven't already (this can only be called once)
    match rayon::ThreadPoolBuilder::new()
        .num_threads(target_threads)
        .build_global()
    {
        Ok(()) => {
            // Successfully configured (silent to avoid cluttering output)
        }
        Err(_) => {
            // Thread pool already configured
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::osm_parser::ProcessedNode;
    use std::collections::HashMap;

    // Found through its chunks, a column is held exactly when some mask holds it.
    #[test]
    fn held_columns_answer_as_their_masks_do() {
        let mask = |x0: i32, z0: i32, x1: i32, z1: i32, step: i32| {
            let mut m = CoordinateBitmap::new(&XZBBox::rect_from_min_max(x0, z0, x1, z1).unwrap());
            for x in (x0..=x1).step_by(step as usize) {
                for z in z0..=z1 {
                    m.set(x, z);
                }
            }
            m
        };
        let masks = vec![
            mask(-40, -7, -3, 30, 2),
            mask(-20, 10, 15, 12, 1),
            mask(100, 100, 101, 140, 1),
            CoordinateBitmap::new(&XZBBox::rect_from_min_max(0, 0, 3, 3).unwrap()),
        ];
        let brute: Vec<CoordinateBitmap> = masks
            .iter()
            .map(|m| CoordinateBitmap {
                bits: m.bits.clone(),
                ..*m
            })
            .collect();
        let held = HeldColumns::new(masks).unwrap();
        for x in -60..160 {
            for z in -30..160 {
                assert_eq!(
                    held.contains(x, z),
                    brute.iter().any(|m| m.contains(x, z)),
                    "{x} {z}"
                );
            }
        }
        assert!(HeldColumns::new(Vec::new()).is_none());
    }

    /// A row read at once gives what `contains` gives cell by cell, past the edges too.
    #[test]
    fn row_bits_read_as_contains_does() {
        let bbox = XZBBox::rect_from_min_max(-13, -5, 57, 20).unwrap();
        let mut bitmap = CoordinateBitmap::new(&bbox);
        for z in -5..=20i32 {
            for x in -13..=57 {
                if (x * 7 + z * 13).rem_euclid(5) == 0 || x == -13 || x == 57 {
                    bitmap.set(x, z);
                }
            }
        }
        for z in -7..=22 {
            for x0 in -50..=60 {
                for n in [0, 1, 7, 22, 32] {
                    let want = (0..n).fold(0u32, |w, i| {
                        w | (u32::from(bitmap.contains(x0 + i as i32, z)) << i)
                    });
                    assert_eq!(bitmap.row_bits(x0, z, n), want, "x0={x0} z={z} n={n}");
                }
            }
        }
        assert_eq!(CoordinateBitmap::new_empty().row_bits(0, 0, 32), 0);
    }

    #[test]
    fn coarse_mask_marks_cells_and_finds_them_nearby() {
        let bbox = XZBBox::rect_from_min_max(-10, -10, 90, 70).unwrap();
        let mut mask = CoarseMask::new(&bbox);
        assert!(!mask.contains(0, 0));
        mask.set(1, 2);
        // Cells sit on the world grid: the whole cell is marked, its neighbours are not.
        assert!(mask.contains(0, 0) && mask.contains(3, 3));
        assert!(!mask.contains(4, 2) && !mask.contains(-1, 2));
        // Windows are in world-grid cells: (15, 2) is in cell (3, 0), (16, 2) in (4, 0).
        assert!(mask.any_in((0, 6), (-3, 3)) && !mask.any_in((1, 7), (-3, 3)));
        assert_eq!(CoarseMask::cell_index(15), 3);
        assert_eq!(CoarseMask::cell_index(-1), -1);
        // A box with another corner sees the same cells.
        let shifted = XZBBox::rect_from_min_max(-7, -3, 40, 40).unwrap();
        let mut other = CoarseMask::new(&shifted);
        other.set(1, 2);
        assert!(other.contains(0, 0) && other.contains(3, 3) && !other.contains(-1, 2));
        // Outside the box nothing is marked or found.
        mask.set(500, 500);
        assert!(!mask.contains(500, 500));
        mask.set(90, 70);
        assert!(mask.contains(90, 70));
    }

    fn way(points: &[(i32, i32)]) -> ProcessedWay {
        ProcessedWay {
            id: 1,
            nodes: points
                .iter()
                .map(|&(x, z)| ProcessedNode {
                    id: 0,
                    tags: Default::default(),
                    x,
                    z,
                })
                .collect(),
            tags: HashMap::new(),
        }
    }

    #[test]
    fn a_ring_past_the_cap_is_oversized() {
        assert!(is_oversized_ring(&way(&[
            (0, 0),
            (6000, 0),
            (6000, 6000),
            (0, 6000),
            (0, 0)
        ])));
    }

    #[test]
    fn an_open_way_is_never_oversized() {
        // A ridge or cliff traced as a line fills to nothing by design, however far it runs.
        assert!(!is_oversized_ring(&way(&[
            (0, 0),
            (6000, 2000),
            (3000, 6000),
            (6000, 6000)
        ])));
    }

    #[test]
    fn a_thin_sliver_ring_is_not_oversized() {
        assert!(!is_oversized_ring(&way(&[
            (0, 0),
            (400, 0),
            (400, 1),
            (0, 1),
            (0, 0)
        ])));
    }

    #[test]
    fn a_normal_ring_is_not_oversized() {
        assert!(!is_oversized_ring(&way(&[
            (0, 0),
            (300, 0),
            (300, 300),
            (0, 300),
            (0, 0)
        ])));
    }

    fn tagged_way(id: u64, points: &[(i32, i32)], tags: &[(&str, &str)]) -> ProcessedWay {
        let mut w = way(points);
        w.id = id;
        w.tags = tags
            .iter()
            .map(|&(k, v)| (k.to_string(), v.to_string()))
            .collect();
        w
    }

    #[test]
    fn a_road_stops_at_walls_on_the_ground_and_at_water_block_for_block() {
        let xzbbox = XZBBox::rect_from_min_max(0, 0, 99, 99).unwrap();
        let square = |id, (x0, z0): (i32, i32), side: i32, tags: &[(&str, &str)]| {
            let (x1, z1) = (x0 + side, z0 + side);
            ProcessedElement::Way(tagged_way(
                id,
                &[(x0, z0), (x1, z0), (x1, z1), (x0, z1), (x0, z0)],
                tags,
            ))
        };
        let elements = vec![
            square(1, (0, 0), 10, &[("building", "house")]),
            square(2, (20, 0), 10, &[("building", "roof")]),
            square(
                3,
                (40, 0),
                10,
                &[("building:part", "yes"), ("min_level", "1")],
            ),
            square(4, (0, 40), 20, &[("natural", "water"), ("water", "canal")]),
            square(5, (40, 40), 20, &[("natural", "water"), ("layer", "-1")]),
        ];
        let cache = FloodFillCache::precompute(&elements, None);
        let walls = cache.collect_wall_footprints(&elements, &xzbbox);
        assert!(walls.contains(5, 5));
        assert!(!walls.contains(25, 5), "a roof on posts");
        assert!(!walls.contains(45, 5), "a part over the street");
        // Every building still has its footprint for the rest.
        let all = cache.collect_building_footprints(&elements, &xzbbox);
        assert!(all.contains(25, 5) && all.contains(45, 5));
        let water = cache.collect_water_areas(&elements, &xzbbox);
        assert!(water.contains(10, 50));
        assert!(!water.contains(50, 50), "water underground");
        assert!(!water.contains(30, 50));
    }

    #[test]
    fn sealed_surfaces_cover_pitches_and_keep_the_roads() {
        let xzbbox = XZBBox::rect_from_min_max(0, 0, 99, 99).unwrap();
        let pitch = tagged_way(
            7,
            &[(10, 10), (30, 10), (30, 25), (10, 25), (10, 10)],
            &[("leisure", "pitch"), ("sport", "basketball")],
        );
        let meadow = tagged_way(
            8,
            &[(50, 50), (70, 50), (70, 70), (50, 70), (50, 50)],
            &[("landuse", "meadow")],
        );
        let elements = vec![ProcessedElement::Way(pitch), ProcessedElement::Way(meadow)];

        let cache = FloodFillCache::precompute(&elements, None);
        let mut roads = RoadMaskBitmap::new(&xzbbox);
        roads.set(80, 80);

        let sealed = cache
            .collect_sealed_surfaces(&elements, &roads)
            .expect("a pitch is a sealed surface");

        assert!(sealed.contains(80, 80), "road columns stay marked");
        assert!(sealed.contains(20, 17), "the pitch interior is sealed");
        assert!(!sealed.contains(60, 60), "a meadow is not a sealed surface");
        assert!(!sealed.contains(5, 5), "untouched ground stays open");
    }

    #[test]
    fn a_fairway_multipolygon_reopens_only_its_holes() {
        use crate::osm_parser::{ProcessedMember, ProcessedRelation};
        let xzbbox = XZBBox::rect_from_min_max(0, 0, 99, 99).unwrap();
        let ring = |id, (x0, z0): (i32, i32), side: i32, tags: &[(&str, &str)]| {
            let (x1, z1) = (x0 + side, z0 + side);
            tagged_way(
                id,
                &[(x0, z0), (x1, z0), (x1, z1), (x0, z1), (x0, z0)],
                tags,
            )
        };
        let member = |role, way| ProcessedMember {
            role,
            way: Arc::new(way),
        };
        let fairway = ProcessedRelation {
            id: 9,
            tags: [("golf".to_string(), "fairway".to_string())].into(),
            members: vec![
                member(ProcessedMemberRole::Outer, ring(1, (0, 0), 80, &[])),
                member(ProcessedMemberRole::Inner, ring(2, (10, 10), 10, &[])),
                // A green mapped as its own way and used as the fairway's hole.
                member(
                    ProcessedMemberRole::Inner,
                    ring(3, (40, 40), 10, &[("golf", "green")]),
                ),
            ],
        };
        let elements = vec![
            ProcessedElement::Relation(fairway.clone()),
            ProcessedElement::Way(fairway.members[2].way.as_ref().clone()),
            // Turf mapped over the fairway as landuse does not open it.
            ProcessedElement::Way(ring(4, (60, 10), 10, &[("landuse", "grass")])),
        ];
        let cache = FloodFillCache::precompute(&elements, None);
        let roads = RoadMaskBitmap::new(&xzbbox);
        let sealed = cache.collect_sealed_surfaces(&elements, &roads).unwrap();

        assert!(sealed.contains(30, 30), "the fairway is sealed");
        assert!(!sealed.contains(15, 15), "its hole is given back");
        assert!(sealed.contains(45, 45), "a green in a hole stays sealed");
        assert!(
            sealed.contains(65, 15),
            "a lawn on the fairway stays sealed"
        );
    }

    #[test]
    fn a_lot_multipolygon_reopens_its_holes() {
        use crate::osm_parser::{ProcessedMember, ProcessedRelation};
        let xzbbox = XZBBox::rect_from_min_max(0, 0, 99, 99).unwrap();
        let ring = |id, (x0, z0): (i32, i32), side: i32| {
            let (x1, z1) = (x0 + side, z0 + side);
            tagged_way(id, &[(x0, z0), (x1, z0), (x1, z1), (x0, z1), (x0, z0)], &[])
        };
        let member = |role, way| ProcessedMember {
            role,
            way: Arc::new(way),
        };
        let lot = ProcessedRelation {
            id: 9,
            tags: [("type", "multipolygon"), ("amenity", "parking")]
                .iter()
                .map(|&(k, v)| (k.to_string(), v.to_string()))
                .collect(),
            members: vec![
                member(ProcessedMemberRole::Outer, ring(1, (0, 0), 80)),
                // The supermarket standing in the lot.
                member(ProcessedMemberRole::Inner, ring(2, (10, 10), 20)),
            ],
        };
        let elements = vec![ProcessedElement::Relation(lot)];
        let cache = FloodFillCache::precompute(&elements, None);
        let mut roads = RoadMaskBitmap::new(&xzbbox);
        roads.set(15, 15);
        let sealed = cache.collect_sealed_surfaces(&elements, &roads).unwrap();

        assert!(sealed.contains(50, 50), "the lot is paved");
        assert!(!sealed.contains(20, 20), "its hole is given back");
        assert!(sealed.contains(15, 15), "a road through the hole stays");
    }

    #[test]
    fn a_lawn_inside_paving_keeps_its_ground_but_not_inside_a_pitch() {
        let xzbbox = XZBBox::rect_from_min_max(0, 0, 99, 99).unwrap();
        let square = |id, (x0, z0): (i32, i32), side: i32, tags: &[(&str, &str)]| {
            let (x1, z1) = (x0 + side, z0 + side);
            ProcessedElement::Way(tagged_way(
                id,
                &[(x0, z0), (x1, z0), (x1, z1), (x0, z1), (x0, z0)],
                tags,
            ))
        };
        let elements = vec![
            square(1, (0, 0), 40, &[("amenity", "parking")]),
            square(2, (10, 10), 10, &[("landuse", "grass")]),
            // A car park inside the lawn is paved again.
            square(3, (12, 12), 3, &[("amenity", "parking")]),
            square(4, (50, 50), 40, &[("leisure", "pitch")]),
            square(5, (60, 60), 10, &[("landuse", "grass")]),
            // Bigger than all the paving, so it cannot open any of it.
            square(6, (0, 0), 60, &[("landuse", "meadow")]),
        ];

        let cache = FloodFillCache::precompute(&elements, None);
        let mut roads = RoadMaskBitmap::new(&xzbbox);
        roads.set(18, 15);
        let sealed = cache.collect_sealed_surfaces(&elements, &roads).unwrap();

        assert!(
            sealed.contains(30, 30),
            "the car park around the lawn stays paved"
        );
        assert!(
            !sealed.contains(17, 17),
            "the lawn inside the car park keeps its ground"
        );
        assert!(
            sealed.contains(13, 13),
            "paving inside the lawn is paved again"
        );
        assert!(
            sealed.contains(18, 15),
            "a road across the lawn stays sealed"
        );
        assert!(sealed.contains(65, 65), "a pitch keeps its whole footprint");
    }

    #[test]
    fn nothing_to_seal_shares_the_road_mask() {
        let xzbbox = XZBBox::rect_from_min_max(0, 0, 99, 99).unwrap();
        let elements = vec![ProcessedElement::Way(tagged_way(
            9,
            &[(10, 10), (30, 10), (30, 25), (10, 25), (10, 10)],
            &[("landuse", "forest")],
        ))];

        let cache = FloodFillCache::precompute(&elements, None);
        let roads = RoadMaskBitmap::new(&xzbbox);

        assert!(
            cache.collect_sealed_surfaces(&elements, &roads).is_none(),
            "a second full-world bitmap must not be allocated for nothing"
        );
    }

    #[test]
    fn a_pitch_the_roads_already_own_shares_the_road_mask() {
        let xzbbox = XZBBox::rect_from_min_max(0, 0, 99, 99).unwrap();
        let elements = vec![ProcessedElement::Way(tagged_way(
            11,
            &[(10, 10), (30, 10), (30, 25), (10, 25), (10, 10)],
            &[("leisure", "pitch")],
        ))];

        let cache = FloodFillCache::precompute(&elements, None);
        let mut roads = RoadMaskBitmap::new(&xzbbox);
        for x in 5..=35 {
            for z in 5..=30 {
                roads.set(x, z);
            }
        }

        assert!(
            cache.collect_sealed_surfaces(&elements, &roads).is_none(),
            "the pitch adds no column, so the road mask is already the answer"
        );
    }

    fn area_relation(id: u64, member_id: u64, tags: &[(&str, &str)]) -> ProcessedElement {
        let mut member = tagged_way(
            member_id,
            &[(0, 0), (20, 0), (20, 20), (0, 20), (0, 0)],
            &[],
        );
        member.tags.clear();
        ProcessedElement::Relation(crate::osm_parser::ProcessedRelation {
            id,
            members: vec![crate::osm_parser::ProcessedMember {
                role: ProcessedMemberRole::Outer,
                way: std::sync::Arc::new(member),
            }],
            tags: tags
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
        })
    }

    #[test]
    fn filled_relations_are_precomputed_once_and_others_are_not() {
        let elements = vec![
            area_relation(1, 101, &[("natural", "sand")]),
            area_relation(2, 102, &[("leisure", "park")]),
            // Painted by nothing, so filling it up front would only cost memory.
            area_relation(3, 103, &[("landuse", "residential")]),
            area_relation(4, 104, &[("natural", "water")]),
            area_relation(5, 105, &[("building", "yes")]),
        ];
        let cache = FloodFillCache::precompute(&elements, None);
        assert!(cache.get_cached(101).is_some_and(|f| !f.is_empty()));
        assert!(cache.get_cached(102).is_some_and(|f| !f.is_empty()));
        for skipped in [103, 104, 105] {
            assert!(cache.get_cached(skipped).is_none(), "member {skipped}");
        }
    }

    fn ring(id: u64, x0: i32, z0: i32, x1: i32, z1: i32) -> ProcessedWay {
        let mut way = tagged_way(id, &[(x0, z0), (x1, z0), (x1, z1), (x0, z1), (x0, z0)], &[]);
        way.tags.clear();
        way
    }

    #[test]
    fn ruins_include_mapped_walls_on_building_and_courtyard_outlines() {
        let bbox = XZBBox::rect_from_min_max(0, 0, 80, 80).unwrap();
        let standalone = tagged_way(
            1,
            &[(65, 5), (75, 5), (75, 15), (65, 5)],
            &[("building", "yes")],
        );
        let outer = ring(2, 5, 5, 55, 55);
        let courtyard = ring(3, 15, 15, 40, 40);
        let relation = crate::osm_parser::ProcessedRelation {
            id: 4,
            tags: [("building".to_string(), "yes".to_string())].into(),
            members: [
                (ProcessedMemberRole::Outer, outer),
                (ProcessedMemberRole::Inner, courtyard),
            ]
            .into_iter()
            .map(|(role, way)| crate::osm_parser::ProcessedMember {
                role,
                way: Arc::new(way),
            })
            .collect(),
        };
        let elements = vec![
            ProcessedElement::Way(standalone),
            ProcessedElement::Relation(relation),
        ];
        let cache = FloodFillCache::precompute(&elements, None);
        let mut ruins = BuildingFootprintBitmap::new(&bbox);
        let (buildings, walls) =
            cache.collect_building_and_wall_footprints(&elements, &bbox, Some(&mut ruins));

        for (x, z) in [(70, 10), (5, 20)] {
            assert!(ruins.contains(x, z), "missing wall at ({x}, {z})");
            assert!(!buildings.contains(x, z) && !walls.contains(x, z));
        }
        for (x, z) in [(72, 7), (8, 20), (15, 20)] {
            assert!(buildings.contains(x, z) && walls.contains(x, z));
        }
        assert!(ruins.contains(15, 20));
        for (x, z) in [(20, 20), (4, 20), (74, 16)] {
            assert!(!ruins.contains(x, z));
        }
    }

    #[test]
    fn inner_rings_cut_holes_but_islands_stay_whole() {
        let outer = ring(1, 0, 0, 60, 60);
        let lake = ring(2, 15, 15, 45, 45);
        let island = ring(3, 25, 25, 35, 35);
        let elements = vec![ProcessedElement::Relation(
            crate::osm_parser::ProcessedRelation {
                id: 9,
                tags: [("natural".to_string(), "wood".to_string())].into(),
                members: [
                    (ProcessedMemberRole::Outer, &outer),
                    (ProcessedMemberRole::Inner, &lake),
                    (ProcessedMemberRole::Outer, &island),
                ]
                .into_iter()
                .map(|(role, way)| crate::osm_parser::ProcessedMember {
                    role,
                    way: Arc::new(way.clone()),
                })
                .collect(),
            },
        )];
        let cache = FloodFillCache::precompute(&elements, None);
        assert!(
            cache.contains(2),
            "the inner fill is shared like the outer ones"
        );

        let ProcessedElement::Relation(rel) = &elements[0] else {
            unreachable!()
        };
        let inners = InnerRings::of(rel);
        let holes = cache
            .holes_in(&outer, &inners, None)
            .expect("the lake cuts the wood");
        assert!(holes.contains(20, 20) && holes.contains(30, 30) && !holes.contains(5, 5));
        assert!(
            !holes.contains(15, 30) && holes.covers(15, 30),
            "the lake's outline"
        );
        let kept = without_holes(&cache.get_or_compute(&outer, None), Some(&holes));
        assert!(kept.contains(&(5, 5)) && !kept.contains(&(20, 20)));
        assert!(
            cache.holes_in(&island, &inners, None).is_none(),
            "an island in the lake is wood again"
        );
    }

    #[test]
    fn trees_keep_clear_of_mapped_water_as_it_is_drawn() {
        let xzbbox = XZBBox::rect_from_min_max(0, 0, 199, 199).unwrap();
        let square = |x0, z0, x1, z1| [(x0, z0), (x1, z0), (x1, z1), (x0, z1), (x0, z0)];
        let pool = tagged_way(1, &square(10, 10, 20, 20), &[("leisure", "swimming_pool")]);
        let stream = tagged_way(2, &[(50, 0), (50, 100)], &[("waterway", "stream")]);
        let culvert = tagged_way(
            3,
            &[(70, 0), (70, 100)],
            &[("waterway", "stream"), ("tunnel", "culvert")],
        );
        let park = tagged_way(4, &square(100, 10, 120, 30), &[("leisure", "park")]);
        let (lake, island) = (ring(5, 130, 130, 190, 190), ring(6, 150, 150, 170, 170));
        let fountain = crate::osm_parser::ProcessedNode {
            id: 7,
            tags: [("amenity".to_string(), "fountain".to_string())].into(),
            x: 100,
            z: 160,
        };
        let elements = vec![
            ProcessedElement::Way(pool),
            ProcessedElement::Way(stream),
            ProcessedElement::Way(culvert),
            ProcessedElement::Way(park),
            ProcessedElement::Relation(crate::osm_parser::ProcessedRelation {
                id: 8,
                tags: [("natural".to_string(), "water".to_string())].into(),
                members: [
                    (ProcessedMemberRole::Outer, &lake),
                    (ProcessedMemberRole::Inner, &island),
                ]
                .into_iter()
                .map(|(role, way)| crate::osm_parser::ProcessedMember {
                    role,
                    way: Arc::new(way.clone()),
                })
                .collect(),
            }),
            ProcessedElement::Node(fountain),
        ];
        let keep = collect_tree_keep_clear(&elements, &xzbbox, 1.0, None, 1, None).unwrap();
        assert!(keep.contains(15, 15) && !keep.contains(7, 15), "the pool");
        // A stream is drawn 3 wide and a block either side; one more is the margin.
        assert!(keep.contains(53, 50) && keep.contains(47, 50));
        assert!(!keep.contains(54, 50) && !keep.contains(46, 50));
        assert!(!keep.contains(70, 50), "a culvert is not open water");
        assert!(!keep.contains(110, 20), "a park is not water");
        assert!(
            keep.contains(140, 140) && !keep.contains(160, 160),
            "an island is land"
        );
        let r = crate::structures::fountain::node_reach_bound(&HashMap::new(), 1.0);
        assert!(r > 0);
        assert!(keep.contains(100 + r + 1, 160) && !keep.contains(100 + r + 2, 160));
        // Where the room is known, as far as the fountain picked there reaches.
        let open = |_: i32, _: i32| crate::structures::fountain::Room::Open;
        let keep = collect_tree_keep_clear(&elements, &xzbbox, 1.0, None, 1, Some(&open)).unwrap();
        let pick = crate::structures::fountain::pick_node(
            &elements[5].tags().clone(),
            100,
            160,
            1.0,
            &open,
        )
        .unwrap();
        assert!(pick.columns().all(|(x, z)| keep.contains(x, z)));
        let reach = pick.columns().map(|(x, _)| x - 100).max().unwrap();
        assert!(!keep.contains(100 + reach + 2, 160));
        assert!(collect_tree_keep_clear(&elements[3..4], &xzbbox, 1.0, None, 1, None).is_none());
    }

    #[test]
    fn an_island_clipped_at_the_world_edge_stays_whole() {
        // Both rings cut off by the east edge at x = 100, as the clipper leaves them.
        let hole = [(80, 20), (100, 20), (100, 80), (80, 80), (80, 20)];
        let island = [(100, 60), (90, 60), (90, 40), (100, 40), (100, 60)];
        assert!(mostly_inside(&island, &hole, |&p| p));
        assert!(!mostly_inside(&hole, &island, |&p| p));
    }

    #[test]
    fn a_keep_in_its_own_courtyard_keeps_its_footprint() {
        let xzbbox = XZBBox::rect_from_min_max(0, 0, 99, 99).unwrap();
        let member = |role, id, x0: i32, x1: i32| crate::osm_parser::ProcessedMember {
            role,
            way: Arc::new(ring(id, x0, x0, x1, x1)),
        };
        let castle = ProcessedElement::Relation(crate::osm_parser::ProcessedRelation {
            id: 9,
            tags: [("building".to_string(), "castle".to_string())].into(),
            members: vec![
                member(ProcessedMemberRole::Outer, 1, 10, 90),
                member(ProcessedMemberRole::Inner, 2, 20, 80),
                member(ProcessedMemberRole::Outer, 3, 40, 60),
            ],
        });
        let footprints = FloodFillCache::new().collect_building_footprints(&[castle], &xzbbox);
        assert!(footprints.contains(15, 15), "the wall");
        assert!(!footprints.contains(30, 30), "the courtyard");
        assert!(footprints.contains(50, 50), "the keep");
    }

    #[test]
    fn a_pond_on_an_island_is_not_cut_by_the_island() {
        let square = |x0: i32, x1: i32| vec![(x0, x0), (x1, x0), (x1, x1), (x0, x1), (x0, x0)];
        let (lake, pond) = (square(0, 60), square(25, 35));
        let (island, islet) = (square(15, 45), square(28, 32));
        let groups = hole_groups(&[lake, pond], &[island, islet], |&p| p);
        assert_eq!(groups, vec![(vec![0], vec![0, 1]), (vec![1], vec![1])]);
    }
}
