use crate::block_definitions::*;
use crate::deterministic_rng::coord_rng;
use crate::element_processing::bridges::BridgeSurfaceMap;
use crate::floodfill_cache::BuildingFootprintBitmap;
use crate::world_editor::WorldEditor;
use rand::RngExt;

type Coord = (i32, i32, i32);

// Concentric rings added on top of the trunk column to bulk up the canopy.
#[rustfmt::skip]
const ROUND1_PATTERN: [Coord; 8] = [
    (-2, 0, 0),
    (2, 0, 0),
    (0, 0, -2),
    (0, 0, 2),
    (-1, 0, -1),
    (1, 0, 1),
    (1, 0, -1),
    (-1, 0, 1),
];

const ROUND2_PATTERN: [Coord; 12] = [
    (3, 0, 0),
    (2, 0, -1),
    (2, 0, 1),
    (1, 0, -2),
    (1, 0, 2),
    (-3, 0, 0),
    (-2, 0, -1),
    (-2, 0, 1),
    (-1, 0, 2),
    (-1, 0, -2),
    (0, 0, -3),
    (0, 0, 3),
];

const ROUND3_PATTERN: [Coord; 12] = [
    (3, 0, -1),
    (3, 0, 1),
    (2, 0, -2),
    (2, 0, 2),
    (1, 0, -3),
    (1, 0, 3),
    (-3, 0, -1),
    (-3, 0, 1),
    (-2, 0, -2),
    (-2, 0, 2),
    (-1, 0, 3),
    (-1, 0, -3),
];

const ROUND_PATTERNS: [&[Coord]; 3] = [&ROUND1_PATTERN, &ROUND2_PATTERN, &ROUND3_PATTERN];

// Leaves-fill data per (species, variant): y-axis columns around the trunk.
const OAK_LEAVES_FILL_STANDARD: [(Coord, Coord); 5] = [
    ((-1, 3, 0), (-1, 9, 0)),
    ((1, 3, 0), (1, 9, 0)),
    ((0, 3, -1), (0, 9, -1)),
    ((0, 3, 1), (0, 9, 1)),
    ((0, 9, 0), (0, 10, 0)),
];

const OAK_LEAVES_FILL_TALL_SLIM: [(Coord, Coord); 5] = [
    ((-1, 6, 0), (-1, 11, 0)),
    ((1, 6, 0), (1, 11, 0)),
    ((0, 6, -1), (0, 11, -1)),
    ((0, 6, 1), (0, 11, 1)),
    ((0, 11, 0), (0, 12, 0)),
];

const OAK_LEAVES_FILL_BUSHY: [(Coord, Coord); 5] = [
    ((-1, 3, 0), (-1, 7, 0)),
    ((1, 3, 0), (1, 7, 0)),
    ((0, 3, -1), (0, 7, -1)),
    ((0, 3, 1), (0, 7, 1)),
    ((0, 7, 0), (0, 8, 0)),
];

const OAK_LEAVES_FILL_COMPACT: [(Coord, Coord); 5] = [
    ((-1, 2, 0), (-1, 5, 0)),
    ((1, 2, 0), (1, 5, 0)),
    ((0, 2, -1), (0, 5, -1)),
    ((0, 2, 1), (0, 5, 1)),
    ((0, 5, 0), (0, 6, 0)),
];

// Spruce — three variants. Conifer cone shape with cross pattern.
const SPRUCE_LEAVES_FILL_STANDARD: [(Coord, Coord); 5] = [
    ((-1, 3, 0), (-1, 10, 0)),
    ((0, 3, -1), (0, 10, -1)),
    ((1, 3, 0), (1, 10, 0)),
    ((0, 3, 1), (0, 10, 1)),
    ((0, 11, 0), (0, 11, 0)),
];

const SPRUCE_LEAVES_FILL_TOWERING: [(Coord, Coord); 5] = [
    ((-1, 4, 0), (-1, 13, 0)),
    ((0, 4, -1), (0, 13, -1)),
    ((1, 4, 0), (1, 13, 0)),
    ((0, 4, 1), (0, 13, 1)),
    ((0, 14, 0), (0, 14, 0)),
];

const SPRUCE_LEAVES_FILL_SQUAT: [(Coord, Coord); 5] = [
    ((-1, 2, 0), (-1, 7, 0)),
    ((0, 2, -1), (0, 7, -1)),
    ((1, 2, 0), (1, 7, 0)),
    ((0, 2, 1), (0, 7, 1)),
    ((0, 8, 0), (0, 8, 0)),
];

// Birch — three variants. Tall and slender by default.
const BIRCH_LEAVES_FILL_STANDARD: [(Coord, Coord); 5] = [
    ((-1, 2, 0), (-1, 7, 0)),
    ((1, 2, 0), (1, 7, 0)),
    ((0, 2, -1), (0, 7, -1)),
    ((0, 2, 1), (0, 7, 1)),
    ((0, 7, 0), (0, 8, 0)),
];

const BIRCH_LEAVES_FILL_TALL: [(Coord, Coord); 5] = [
    ((-1, 5, 0), (-1, 10, 0)),
    ((1, 5, 0), (1, 10, 0)),
    ((0, 5, -1), (0, 10, -1)),
    ((0, 5, 1), (0, 10, 1)),
    ((0, 10, 0), (0, 11, 0)),
];

const BIRCH_LEAVES_FILL_CLUSTER: [(Coord, Coord); 5] = [
    ((-1, 3, 0), (-1, 5, 0)),
    ((1, 3, 0), (1, 5, 0)),
    ((0, 3, -1), (0, 5, -1)),
    ((0, 3, 1), (0, 5, 1)),
    ((0, 5, 0), (0, 6, 0)),
];

// Dark oak — three variants. Short trunk, wide canopy.
const DARK_OAK_LEAVES_FILL_STANDARD: [(Coord, Coord); 5] = [
    ((-1, 3, 0), (-1, 6, 0)),
    ((1, 3, 0), (1, 6, 0)),
    ((0, 3, -1), (0, 6, -1)),
    ((0, 3, 1), (0, 6, 1)),
    ((0, 6, 0), (0, 7, 0)),
];

const DARK_OAK_LEAVES_FILL_TALL_BUSHY: [(Coord, Coord); 5] = [
    ((-1, 4, 0), (-1, 9, 0)),
    ((1, 4, 0), (1, 9, 0)),
    ((0, 4, -1), (0, 9, -1)),
    ((0, 4, 1), (0, 9, 1)),
    ((0, 9, 0), (0, 10, 0)),
];

const DARK_OAK_LEAVES_FILL_STUNTED: [(Coord, Coord); 5] = [
    ((-1, 2, 0), (-1, 4, 0)),
    ((1, 2, 0), (1, 4, 0)),
    ((0, 2, -1), (0, 4, -1)),
    ((0, 2, 1), (0, 4, 1)),
    ((0, 4, 0), (0, 5, 0)),
];

// Jungle — two variants. Tall trunk, canopy near top.
const JUNGLE_LEAVES_FILL_STANDARD: [(Coord, Coord); 5] = [
    ((-1, 7, 0), (-1, 11, 0)),
    ((1, 7, 0), (1, 11, 0)),
    ((0, 7, -1), (0, 11, -1)),
    ((0, 7, 1), (0, 11, 1)),
    ((0, 11, 0), (0, 12, 0)),
];

const JUNGLE_LEAVES_FILL_BROAD: [(Coord, Coord); 5] = [
    ((-1, 8, 0), (-1, 12, 0)),
    ((1, 8, 0), (1, 12, 0)),
    ((0, 8, -1), (0, 12, -1)),
    ((0, 8, 1), (0, 12, 1)),
    ((0, 12, 0), (0, 13, 0)),
];

// Acacia — two variants. Umbrella canopy.
const ACACIA_LEAVES_FILL_STANDARD: [(Coord, Coord); 5] = [
    ((-1, 5, 0), (-1, 8, 0)),
    ((1, 5, 0), (1, 8, 0)),
    ((0, 5, -1), (0, 8, -1)),
    ((0, 5, 1), (0, 8, 1)),
    ((0, 8, 0), (0, 9, 0)),
];

const ACACIA_LEAVES_FILL_TALL: [(Coord, Coord); 5] = [
    ((-1, 7, 0), (-1, 10, 0)),
    ((1, 7, 0), (1, 10, 0)),
    ((0, 7, -1), (0, 10, -1)),
    ((0, 7, 1), (0, 10, 1)),
    ((0, 10, 0), (0, 10, 0)),
];

// Cherry — two variants.
const CHERRY_LEAVES_FILL_STANDARD: [(Coord, Coord); 5] = [
    ((-1, 4, 0), (-1, 9, 0)),
    ((1, 4, 0), (1, 9, 0)),
    ((0, 4, -1), (0, 9, -1)),
    ((0, 4, 1), (0, 9, 1)),
    ((0, 9, 0), (0, 10, 0)),
];

const CHERRY_LEAVES_FILL_WEEPING: [(Coord, Coord); 5] = [
    ((-1, 3, 0), (-1, 8, 0)),
    ((1, 3, 0), (1, 8, 0)),
    ((0, 3, -1), (0, 8, -1)),
    ((0, 3, 1), (0, 8, 1)),
    ((0, 8, 0), (0, 9, 0)),
];

// Tall oak — two variants. Extra-tall oak (kept for compatibility).
const TALL_OAK_LEAVES_FILL_STANDARD: [(Coord, Coord); 5] = [
    ((-1, 8, 0), (-1, 12, 0)),
    ((1, 8, 0), (1, 12, 0)),
    ((0, 8, -1), (0, 12, -1)),
    ((0, 8, 1), (0, 12, 1)),
    ((0, 12, 0), (0, 13, 0)),
];

const TALL_OAK_LEAVES_FILL_GIANT: [(Coord, Coord); 5] = [
    ((-1, 9, 0), (-1, 14, 0)),
    ((1, 9, 0), (1, 14, 0)),
    ((0, 9, -1), (0, 14, -1)),
    ((0, 9, 1), (0, 14, 1)),
    ((0, 14, 0), (0, 15, 0)),
];

// Pine — two variants. Narrow conifer using spruce blocks.
const PINE_LEAVES_FILL_STANDARD: [(Coord, Coord); 5] = [
    ((-1, 5, 0), (-1, 12, 0)),
    ((0, 5, -1), (0, 12, -1)),
    ((1, 5, 0), (1, 12, 0)),
    ((0, 5, 1), (0, 12, 1)),
    ((0, 13, 0), (0, 13, 0)),
];

const PINE_LEAVES_FILL_TALL: [(Coord, Coord); 5] = [
    ((-1, 6, 0), (-1, 15, 0)),
    ((0, 6, -1), (0, 15, -1)),
    ((1, 6, 0), (1, 15, 0)),
    ((0, 6, 1), (0, 15, 1)),
    ((0, 16, 0), (0, 16, 0)),
];

// Mangrove — tall, narrow tropical/swamp tree.
const MANGROVE_LEAVES_FILL: [(Coord, Coord); 5] = [
    ((-1, 5, 0), (-1, 10, 0)),
    ((1, 5, 0), (1, 10, 0)),
    ((0, 5, -1), (0, 10, -1)),
    ((0, 5, 1), (0, 10, 1)),
    ((0, 10, 0), (0, 11, 0)),
];

// Bush — no real trunk; small leaf clump at ground level.
const BUSH_LEAVES_FILL: [(Coord, Coord); 3] = [
    ((-1, 0, -1), (1, 1, 1)),
    ((-1, 2, 0), (1, 2, 0)),
    ((0, 2, -1), (0, 2, 1)),
];

// Willow — short trunk, wide canopy. Drooping tendrils added separately.
const WILLOW_LEAVES_FILL: [(Coord, Coord); 5] = [
    ((-1, 4, 0), (-1, 7, 0)),
    ((1, 4, 0), (1, 7, 0)),
    ((0, 4, -1), (0, 7, -1)),
    ((0, 4, 1), (0, 7, 1)),
    ((0, 7, 0), (0, 8, 0)),
];

const MAX_CANOPY_RADIUS: i32 = 3;
const CANOPY_SPAN: usize = (MAX_CANOPY_RADIUS * 2 + 1) as usize;
const CANOPY_CELLS: usize = CANOPY_SPAN * CANOPY_SPAN;
/// Below this scale even the smallest tree model is taller than the terrain it stands on
/// (at scale 0.1 a 15-block schematic tree is a 150 m tree), so a proportional blob is used.
pub const MICRO_TREE_MAX_SCALE: f64 = 0.35;
/// Nominal mature-tree height in meters, scaled against the equally-scaled terrain.
const NOMINAL_TREE_HEIGHT_M: f64 = 25.0;
/// Radius of the canopy map read around a trunk for the top of its own crown.
const CROWN_PROBE_M: f64 = 2.0;
/// Radius read when the trunk's own spot is bare: a neighbour's crown, or a
/// street tree the satellite image shows a few metres off its mapped point.
const NEIGHBOUR_PROBE_M: f64 = 8.0;
/// Crown top range of a young tree on ground the canopy map reads as bare.
const YOUNG_TREE_M: (f64, f64) = (4.0, 8.0);
/// A mapped tree on bare ground where no mapped tree is seen to compare with.
const MAPPED_TREE_M: f64 = 9.0;
// Sentinel for a canopy column with no building under it.
const NO_ROOF: i32 = i32::MIN;
/// Clear height a tree leaves over a road for vehicles, as street trees are pruned.
const CARRIAGEWAY_HEADROOM_M: f64 = 4.0;
/// Clear height over the rest of the sealed surface: footways, paths, squares, pitches,
/// managed turf and other paving.
const FOOTWAY_HEADROOM_M: f64 = 2.5;
/// Furthest a mapped tree moves to get its trunk out of the road.
const MAPPED_SHIFT_M: f64 = 8.0;
/// Fewest blocks it may move, so it can always step off a road drawn at its narrowest.
const MAPPED_SHIFT_MIN: i32 = 3;
/// Road, path and paving surfaces, and water: ground a scattered tree never stands on.
const PAVING_OR_WATER: &[Block] = &[
    BLACK_CONCRETE,
    GRAY_CONCRETE_POWDER,
    CYAN_TERRACOTTA,
    GRAY_CONCRETE,
    LIGHT_GRAY_CONCRETE,
    DIRT_PATH,
    SMOOTH_STONE,
    WATER,
];

/// Blocks of clear air a tree leaves above this column's surface, or `None` on open ground.
/// Players and vehicles keep their size at any scale, so it never grows past the 1:1 one.
pub(crate) fn headroom(editor: &WorldEditor, x: i32, z: i32) -> Option<i32> {
    if !editor.surface_is_sealed(x, z) {
        return None;
    }
    let m = if editor.on_carriageway(x, z) {
        CARRIAGEWAY_HEADROOM_M
    } else {
        FOOTWAY_HEADROOM_M
    };
    Some(((m * editor.scale().min(1.0)).round() as i32).max(2))
}

/// True if a tree block at this height would stand in the clear space over a road or paving.
pub(crate) fn in_headroom(editor: &WorldEditor, x: i32, y: i32, z: i32) -> bool {
    headroom(editor, x, z).is_some_and(|h| y <= editor.get_ground_level(x, z) + h)
}

/// The nearest spot to (x, z), at most `reach` blocks off, where `fits` finds something.
/// Open ground wins over paving at the same distance, so a street tree moved out of the
/// road lands on the verge where there is one and on the sidewalk otherwise.
fn nearest_fit<T>(
    editor: &WorldEditor,
    x: i32,
    z: i32,
    reach: i32,
    mut fits: impl FnMut(i32, i32) -> Option<T>,
) -> Option<(i32, i32, T)> {
    // Most trees fit where they are asked for, and need no list of spots around it.
    if let Some(t) = fits(x, z) {
        return Some((x, z, t));
    }
    let mut offsets: Vec<(i32, i32)> = (-reach..=reach)
        .flat_map(|dx| (-reach..=reach).map(move |dz| (dx, dz)))
        .filter(|&(dx, dz)| (dx, dz) != (0, 0) && dx * dx + dz * dz <= reach * reach)
        .collect();
    offsets.sort_by_key(|&(dx, dz)| {
        (
            dx * dx + dz * dz,
            editor.surface_is_sealed(x + dx, z + dz),
            dx,
            dz,
        )
    });
    offsets
        .into_iter()
        .find_map(|(dx, dz)| fits(x + dx, z + dz).map(|t| (x + dx, z + dz, t)))
}

#[derive(Clone, Copy)]
pub enum TreeType {
    Oak,
    Spruce,
    Birch,
    DarkOak,
    Jungle,
    Acacia,
    Cherry,
    TallOak,
    Pine,
    Bush,
    AzaleaBush,
    Willow,
    FloweringOak,
    Mangrove,
}

pub struct Tree {
    log_block: Block,
    log_height: i32,
    leaves_block: Block,
    leaves_fill: &'static [(Coord, Coord)],
    round_ranges: [Vec<i32>; 3],
    branch_chance: f32,
    accent_block: Option<Block>,
    /// 0..100 percent chance per surface leaf to be the accent block.
    accent_chance: u8,
    drooping: bool,
}

struct LeafPlacer<'a> {
    leaves_block: Block,
    accent_block: Option<Block>,
    accent_chance: u8,
    check_collision: bool,
    footprints: Option<&'a BuildingFootprintBitmap>,
    origin: (i32, i32),
    roof_tops: [i32; CANOPY_CELLS],
}

/// Blocks an eave hangs past a building's walls.
pub(crate) const EAVE_REACH: i32 = 2;

/// The eave over a column just outside a building, which a crown gives way to as to its roof.
pub(crate) fn eave_top(
    editor: &WorldEditor,
    fp: &BuildingFootprintBitmap,
    x: i32,
    z: i32,
    base_y: i32,
    top_y: i32,
) -> Option<i32> {
    let r = EAVE_REACH;
    if !(-r..=r).any(|a| (-r..=r).any(|b| fp.contains(x + a, z + b))) {
        return None;
    }
    editor
        .highest_block_between(x, z, base_y, top_y)
        .filter(|&y| editor.get_block_absolute(x, y, z).is_some_and(is_trim))
}

/// A slab, stair or trapdoor: an eave, sill or hood a crown never takes the place of.
pub(crate) fn is_trim(block: Block) -> bool {
    let name = block.name();
    name.ends_with("_slab") || name.ends_with("_stairs") || name.ends_with("_trapdoor")
}

// Deterministic per-position hash driving the organic gap and accent rolls.
fn leaf_hash(x: i32, y: i32, z: i32) -> u64 {
    (x as i64 as u64).wrapping_mul(73856093)
        ^ (y as i64 as u64).wrapping_mul(19349663)
        ^ (z as i64 as u64).wrapping_mul(83492791)
}

// ~4% organic leaf gap, keyed on the position hash.
fn leaf_gap_at(h: u64) -> bool {
    h % 100 < 4
}

impl LeafPlacer<'_> {
    #[inline]
    fn canopy_idx(dx: i32, dz: i32) -> usize {
        (dx + MAX_CANOPY_RADIUS) as usize * CANOPY_SPAN + (dz + MAX_CANOPY_RADIUS) as usize
    }

    // Highest building block per canopy column, sampled before any leaf is written so a
    // tree cannot occlude itself (the apex cap lands before the lower ring leaves).
    fn sample_roof_tops(
        editor: &WorldEditor,
        x: i32,
        z: i32,
        base_y: i32,
        top_y: i32,
        footprints: Option<&BuildingFootprintBitmap>,
    ) -> [i32; CANOPY_CELLS] {
        let mut tops = [NO_ROOF; CANOPY_CELLS];
        let Some(fp) = footprints else { return tops };

        for dx in -MAX_CANOPY_RADIUS..=MAX_CANOPY_RADIUS {
            for dz in -MAX_CANOPY_RADIUS..=MAX_CANOPY_RADIUS {
                let (cx, cz) = (x + dx, z + dz);
                if !fp.contains(cx, cz) {
                    if let Some(y) = eave_top(editor, fp, cx, cz, base_y, top_y) {
                        tops[Self::canopy_idx(dx, dz)] = y;
                    }
                    continue;
                }
                // A footprint column with nothing stamped falls back to culling the whole column.
                tops[Self::canopy_idx(dx, dz)] = editor
                    .highest_block_between(cx, cz, base_y, top_y)
                    .unwrap_or(top_y);
            }
        }
        tops
    }

    // Cull a leaf only where it would sit at or below the building in its column, so a
    // canopy still drapes over a low roof instead of being sliced at the footprint edge.
    fn blocked(&self, x: i32, y: i32, z: i32) -> bool {
        if !self.check_collision {
            return false;
        }
        let (dx, dz) = (x - self.origin.0, z - self.origin.1);
        if dx.abs() > MAX_CANOPY_RADIUS || dz.abs() > MAX_CANOPY_RADIUS {
            return self.footprints.is_some_and(|fp| fp.contains(x, z));
        }
        y <= self.roof_tops[Self::canopy_idx(dx, dz)]
    }

    fn place_core(&self, editor: &mut WorldEditor, x: i32, y: i32, z: i32) {
        self.place_with(editor, x, y, z, false);
    }

    // Apex cap: the lone center-column cover over the trunk; skips the organic
    // gap (but not the footprint gate) so the log is never left exposed.
    fn place_apex_cap(&self, editor: &mut WorldEditor, x: i32, y: i32, z: i32) {
        if self.blocked(x, y, z) || in_headroom(editor, x, y, z) || editor.in_drawn(x, z) {
            return;
        }
        editor.set_block_absolute(self.leaves_block, x, y, z, None, None);
    }

    fn place_surface(&self, editor: &mut WorldEditor, x: i32, y: i32, z: i32) {
        self.place_with(editor, x, y, z, true);
    }

    fn place_with(&self, editor: &mut WorldEditor, x: i32, y: i32, z: i32, allow_accent: bool) {
        // A leaf resting right on water reads as floating.
        if self.blocked(x, y, z)
            || in_headroom(editor, x, y, z)
            || editor.in_drawn(x, z)
            || editor.check_for_block_absolute(x, y - 1, z, Some(&[WATER]), None)
        {
            return;
        }
        let h = leaf_hash(x, y, z);
        if leaf_gap_at(h) {
            return;
        }
        let block = if allow_accent {
            if let Some(accent) = self.accent_block {
                let r2 = h.wrapping_mul(2654435761) % 100;
                if r2 < self.accent_chance as u64 {
                    accent
                } else {
                    self.leaves_block
                }
            } else {
                self.leaves_block
            }
        } else {
            self.leaves_block
        };
        editor.set_block_absolute(block, x, y, z, None, None);
    }
}

/// Blocks the crown probe reads around a trunk at this scale.
pub fn crown_probe_blocks(scale: f64) -> i32 {
    ((CROWN_PROBE_M * scale).round() as i32).max(1)
}

/// What the canopy map says about the crown of a tree at (x, z).
enum CrownReading {
    Top(f64),
    Bare,
    Unmeasured,
}

fn crown_reading(editor: &WorldEditor, x: i32, z: i32) -> CrownReading {
    let scale = editor.scale();
    let r = crown_probe_blocks(scale);
    match editor.canopy_top_m(x, z, r) {
        None => CrownReading::Unmeasured,
        Some(Some(h)) => CrownReading::Top(f64::from(h)),
        Some(None) => {
            let wide = ((NEIGHBOUR_PROBE_M * scale).round() as i32).max(r + 1);
            match editor.canopy_top_m(x, z, wide) {
                Some(Some(h)) => CrownReading::Top(f64::from(h)),
                _ => CrownReading::Bare,
            }
        }
    }
}

/// Crown top in metres a tree at (x, z) should reach, or `None` where nothing
/// measured it. A mapped height tag wins; the canopy map's crown comes next.
fn wanted_height_m(
    editor: &WorldEditor,
    x: i32,
    z: i32,
    mapped: Option<&crate::trees::mapped::MappedTree>,
) -> Option<f64> {
    if let Some(h) = mapped.and_then(|m| m.height_m) {
        return Some(h);
    }
    match crown_reading(editor, x, z) {
        CrownReading::Top(h) => Some(h),
        CrownReading::Unmeasured => None,
        // The map misses many street trees, which then take their seen peers' height.
        CrownReading::Bare if mapped.is_some() => {
            Some(editor.typical_mapped_height_m().unwrap_or(MAPPED_TREE_M))
        }
        CrownReading::Bare => {
            let t = (crate::land_cover::coord_hash(x ^ 0x9A3, z ^ 0x51F) % 1000) as f64 / 1000.0;
            Some(YOUNG_TREE_M.0 + (YOUNG_TREE_M.1 - YOUNG_TREE_M.0) * t)
        }
    }
}

/// Sand beach at (x, z) or a promenade's width away.
fn beside_beach(editor: &WorldEditor, x: i32, z: i32) -> bool {
    editor.near_beach(x, z, (12.0 * editor.scale()).round().clamp(2.0, 12.0))
}

/// Map a chosen `TreeType` to a habitat hint that steers region community selection.
fn habitat_for_tree_type(t: TreeType) -> crate::trees::region::Habitat {
    use crate::trees::region::Habitat;
    match t {
        TreeType::Spruce | TreeType::Pine => Habitat::Conifer,
        TreeType::Willow | TreeType::Mangrove => Habitat::Wet,
        TreeType::Acacia => Habitat::Dry,
        _ => Habitat::Lowland,
    }
}

impl Tree {
    fn canopy_might_intersect_building(
        x: i32,
        z: i32,
        building_footprints: Option<&BuildingFootprintBitmap>,
    ) -> bool {
        let Some(footprints) = building_footprints else {
            return false;
        };

        let reach = MAX_CANOPY_RADIUS + EAVE_REACH;
        for check_x in (x - reach)..=(x + reach) {
            for check_z in (z - reach)..=(z + reach) {
                if footprints.contains(check_x, check_z) {
                    return true;
                }
            }
        }

        false
    }

    /// Blocks a mapped tree may move to get its trunk out of the road.
    fn mapped_reach(editor: &WorldEditor) -> i32 {
        ((MAPPED_SHIFT_M * editor.scale()).round() as i32).max(MAPPED_SHIFT_MIN)
    }

    /// Base row of a model anchored at (x, z): at most 2 above the lowest ground under
    /// it, so it doesn't hover on a cliff.
    fn schem_base(
        editor: &WorldEditor,
        schem: &crate::trees::schematic::Schematic,
        x: i32,
        z: i32,
        y: i32,
    ) -> i32 {
        let half = (schem.width.max(schem.length) / 2).clamp(1, 6);
        let center = editor.get_absolute_y(x, y, z);
        let mut fpmin = center;
        for (dx, dz) in [
            (-half, 0),
            (half, 0),
            (0, -half),
            (0, half),
            (-half, -half),
            (half, half),
            (-half, half),
            (half, -half),
        ] {
            fpmin = fpmin.min(editor.get_absolute_y(x + dx, y, z + dz));
        }
        center.min(fpmin + 2)
    }

    /// Whether a trunk may stand at (x, z): not on water, a building, under a bridge deck
    /// or in a cleared lane, and off paving unless it is a mapped tree. A slot or a moved
    /// tree can be a few blocks off its request, so this runs again where it lands; without
    /// the footprint check a tree asked for beside a building gets snapped onto its roof.
    fn spot_ok(
        editor: &WorldEditor,
        x: i32,
        z: i32,
        allow_on_paved: bool,
        building_footprints: Option<&BuildingFootprintBitmap>,
        bridge_surface: Option<&BridgeSurfaceMap>,
    ) -> bool {
        let ground: &[Block] = if allow_on_paved {
            &[WATER]
        } else {
            PAVING_OR_WATER
        };
        !(editor.is_lc_water(x, z)
            || editor.in_clear_corridor(x, z)
            || (!allow_on_paved && (editor.in_piste_aisle(x, z) || editor.in_raceway_runoff(x, z)))
            || building_footprints.is_some_and(|f| f.contains(x, z))
            || editor.in_drawn(x, z)
            || editor.at_skylight(x, z)
            || editor.check_for_block(x, 0, z, Some(ground))
            || bridge_surface.is_some_and(|b| b.contains(x, z))
            || (!allow_on_paved && (editor.surface_is_sealed(x, z) || editor.in_door_way(x, z))))
    }

    /// The species mix for a scattered tree, keyed on the column.
    fn random_type(x: i32, z: i32) -> TreeType {
        let mut rng = coord_rng(x, z, 0);
        match rng.random_range(1..=100) {
            1..=20 => TreeType::Oak,
            21..=32 => TreeType::Spruce,
            33..=44 => TreeType::Birch,
            45..=50 => TreeType::DarkOak,
            51..=56 => TreeType::Jungle,
            57..=62 => TreeType::Acacia,
            63..=64 => TreeType::Cherry,
            65..=70 => TreeType::TallOak,
            71..=77 => TreeType::Pine,
            78..=84 => TreeType::Bush,
            85..=88 => TreeType::AzaleaBush,
            89..=92 => TreeType::Willow,
            93..=98 => TreeType::FloweringOak,
            99..=100 => TreeType::Mangrove,
            _ => unreachable!(),
        }
    }

    /// Creates a tree at the specified coordinates.
    pub fn create(
        editor: &mut WorldEditor,
        (x, y, z): Coord,
        building_footprints: Option<&BuildingFootprintBitmap>,
        bridge_surface: Option<&BridgeSurfaceMap>,
    ) {
        let tree_type = Self::random_type(x, z);
        Self::build(
            editor,
            (x, y, z),
            tree_type,
            building_footprints,
            bridge_surface,
            false,
            false,
            None,
            false,
        );
    }

    /// Creates a tree the canopy map asked for. The map already fixed the
    /// density, so the pack must not thin it again.
    pub fn create_from_canopy(
        editor: &mut WorldEditor,
        (x, y, z): Coord,
        building_footprints: Option<&BuildingFootprintBitmap>,
        bridge_surface: Option<&BridgeSurfaceMap>,
    ) {
        let tree_type = Self::random_type(x, z);
        Self::build(
            editor,
            (x, y, z),
            tree_type,
            building_footprints,
            bridge_surface,
            false,
            true,
            None,
            false,
        );
    }

    /// Creates a tree of a specific type. allow_on_paved is true only for natural=tree nodes.
    /// `from_tags`: a leaf type or wetland tag chose the type, so it beats the ecoregion mix.
    pub fn create_of_type(
        editor: &mut WorldEditor,
        (x, y, z): Coord,
        tree_type: TreeType,
        building_footprints: Option<&BuildingFootprintBitmap>,
        bridge_surface: Option<&BridgeSurfaceMap>,
        allow_on_paved: bool,
        from_tags: bool,
    ) {
        Self::build(
            editor,
            (x, y, z),
            tree_type,
            building_footprints,
            bridge_surface,
            allow_on_paved,
            false,
            None,
            from_tags,
        );
    }

    /// A tree OSM maps. It may stand on paving and keeps its mapped position.
    pub fn create_mapped(
        editor: &mut WorldEditor,
        (x, y, z): Coord,
        mapped: &crate::trees::mapped::MappedTree,
        building_footprints: Option<&BuildingFootprintBitmap>,
        bridge_surface: Option<&BridgeSurfaceMap>,
    ) {
        Self::build(
            editor,
            (x, y, z),
            mapped.kind,
            building_footprints,
            bridge_surface,
            true,
            true,
            Some(mapped),
            false,
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn build(
        editor: &mut WorldEditor,
        (x, y, z): Coord,
        tree_type: TreeType,
        building_footprints: Option<&BuildingFootprintBitmap>,
        bridge_surface: Option<&BridgeSurfaceMap>,
        allow_on_paved: bool,
        density_decided: bool,
        mapped: Option<&crate::trees::mapped::MappedTree>,
        from_tags: bool,
    ) {
        if let Some(footprints) = building_footprints {
            if footprints.contains(x, z) {
                return;
            }
        }
        if editor.at_skylight(x, z) {
            return;
        }
        // A drawing or relief keeps its columns and the block round them; mapped trees step aside below.
        let beside_drawn = editor.in_drawn(x, z);
        let on_drawn = || (-1..=1).all(|dx| (-1..=1).all(|dz| editor.in_drawn(x + dx, z + dz)));
        if beside_drawn && (mapped.is_none() || on_drawn()) {
            return;
        }

        // A request from a tile's halo is the owning tile's to make: the halo copy
        // runs its own random sequence and would stack a different tree on the
        // owner's undergrowth. Only the request is checked, so a trunk slot that
        // snaps across the seam is still planted by the tile that asked.
        if !editor.owns(x, z) {
            return;
        }

        // With measured trees, a tree keeps clear of mapped water: it stands neither
        // on it nor beside it, and its crown does not reach over it, so no pool,
        // stream or fountain goes under the leaves. A tree OSM maps stands anyway,
        // turned, swapped for a slimmer model or stepped aside where that keeps it off.
        let kept = editor.tree_keep_clear();
        let keep_clear = kept.filter(|_| mapped.is_none());
        let reaches_kept = |x: i32, z: i32, r: i32| {
            keep_clear.is_some_and(|k| k.any_in(x - r, z - r, x + r, z + r))
        };
        if reaches_kept(x, z, 0) {
            return;
        }

        // A tree rooted under a bridge deck would grow straight up through the roadway.
        if bridge_surface.is_some_and(|b| b.contains(x, z)) {
            return;
        }

        // Ski runs and circuit verges keep the trees OSM maps.
        if editor.in_clear_corridor(x, z)
            || (!allow_on_paved && (editor.in_piste_aisle(x, z) || editor.in_raceway_runoff(x, z)))
        {
            return;
        }

        // Roads, pitches and other paved areas own their columns. The block check
        // below cannot see this: a surface=dirt track is dirt like any field, and a
        // pitch drawn after the park around it has not been painted yet.
        if !allow_on_paved && editor.surface_is_sealed(x, z) {
            return;
        }
        // Nor does a trunk stand before a door; a tree mapped there stays.
        if !allow_on_paved && editor.in_door_way(x, z) {
            return;
        }

        // water always blocked; paved blocked unless allow_on_paved
        let forbidden_ground: &[Block] = if allow_on_paved {
            &[WATER]
        } else {
            PAVING_OR_WATER
        };
        if editor.check_for_block(x, 0, z, Some(forbidden_ground)) {
            return;
        }

        // A mapped street tree may stand on the sidewalk but not in the road, where a road
        // drawn wider than the real one often puts it. A one-block trunk moves out here; a
        // model moves further down, once its whole trunk and roots are known. Any of them
        // moves out of the block round a drawing or relief here.
        let pack = editor.tree_pack();
        let one_block_trunk = editor.scale() < MICRO_TREE_MAX_SCALE || pack.is_none();
        let in_road = allow_on_paved && one_block_trunk && editor.on_carriageway(x, z);
        let (x, z) = if in_road || beside_drawn {
            let reach = Self::mapped_reach(editor);
            match nearest_fit(editor, x, z, reach, |ax, az| {
                (editor.owns(ax, az)
                    && !editor.on_carriageway(ax, az)
                    && Self::spot_ok(editor, ax, az, true, building_footprints, bridge_surface))
                .then_some(())
            }) {
                Some((ax, az, ())) => (ax, az),
                None => return,
            }
        } else {
            (x, z)
        };

        let mut blacklist: Vec<Block> = Vec::new();
        blacklist.extend(Self::get_building_wall_blocks());
        blacklist.extend(Self::get_building_floor_blocks());
        blacklist.extend(Self::get_structural_blocks());
        blacklist.extend_from_slice(super::doors::DOOR_HALVES);
        blacklist.extend(Self::get_functional_blocks());
        blacklist.push(WATER);

        // Salt 1 keeps the shape RNG independent of the type-pick RNG.
        let mut shape_rng = coord_rng(x, z, 1);
        let variant_idx: u32 = shape_rng.random();

        let tree = Self::get_tree(tree_type, variant_idx);
        let check_canopy_collision =
            Self::canopy_might_intersect_building(x, z, building_footprints);

        // One base_y for the whole tree so the canopy doesn't warp to follow terrain.
        let base_y = editor.get_absolute_y(x, y, z);

        // Both tree models are fixed block sizes, so at low scale they tower over the world.
        let scale = editor.scale();
        let blocks = |m: f64| ((m * scale).round() as i32).max(1);
        if scale < MICRO_TREE_MAX_SCALE {
            // A blob of a few blocks reads as forest from altitude only at the nominal size.
            let height_m = mapped
                .and_then(|m| m.height_m)
                .unwrap_or(NOMINAL_TREE_HEIGHT_M);
            if reaches_kept(x, z, 1) {
                return;
            }
            Self::create_micro(editor, x, base_y, z, &tree, scale, height_m, &blacklist);
            return;
        }

        // Schematic pack active: stamp a model instead of the procedural tree (checks above still apply).
        if let Some(region) = pack {
            let hint = habitat_for_tree_type(tree_type);
            let elev_y = editor.terrain_level(x, z).unwrap_or(base_y);
            let spot_ok = |sx: i32, sz: i32| {
                Self::spot_ok(
                    editor,
                    sx,
                    sz,
                    allow_on_paved,
                    building_footprints,
                    bridge_surface,
                )
            };
            // The anchor is the model's middle, and its trunk may be wide, off to one
            // side or flared at the roots, so all of its wood low enough to stand in a
            // road's headroom has to keep off the road: off any paving for a scattered
            // tree, off the carriageway for a mapped one. A model that does not fit
            // gives way to one that does, as the data says a tree stands there.
            let keep_off = |wx: i32, wz: i32| {
                if allow_on_paved {
                    editor.on_carriageway(wx, wz)
                } else {
                    editor.surface_is_sealed(wx, wz) || editor.in_door_way(wx, wz)
                }
            };
            // Wood a drawing or relief would cut makes the model give way at any height.
            let fits_at = |ax: i32, az: i32, idx: usize, rot: u8, single_pit: bool| {
                let schem = region.schem(idx);
                let held = |wx: i32, wz: i32| editor.in_drawn(wx, wz);
                !crate::trees::schematic::wood_in(schem, rot, ax, az, held)
                    && crate::trees::schematic::low_wood_clear(
                        editor,
                        schem,
                        rot,
                        ax,
                        az,
                        |wx, wz| {
                            keep_off(wx, wz)
                                || (single_pit
                                    && (wx, wz) != (ax, az)
                                    && editor.surface_is_sealed(wx, wz))
                        },
                        || Self::schem_base(editor, schem, ax, az, y),
                    )
            };
            let planted = match mapped {
                Some(m) => {
                    if !spot_ok(x, z) {
                        return;
                    }
                    let eco = editor.ecoregion(x, z);
                    let req = crate::trees::region::MappedRequest {
                        genus: m.genus.as_deref(),
                        conifer: m.conifer,
                        want_height: wanted_height_m(editor, x, z, Some(m)).map(blocks),
                        eco,
                        beach: eco.is_some() && beside_beach(editor, x, z),
                    };
                    let Some(pick) = region.mapped_pick(x, z, hint, elev_y, req) else {
                        return;
                    };
                    // Its middle stays out of the road too, so a model without a trunk to
                    // check does not hang its crown over the carriageway.
                    let fit_kept = |models: &[usize], ax: i32, az: i32, dry: bool| {
                        if !editor.owns(ax, az) || editor.on_carriageway(ax, az) || !spot_ok(ax, az)
                        {
                            return None;
                        }
                        let fits = |i: usize, r: u8, pit: bool| {
                            fits_at(ax, az, i, r, pit)
                                && !kept.filter(|_| dry).is_some_and(|k| {
                                    crate::trees::schematic::covers_any(
                                        region.schem(i),
                                        r,
                                        ax,
                                        az,
                                        k,
                                    )
                                })
                        };
                        let (idx, rot) = models.iter().find_map(|&i| {
                            crate::trees::region::turn_to_fit(i, pick.rot, &|i, r| {
                                fits(i, r, false)
                            })
                            .map(|r| (i, r))
                        })?;
                        // A mapped tree may stand in paving. Let its trunk have
                        // that cell, but try to leave the surrounding sidewalk
                        // and parking bays free of low branches and root flares.
                        if idx == pick.model && !fits(idx, rot, true) {
                            // A narrower trunk can still have a wider crown.
                            // Leave room for projecting trim beyond the footprint.
                            if let Some(slim) = pick.street_variant(&|i, r| {
                                let model = region.schem(i);
                                let reach = model.width.max(model.length) / 2 + EAVE_REACH;
                                !building_footprints.is_some_and(|fp| {
                                    fp.any_in(ax - reach, az - reach, ax + reach, az + reach)
                                }) && fits(i, r, true)
                            }) {
                                return Some(slim);
                            }
                        }
                        Some((idx, rot))
                    };
                    let fit = |models: &[usize], ax: i32, az: i32| fit_kept(models, ax, az, false);
                    let reach = Self::mapped_reach(editor);
                    // Beside mapped water, as its own species, genus or leaf type, turned
                    // or stepped aside as it would for a road so its crown keeps off the
                    // water, where one does. Away from water this is the first two
                    // steps below.
                    let dry = kept
                        .is_some()
                        .then(|| {
                            let own = pick.own_models();
                            nearest_fit(editor, x, z, reach, |ax, az| fit_kept(&own, ax, az, true))
                        })
                        .flatten();
                    // As picked where it is mapped; else at the nearest spot off the road as
                    // its own species, genus or leaf type, slimmer models before moving
                    // further; only where none of those fits, a tree of its community.
                    dry.or_else(|| fit(&[pick.model], x, z).map(|found| (x, z, found)))
                        .or_else(|| {
                            let own = pick.own_models();
                            nearest_fit(editor, x, z, reach, |ax, az| fit(&own, ax, az))
                        })
                        .or_else(|| {
                            let other = pick.community_models();
                            if other.is_empty() {
                                return None;
                            }
                            nearest_fit(editor, x, z, reach, |ax, az| fit(&other, ax, az))
                        })
                        .map(|(ax, az, (idx, rot))| (ax, az, idx, rot))
                }
                None => {
                    // Read at the slot, not the request, so the hint describes the
                    // column the trunk lands in.
                    let (hx, hz) = crate::trees::schematic::trunk_slot_s(
                        x,
                        z,
                        region.slot_spacing(density_decided),
                    );
                    // A slot across a tile seam would put this tile's trunk on the
                    // neighbour's undergrowth, so the tree keeps to the requested cell.
                    let (sx, sz) = if editor.owns(hx, hz) {
                        (hx, hz)
                    } else {
                        (x, z)
                    };
                    // Requests from several cells snap to one slot: its first tree stands.
                    if editor.tree_slot_taken(sx, sz) || !spot_ok(sx, sz) || reaches_kept(sx, sz, 0)
                    {
                        return;
                    }
                    let eco = editor.ecoregion(hx, hz);
                    // Kept clear of mapped water: a model whose crown would reach
                    // over it gives way to one that does not, or to none.
                    let fits = |i: usize, r: u8| {
                        fits_at(sx, sz, i, r, false)
                            && !keep_clear.is_some_and(|k| {
                                crate::trees::schematic::covers_any(region.schem(i), r, sx, sz, k)
                            })
                    };
                    let req = crate::trees::region::SlotRequest {
                        want_height: wanted_height_m(editor, hx, hz, None).map(blocks),
                        density_decided,
                        eco,
                        beach: eco.is_some() && beside_beach(editor, hx, hz),
                        tagged: from_tags,
                        wet_ground: matches!(
                            editor.cover_class(hx, hz),
                            crate::land_cover::LC_WETLAND | crate::land_cover::LC_MANGROVES
                        ),
                        fits: Some(&fits),
                    };
                    region
                        .pick_slot(x, z, hint, elev_y, req)
                        .map(|(_, _, idx, rot)| (sx, sz, idx, rot))
                }
            };
            if let Some((sx, sz, idx, rot)) = planted {
                let schem = region.schem(idx);
                let slot_base_y = Self::schem_base(editor, schem, sx, sz, y);
                // A later request would only stamp itself into the trunk standing there.
                let trunk_taken = (slot_base_y..=slot_base_y + 2).any(|wy| {
                    editor.check_for_block_absolute(
                        sx,
                        wy,
                        sz,
                        Some(crate::ground_decoration::WOOD),
                        None,
                    )
                });
                if trunk_taken || !editor.claim_tree_slot(sx, sz) {
                    return;
                }
                crate::trees::schematic::place_schematic_tree(
                    editor,
                    schem,
                    sx,
                    sz,
                    slot_base_y,
                    rot,
                    &blacklist,
                    building_footprints,
                    y,
                );
            }
            return;
        }

        if reaches_kept(x, z, MAX_CANOPY_RADIUS) {
            return;
        }

        // Trunk jitter clamped so the canopy cap always sits above the trunk top.
        let height_jitter = ((variant_idx >> 8) & 0x3) as i32 - 1;
        let min_trunk = if tree.log_height == 0 { 0 } else { 2 };
        let canopy_top = tree
            .leaves_fill
            .iter()
            .map(|((_, _, _), (_, j2, _))| *j2)
            .max()
            .unwrap_or(0);
        let trunk_cap = (canopy_top - 1).max(min_trunk);
        let trunk_height = (tree.log_height + height_jitter)
            .max(min_trunk)
            .min(trunk_cap);

        if tree.log_height > 0 {
            editor.fill_blocks_absolute(
                tree.log_block,
                x,
                base_y,
                z,
                x,
                base_y + trunk_height,
                z,
                None,
                Some(&blacklist),
            );
        }

        let roof_tops = if check_canopy_collision {
            LeafPlacer::sample_roof_tops(
                editor,
                x,
                z,
                base_y,
                base_y + canopy_top,
                building_footprints,
            )
        } else {
            [NO_ROOF; CANOPY_CELLS]
        };

        let placer = LeafPlacer {
            leaves_block: tree.leaves_block,
            accent_block: tree.accent_block,
            accent_chance: tree.accent_chance,
            check_collision: check_canopy_collision,
            footprints: building_footprints,
            origin: (x, z),
            roof_tops,
        };

        // Inner canopy columns — accent only on the outermost ring (below).
        for ((i1, j1, k1), (i2, j2, k2)) in tree.leaves_fill {
            for leaf_x in (x + i1)..=(x + i2) {
                for leaf_y in (base_y + j1)..=(base_y + j2) {
                    for leaf_z in (z + k1)..=(z + k2) {
                        placer.place_core(editor, leaf_x, leaf_y, leaf_z);
                    }
                }
            }
        }

        // Force the apex so the organic gap never leaves the trunk top exposed.
        placer.place_apex_cap(editor, x, base_y + canopy_top, z);

        // Only the outermost non-empty ring gets surface (accent-eligible) leaves.
        let outermost_ring_idx: Option<usize> = tree
            .round_ranges
            .iter()
            .enumerate()
            .rev()
            .find(|(_, r)| !r.is_empty())
            .map(|(i, _)| i);
        for (idx, (round_range, round_pattern)) in
            tree.round_ranges.iter().zip(ROUND_PATTERNS).enumerate()
        {
            let is_surface = Some(idx) == outermost_ring_idx;
            for offset in round_range {
                for &(i, j, k) in round_pattern {
                    let lx = x + i;
                    let ly = base_y + offset + j;
                    let lz = z + k;
                    if is_surface {
                        placer.place_surface(editor, lx, ly, lz);
                    } else {
                        placer.place_core(editor, lx, ly, lz);
                    }
                }
            }
        }

        let branch_roll = ((variant_idx >> 16) & 0xFF) as f32 / 255.0;
        if branch_roll < tree.branch_chance && trunk_height >= 5 {
            let (dx, dz) = match (variant_idx >> 24) & 0x3 {
                0 => (1, 0),
                1 => (-1, 0),
                2 => (0, 1),
                _ => (0, -1),
            };
            let branch_y_off = trunk_height - 2 - ((variant_idx >> 12) & 0x1) as i32;
            let branch_y = base_y + branch_y_off;
            // A branch reaching low over a road is pruned off whole.
            let pruned = (1..=2).any(|step| {
                let (bx, bz) = (x + dx * step, z + dz * step);
                in_headroom(editor, bx, branch_y, bz) || editor.in_drawn(bx, bz)
            });
            if !pruned {
                for step in 1..=2 {
                    editor.set_block_absolute(
                        tree.log_block,
                        x + dx * step,
                        branch_y,
                        z + dz * step,
                        None,
                        Some(&blacklist),
                    );
                }
                // Tapered cluster (Manhattan <= 2): rounder than a 3x3x3 cube.
                let tip_x = x + dx * 2;
                let tip_z = z + dz * 2;
                for ddx in -1i32..=1 {
                    for ddy in -1i32..=1 {
                        for ddz in -1i32..=1 {
                            if ddx.abs() + ddy.abs() + ddz.abs() <= 2 {
                                placer.place_surface(
                                    editor,
                                    tip_x + ddx,
                                    branch_y + ddy,
                                    tip_z + ddz,
                                );
                            }
                        }
                    }
                }
            }
        }

        if tree.drooping {
            let droop_dirs: [(i32, i32); 8] = [
                (2, 0),
                (-2, 0),
                (0, 2),
                (0, -2),
                (1, 1),
                (-1, -1),
                (1, -1),
                (-1, 1),
            ];
            for (idx, &(dx, dz)) in droop_dirs.iter().enumerate() {
                let len_bits = ((variant_idx >> (idx as u32 * 2)) & 0x3) as i32;
                let droop_len = 2 + len_bits;
                let top = base_y + 5;
                for n in 0..droop_len {
                    placer.place_core(editor, x + dx, top - n, z + dz);
                }
            }
        }
    }

    /// A few-block shrub that keeps real-world proportions at low scale, reusing the
    /// type's own log/leaf palette so it still reads as forest cover from altitude.
    #[allow(clippy::too_many_arguments)]
    fn create_micro(
        editor: &mut WorldEditor,
        x: i32,
        base_y: i32,
        z: i32,
        tree: &Tree,
        scale: f64,
        height_m: f64,
        blacklist: &[Block],
    ) {
        let height = ((height_m * scale).round() as i32).clamp(1, 8);
        let trunk = (height - 1).max(0);
        for dy in 0..trunk {
            editor.set_block_absolute(tree.log_block, x, base_y + dy, z, None, Some(blacklist));
        }
        let top = base_y + trunk;
        editor.set_block_absolute(tree.leaves_block, x, top, z, None, Some(blacklist));
        if height >= 3 {
            for (dx, dz) in [(-1, 0), (1, 0), (0, -1), (0, 1)] {
                editor.set_block_absolute(
                    tree.leaves_block,
                    x + dx,
                    top,
                    z + dz,
                    None,
                    Some(blacklist),
                );
            }
        }
        if height >= 5 {
            editor.set_block_absolute(tree.leaves_block, x, top + 1, z, None, Some(blacklist));
        }
    }

    fn get_tree(kind: TreeType, variant_idx: u32) -> Self {
        match kind {
            TreeType::Oak => match variant_idx % 5 {
                0 => Self::oak_standard(),
                1 => Self::oak_tall_slim(),
                2 => Self::oak_bushy(),
                3 => Self::oak_compact(),
                _ => Self::oak_lopsided(),
            },
            TreeType::Spruce => match variant_idx % 3 {
                0 => Self::spruce_standard(),
                1 => Self::spruce_towering(),
                _ => Self::spruce_squat(),
            },
            TreeType::Birch => match variant_idx % 3 {
                0 => Self::birch_standard(),
                1 => Self::birch_tall(),
                _ => Self::birch_cluster(),
            },
            TreeType::DarkOak => match variant_idx % 3 {
                0 => Self::dark_oak_standard(),
                1 => Self::dark_oak_tall_bushy(),
                _ => Self::dark_oak_stunted(),
            },
            TreeType::Jungle => match variant_idx % 2 {
                0 => Self::jungle_standard(),
                _ => Self::jungle_broad(),
            },
            TreeType::Acacia => match variant_idx % 2 {
                0 => Self::acacia_standard(),
                _ => Self::acacia_tall(),
            },
            TreeType::Cherry => match variant_idx % 2 {
                0 => Self::cherry_standard(),
                _ => Self::cherry_weeping(),
            },
            TreeType::TallOak => match variant_idx % 2 {
                0 => Self::tall_oak_standard(),
                _ => Self::tall_oak_giant(),
            },
            TreeType::Pine => match variant_idx % 2 {
                0 => Self::pine_standard(),
                _ => Self::pine_tall(),
            },
            TreeType::Bush => Self::bush(),
            TreeType::AzaleaBush => Self::azalea_bush(),
            TreeType::Willow => Self::willow(),
            TreeType::FloweringOak => Self::flowering_oak(),
            TreeType::Mangrove => Self::mangrove(),
        }
    }

    fn make(
        log_block: Block,
        log_height: i32,
        leaves_block: Block,
        leaves_fill: &'static [(Coord, Coord)],
        round_ranges: [Vec<i32>; 3],
    ) -> Self {
        Self {
            log_block,
            log_height,
            leaves_block,
            leaves_fill,
            round_ranges,
            branch_chance: 0.0,
            accent_block: None,
            accent_chance: 0,
            drooping: false,
        }
    }

    fn with_branch(mut self, chance: f32) -> Self {
        self.branch_chance = chance;
        self
    }

    fn with_accent(mut self, block: Block, chance: u8) -> Self {
        self.accent_block = Some(block);
        self.accent_chance = chance;
        self
    }

    fn drooping(mut self) -> Self {
        self.drooping = true;
        self
    }

    fn oak_standard() -> Self {
        Self::make(
            OAK_LOG,
            8,
            OAK_LEAVES,
            &OAK_LEAVES_FILL_STANDARD,
            [
                (3..=8).rev().collect(),
                (4..=7).rev().collect(),
                (5..=6).rev().collect(),
            ],
        )
        .with_branch(0.30)
    }

    fn oak_tall_slim() -> Self {
        Self::make(
            OAK_LOG,
            10,
            OAK_LEAVES,
            &OAK_LEAVES_FILL_TALL_SLIM,
            [(7..=11).rev().collect(), (8..=10).rev().collect(), vec![]],
        )
        .with_branch(0.40)
    }

    fn oak_bushy() -> Self {
        Self::make(
            OAK_LOG,
            6,
            OAK_LEAVES,
            &OAK_LEAVES_FILL_BUSHY,
            [
                (3..=7).rev().collect(),
                (3..=6).rev().collect(),
                (4..=5).rev().collect(),
            ],
        )
        .with_branch(0.20)
    }

    fn oak_compact() -> Self {
        Self::make(
            OAK_LOG,
            5,
            OAK_LEAVES,
            &OAK_LEAVES_FILL_COMPACT,
            [(2..=5).rev().collect(), (3..=4).rev().collect(), vec![]],
        )
    }

    // Standard oak silhouette with a guaranteed side branch (the branch is the asymmetry).
    fn oak_lopsided() -> Self {
        Self::make(
            OAK_LOG,
            8,
            OAK_LEAVES,
            &OAK_LEAVES_FILL_STANDARD,
            [
                (3..=8).rev().collect(),
                (4..=7).rev().collect(),
                (5..=6).rev().collect(),
            ],
        )
        .with_branch(1.0)
    }

    fn spruce_standard() -> Self {
        Self::make(
            SPRUCE_LOG,
            9,
            SPRUCE_LEAVES,
            &SPRUCE_LEAVES_FILL_STANDARD,
            [vec![9, 7, 6, 4, 3], vec![6, 3], vec![]],
        )
    }

    fn spruce_towering() -> Self {
        Self::make(
            SPRUCE_LOG,
            12,
            SPRUCE_LEAVES,
            &SPRUCE_LEAVES_FILL_TOWERING,
            [vec![12, 10, 8, 6, 4], vec![9, 6, 4], vec![]],
        )
    }

    fn spruce_squat() -> Self {
        Self::make(
            SPRUCE_LOG,
            6,
            SPRUCE_LEAVES,
            &SPRUCE_LEAVES_FILL_SQUAT,
            [vec![6, 4, 3], vec![4, 2], vec![3]],
        )
    }

    fn birch_standard() -> Self {
        Self::make(
            BIRCH_LOG,
            6,
            BIRCH_LEAVES,
            &BIRCH_LEAVES_FILL_STANDARD,
            [(2..=6).rev().collect(), (2..=4).collect(), vec![]],
        )
        .with_branch(0.20)
    }

    fn birch_tall() -> Self {
        Self::make(
            BIRCH_LOG,
            9,
            BIRCH_LEAVES,
            &BIRCH_LEAVES_FILL_TALL,
            [(5..=9).rev().collect(), (6..=8).rev().collect(), vec![]],
        )
        .with_branch(0.25)
    }

    fn birch_cluster() -> Self {
        Self::make(
            BIRCH_LOG,
            4,
            BIRCH_LEAVES,
            &BIRCH_LEAVES_FILL_CLUSTER,
            [(2..=4).rev().collect(), vec![3], vec![]],
        )
    }

    fn dark_oak_standard() -> Self {
        Self::make(
            DARK_OAK_LOG,
            5,
            DARK_OAK_LEAVES,
            &DARK_OAK_LEAVES_FILL_STANDARD,
            [
                (3..=6).rev().collect(),
                (3..=5).rev().collect(),
                (4..=5).rev().collect(),
            ],
        )
        .with_branch(0.40)
    }

    fn dark_oak_tall_bushy() -> Self {
        Self::make(
            DARK_OAK_LOG,
            8,
            DARK_OAK_LEAVES,
            &DARK_OAK_LEAVES_FILL_TALL_BUSHY,
            [
                (4..=9).rev().collect(),
                (5..=8).rev().collect(),
                (6..=7).rev().collect(),
            ],
        )
        .with_branch(0.50)
    }

    fn dark_oak_stunted() -> Self {
        Self::make(
            DARK_OAK_LOG,
            3,
            DARK_OAK_LEAVES,
            &DARK_OAK_LEAVES_FILL_STUNTED,
            [vec![3, 2], vec![2], vec![]],
        )
    }

    fn jungle_standard() -> Self {
        Self::make(
            JUNGLE_LOG,
            10,
            JUNGLE_LEAVES,
            &JUNGLE_LEAVES_FILL_STANDARD,
            [(7..=11).rev().collect(), (8..=10).rev().collect(), vec![]],
        )
        .with_branch(0.50)
    }

    fn jungle_broad() -> Self {
        Self::make(
            JUNGLE_LOG,
            11,
            JUNGLE_LEAVES,
            &JUNGLE_LEAVES_FILL_BROAD,
            [
                (8..=12).rev().collect(),
                (9..=11).rev().collect(),
                (10..=10).rev().collect(),
            ],
        )
        .with_branch(0.60)
    }

    fn acacia_standard() -> Self {
        Self::make(
            ACACIA_LOG,
            6,
            ACACIA_LEAVES,
            &ACACIA_LEAVES_FILL_STANDARD,
            [
                (5..=8).rev().collect(),
                (5..=7).rev().collect(),
                (6..=7).rev().collect(),
            ],
        )
        .with_branch(0.35)
    }

    fn acacia_tall() -> Self {
        Self::make(
            ACACIA_LOG,
            8,
            ACACIA_LEAVES,
            &ACACIA_LEAVES_FILL_TALL,
            [(7..=10).rev().collect(), (8..=9).rev().collect(), vec![9]],
        )
        .with_branch(0.45)
    }

    fn cherry_standard() -> Self {
        Self::make(
            CHERRY_LOG,
            7,
            CHERRY_LEAVES,
            &CHERRY_LEAVES_FILL_STANDARD,
            [
                (4..=9).rev().collect(),
                (5..=8).rev().collect(),
                (6..=7).rev().collect(),
            ],
        )
        .with_branch(0.30)
    }

    fn cherry_weeping() -> Self {
        Self::make(
            CHERRY_LOG,
            6,
            CHERRY_LEAVES,
            &CHERRY_LEAVES_FILL_WEEPING,
            [
                (3..=8).rev().collect(),
                (4..=7).rev().collect(),
                (5..=6).rev().collect(),
            ],
        )
        .drooping()
    }

    fn tall_oak_standard() -> Self {
        Self::make(
            OAK_LOG,
            11,
            OAK_LEAVES,
            &TALL_OAK_LEAVES_FILL_STANDARD,
            [(8..=12).rev().collect(), (9..=11).rev().collect(), vec![10]],
        )
        .with_branch(0.40)
    }

    fn tall_oak_giant() -> Self {
        Self::make(
            OAK_LOG,
            13,
            OAK_LEAVES,
            &TALL_OAK_LEAVES_FILL_GIANT,
            [
                (9..=14).rev().collect(),
                (10..=13).rev().collect(),
                (11..=12).rev().collect(),
            ],
        )
        .with_branch(0.60)
    }

    fn pine_standard() -> Self {
        Self::make(
            SPRUCE_LOG,
            12,
            SPRUCE_LEAVES,
            &PINE_LEAVES_FILL_STANDARD,
            [vec![11, 9, 7, 5], vec![8, 5], vec![]],
        )
    }

    fn pine_tall() -> Self {
        Self::make(
            SPRUCE_LOG,
            15,
            SPRUCE_LEAVES,
            &PINE_LEAVES_FILL_TALL,
            [vec![14, 12, 10, 8, 6], vec![11, 7], vec![]],
        )
    }

    // log_height == 0 → no trunk placed.
    fn bush() -> Self {
        Self::make(
            OAK_LOG,
            0,
            OAK_LEAVES,
            &BUSH_LEAVES_FILL,
            [vec![], vec![], vec![]],
        )
    }

    fn azalea_bush() -> Self {
        Self::make(
            OAK_LOG,
            0,
            AZALEA_LEAVES,
            &BUSH_LEAVES_FILL,
            [vec![], vec![], vec![]],
        )
    }

    fn willow() -> Self {
        Self::make(
            OAK_LOG,
            5,
            OAK_LEAVES,
            &WILLOW_LEAVES_FILL,
            [(4..=6).rev().collect(), (4..=5).rev().collect(), vec![5]],
        )
        .drooping()
    }

    // Oak silhouette with cherry-pink blossom accents on the outermost ring.
    fn flowering_oak() -> Self {
        Self::make(
            OAK_LOG,
            8,
            OAK_LEAVES,
            &OAK_LEAVES_FILL_STANDARD,
            [
                (3..=8).rev().collect(),
                (4..=7).rev().collect(),
                (5..=6).rev().collect(),
            ],
        )
        .with_branch(0.40)
        .with_accent(CHERRY_LEAVES, 18)
    }

    fn mangrove() -> Self {
        Self::make(
            MANGROVE_LOG,
            8,
            MANGROVE_LEAVES,
            &MANGROVE_LEAVES_FILL,
            [
                (5..=10).rev().collect(),
                (6..=9).rev().collect(),
                (7..=8).rev().collect(),
            ],
        )
        .with_branch(0.55)
    }

    /// Get all possible building wall blocks
    fn get_building_wall_blocks() -> Vec<Block> {
        vec![
            BLACKSTONE,
            BLACK_TERRACOTTA,
            BRICK,
            BROWN_CONCRETE,
            BROWN_TERRACOTTA,
            DEEPSLATE_BRICKS,
            END_STONE_BRICKS,
            GRAY_CONCRETE,
            GRAY_TERRACOTTA,
            LIGHT_BLUE_TERRACOTTA,
            LIGHT_GRAY_CONCRETE,
            MUD_BRICKS,
            NETHER_BRICK,
            NETHERITE_BLOCK,
            POLISHED_ANDESITE,
            POLISHED_BLACKSTONE,
            POLISHED_BLACKSTONE_BRICKS,
            POLISHED_DEEPSLATE,
            POLISHED_GRANITE,
            QUARTZ_BLOCK,
            QUARTZ_BRICKS,
            SANDSTONE,
            SMOOTH_SANDSTONE,
            SMOOTH_STONE,
            STONE_BRICKS,
            WHITE_CONCRETE,
            WHITE_TERRACOTTA,
            ORANGE_TERRACOTTA,
            GREEN_STAINED_HARDENED_CLAY,
            BLUE_TERRACOTTA,
            YELLOW_TERRACOTTA,
            BLACK_CONCRETE,
            GRAY_CONCRETE_POWDER,
            CYAN_TERRACOTTA,
            WHITE_CONCRETE,
            GRAY_CONCRETE,
            LIGHT_GRAY_CONCRETE,
            BROWN_CONCRETE,
            RED_CONCRETE,
            ORANGE_TERRACOTTA,
            YELLOW_CONCRETE,
            LIME_CONCRETE,
            GREEN_STAINED_HARDENED_CLAY,
            CYAN_CONCRETE,
            LIGHT_BLUE_CONCRETE,
            BLUE_CONCRETE,
            PURPLE_CONCRETE,
            MAGENTA_CONCRETE,
            RED_TERRACOTTA,
        ]
    }

    /// Get all possible building floor blocks
    fn get_building_floor_blocks() -> Vec<Block> {
        vec![
            GRAY_CONCRETE,
            LIGHT_GRAY_CONCRETE,
            WHITE_CONCRETE,
            SMOOTH_STONE,
            POLISHED_ANDESITE,
            STONE_BRICKS,
            COBBLED_DEEPSLATE,
        ]
    }

    /// Get structural blocks (fences, walls, stairs, slabs, rails, etc.)
    fn get_structural_blocks() -> Vec<Block> {
        vec![
            // Fences
            OAK_FENCE,
            // Walls
            COBBLESTONE_WALL,
            ANDESITE_WALL,
            STONE_BRICK_WALL,
            // Stairs
            OAK_STAIRS,
            // Slabs
            ANDESITE_SLAB,
            OAK_SLAB,
            STONE_BLOCK_SLAB,
            STONE_BRICK_SLAB,
            // Rails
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
            OAK_TRAPDOOR,
            // Ladders
            LADDER,
        ]
    }

    /// Get functional blocks (furniture, decorative items, etc.)
    fn get_functional_blocks() -> Vec<Block> {
        vec![
            // Furniture and functional blocks
            CHEST,
            CRAFTING_TABLE,
            FURNACE,
            ANVIL,
            BREWING_STAND,
            NOTE_BLOCK,
            BOOKSHELF,
            CAULDRON,
            // Beds
            RED_BED_NORTH_HEAD,
            RED_BED_NORTH_FOOT,
            RED_BED_EAST_HEAD,
            RED_BED_EAST_FOOT,
            RED_BED_SOUTH_HEAD,
            RED_BED_SOUTH_FOOT,
            RED_BED_WEST_HEAD,
            RED_BED_WEST_FOOT,
            // Pressure plates and signs
            OAK_PRESSURE_PLATE,
            SIGN,
            // Keep the head of a street light intact under the canopy.
            REDSTONE_LAMP,
            IRON_TRAPDOOR,
            // Glass blocks (windows)
            GLASS,
            BLACK_STAINED_GLASS,
            WHITE_STAINED_GLASS,
            GRAY_STAINED_GLASS,
            LIGHT_GRAY_STAINED_GLASS,
            BROWN_STAINED_GLASS,
            CYAN_STAINED_GLASS,
            BLUE_STAINED_GLASS,
            LIGHT_BLUE_STAINED_GLASS,
            TINTED_GLASS,
            // Carpets
            WHITE_CARPET,
            RED_CARPET,
            // Other structural/building blocks
            IRON_BARS,
            IRON_BLOCK,
            SCAFFOLDING,
            BEDROCK,
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::coordinate_system::cartesian::XZBBox;
    use crate::coordinate_system::geographic::LLBBox;

    // The apex cap must place even on a cell the ~4% organic gap skips.
    #[test]
    fn place_apex_cap_fills_the_organic_gap() {
        let xzbbox = XZBBox::rect_from_min_max(0, 0, 63, 63).unwrap();
        let llbbox = LLBBox::new(54.6, 9.9, 54.61, 9.91).unwrap();
        // Editor is never saved here; a temp dir keeps the path valid + portable.
        let mut editor = WorldEditor::new(std::env::temp_dir(), &xzbbox, llbbox);

        let placer = LeafPlacer {
            leaves_block: OAK_LEAVES,
            accent_block: None,
            accent_chance: 0,
            check_collision: false,
            footprints: None,
            origin: (0, 0),
            roof_tops: [NO_ROOF; CANOPY_CELLS],
        };

        // Pick a gap cell via the same predicate place_with uses (no drift).
        let (gx, gz) = (0..64)
            .flat_map(|x| (0..64).map(move |z| (x, z)))
            .find(|&(x, z)| leaf_gap_at(leaf_hash(x, 10, z)))
            .expect("a 4% gap cell exists in 64x64");

        placer.place_core(&mut editor, gx, 10, gz);
        assert!(
            !editor.check_for_block_absolute(gx, 10, gz, Some(&[OAK_LEAVES]), None),
            "the organic gap should skip this cell"
        );
        placer.place_apex_cap(&mut editor, gx, 10, gz);
        assert!(
            editor.check_for_block_absolute(gx, 10, gz, Some(&[OAK_LEAVES]), None),
            "apex cap must place despite the organic gap"
        );
    }

    // A canopy must drape over a low roof instead of being sliced at the footprint edge.
    #[test]
    fn canopy_clears_a_low_roof_but_not_its_interior() {
        let xzbbox = XZBBox::rect_from_min_max(0, 0, 63, 63).unwrap();
        let llbbox = LLBBox::new(54.6, 9.9, 54.61, 9.91).unwrap();
        let mut editor = WorldEditor::new(std::env::temp_dir(), &xzbbox, llbbox);

        // One-block "roof" at y=20 over a footprint cell next to the tree at (30, 30).
        let (roof_x, roof_z, roof_y) = (31, 30, 20);
        editor.set_block_absolute(SMOOTH_STONE, roof_x, roof_y, roof_z, None, None);

        let mut footprints = BuildingFootprintBitmap::new(&xzbbox);
        footprints.set(roof_x, roof_z);

        let roof_tops = LeafPlacer::sample_roof_tops(&editor, 30, 30, 10, 30, Some(&footprints));
        let placer = LeafPlacer {
            leaves_block: OAK_LEAVES,
            accent_block: None,
            accent_chance: 0,
            check_collision: true,
            footprints: Some(&footprints),
            origin: (30, 30),
            roof_tops,
        };

        assert!(
            placer.blocked(roof_x, roof_y - 5, roof_z),
            "leaves below the roof are inside the building"
        );
        assert!(
            placer.blocked(roof_x, roof_y, roof_z),
            "the roof block itself is not a leaf slot"
        );
        assert!(
            !placer.blocked(roof_x, roof_y + 1, roof_z),
            "leaves above a low roof must survive"
        );
        assert!(
            !placer.blocked(30, roof_y - 5, 30),
            "columns outside the footprint are never culled"
        );
    }

    /// A request from a tile's halo is left to the tile that owns the cell.
    #[test]
    fn a_halo_request_is_left_to_the_owning_tile() {
        let xzbbox = XZBBox::rect_from_min_max(0, 0, 63, 63).unwrap();
        let llbbox = LLBBox::new(54.6, 9.9, 54.61, 9.91).unwrap();
        let has_trunk = |editor: &WorldEditor| editor.check_for_block(30, 2, 30, Some(&[OAK_LOG]));

        let mut halo = WorldEditor::new(std::env::temp_dir(), &xzbbox, llbbox);
        halo.set_strict_bounds(0, 0, 20, 63);
        Tree::create_of_type(
            &mut halo,
            (30, 1, 30),
            TreeType::Oak,
            None,
            None,
            false,
            false,
        );
        assert!(!has_trunk(&halo));

        let mut owner = WorldEditor::new(std::env::temp_dir(), &xzbbox, llbbox);
        owner.set_strict_bounds(21, 0, 63, 63);
        Tree::create_of_type(
            &mut owner,
            (30, 1, 30),
            TreeType::Oak,
            None,
            None,
            false,
            false,
        );
        assert!(has_trunk(&owner));
    }

    // allow_on_paved lets a mapped tree stand on paving, water always rejected
    #[test]
    fn allow_on_paved_lets_dedicated_trees_stand_on_paving_but_never_on_water() {
        let xzbbox = XZBBox::rect_from_min_max(0, 0, 63, 63).unwrap();
        let llbbox = LLBBox::new(54.6, 9.9, 54.61, 9.91).unwrap();
        let has_trunk = |editor: &WorldEditor| editor.check_for_block(30, 2, 30, Some(&[OAK_LOG]));

        // Scattered tree (allow_on_paved = false) on a paved block: rejected.
        let mut editor = WorldEditor::new(std::env::temp_dir(), &xzbbox, llbbox);
        editor.set_block(SMOOTH_STONE, 30, 0, 30, None, None);
        Tree::create_of_type(
            &mut editor,
            (30, 1, 30),
            TreeType::Oak,
            None,
            None,
            false,
            false,
        );
        assert!(
            !has_trunk(&editor),
            "a scattered tree must not grow on a paved surface"
        );

        // Deliberately-mapped tree (allow_on_paved = true) on the same paved block: allowed.
        let mut editor = WorldEditor::new(std::env::temp_dir(), &xzbbox, llbbox);
        editor.set_block(SMOOTH_STONE, 30, 0, 30, None, None);
        Tree::create_of_type(
            &mut editor,
            (30, 1, 30),
            TreeType::Oak,
            None,
            None,
            true,
            false,
        );
        assert!(
            has_trunk(&editor),
            "a dedicated natural=tree node must stand on paving"
        );

        // Water is off-limits even with allow_on_paved = true.
        let mut editor = WorldEditor::new(std::env::temp_dir(), &xzbbox, llbbox);
        editor.set_block(WATER, 30, 0, 30, None, None);
        Tree::create_of_type(
            &mut editor,
            (30, 1, 30),
            TreeType::Oak,
            None,
            None,
            true,
            false,
        );
        assert!(
            !has_trunk(&editor),
            "trees must never stand on water, even when paving is allowed"
        );
    }
}

#[cfg(test)]
mod sealed_surface_tests {
    use super::*;
    use crate::coordinate_system::cartesian::XZBBox;
    use crate::coordinate_system::geographic::LLBBox;
    use crate::floodfill_cache::SealedSurfaceBitmap;
    use std::sync::Arc;

    fn column_is_empty(editor: &WorldEditor, x: i32, z: i32) -> bool {
        !(0..40).any(|y| editor.block_exists_absolute(x, y, z))
    }

    fn editor_with_sealed_column(xzbbox: &XZBBox) -> WorldEditor<'_> {
        let llbbox = LLBBox::new(46.0, 7.7, 46.01, 7.71).unwrap();
        let mut editor = WorldEditor::new(std::env::temp_dir(), xzbbox, llbbox);
        let mut mask = SealedSurfaceBitmap::new(xzbbox);
        mask.set(16, 16);
        editor.set_sealed_surface(Arc::new(mask));
        editor
    }

    #[test]
    fn scattered_trees_stay_off_a_sealed_column() {
        let xzbbox = XZBBox::rect_from_min_max(0, 0, 31, 31).unwrap();
        let mut editor = editor_with_sealed_column(&xzbbox);

        Tree::create(&mut editor, (16, 0, 16), None, None);
        assert!(
            column_is_empty(&editor, 16, 16),
            "a court or road column must stay clear"
        );

        Tree::create(&mut editor, (20, 0, 20), None, None);
        assert!(
            !column_is_empty(&editor, 20, 20),
            "open ground next to it still gets its tree"
        );
    }

    #[test]
    fn a_mapped_tree_node_still_stands_on_a_sealed_column() {
        let xzbbox = XZBBox::rect_from_min_max(0, 0, 31, 31).unwrap();
        let mut editor = editor_with_sealed_column(&xzbbox);

        Tree::create_of_type(
            &mut editor,
            (16, 0, 16),
            TreeType::Oak,
            None,
            None,
            true,
            false,
        );
        assert!(
            !column_is_empty(&editor, 16, 16),
            "natural=tree is mapped on purpose and keeps its paving exception"
        );
    }
}

#[cfg(test)]
mod scale_tests {
    use super::*;
    use crate::coordinate_system::cartesian::XZBBox;
    use crate::coordinate_system::geographic::LLBBox;

    /// Tallest block placed in the column at (x, z), or None if the column is empty.
    fn tree_top(editor: &WorldEditor, x: i32, z: i32) -> Option<i32> {
        (0..40)
            .rev()
            .find(|&y| editor.block_exists_absolute(x, y, z))
    }

    fn place_at_scale(scale: f64) -> Option<i32> {
        let xzbbox = XZBBox::rect_from_min_max(0, 0, 31, 31).unwrap();
        let llbbox = LLBBox::new(46.0, 7.7, 46.01, 7.71).unwrap();
        let mut editor = WorldEditor::new(std::env::temp_dir(), &xzbbox, llbbox);
        editor.set_projection_info("local", scale);
        Tree::create_of_type(
            &mut editor,
            (16, 0, 16),
            TreeType::Oak,
            None,
            None,
            false,
            false,
        );
        tree_top(&editor, 16, 16)
    }

    #[test]
    fn trees_shrink_with_the_world_scale() {
        // At scale 1.0 a full model is placed: a real tree, many blocks tall.
        let full = place_at_scale(1.0).expect("a tree must be placed at scale 1.0");
        assert!(
            full >= 5,
            "scale 1.0 must place a full-size tree, got {full} blocks"
        );

        // At scale 0.1 one block is 10 m. A 25 m tree must be ~3 blocks, not ~15
        // (which would be a 150 m tree towering over the terrain).
        let micro = place_at_scale(0.1).expect("a tree must still be placed at scale 0.1");
        assert!(
            micro <= 4,
            "scale 0.1 must place a proportional shrub, got {micro} blocks (~{} m)",
            micro * 10
        );
        assert!(
            micro < full,
            "a low-scale tree must be shorter than a full one"
        );
    }

    #[test]
    fn micro_tree_height_tracks_scale_monotonically() {
        let a = place_at_scale(0.1).unwrap();
        let b = place_at_scale(0.2).unwrap();
        let c = place_at_scale(0.3).unwrap();
        assert!(
            a <= b && b <= c,
            "height must grow with scale: {a} <= {b} <= {c}"
        );
    }
}

#[cfg(test)]
mod height_tests {
    use super::*;
    use crate::canopy::{CanopyData, CANOPY_NODATA};
    use crate::coordinate_system::cartesian::XZBBox;
    use crate::coordinate_system::geographic::LLBBox;
    use crate::floodfill_cache::HeldColumns;
    use crate::ground::Ground;
    use crate::trees::mapped::MappedTree;
    use crate::trees::tree_library::SizeFilter;
    use crate::trees::tree_pack::TreePackSource;
    use std::collections::HashMap;
    use std::sync::Arc;

    /// 64 x 64 world: a 20 m crown over x, z in 8..=16, bare ground elsewhere,
    /// unmeasured from x = 56 on.
    fn editor_with_canopy(xzbbox: &XZBBox, scale: f64, pack: bool) -> WorldEditor<'_> {
        let mut grid = vec![0u8; 64 * 64];
        for z in 0..64 {
            for x in 0..64 {
                if x >= 56 {
                    grid[z * 64 + x] = CANOPY_NODATA;
                } else if (8..=16).contains(&x) && (8..=16).contains(&z) {
                    grid[z * 64 + x] = 20;
                }
            }
        }
        let ground = Ground::new_flat_canopy_test(CanopyData::from_grid(grid, 64, 64), 64, 64);
        let llbbox = LLBBox::new(48.0, 11.0, 48.001, 11.001).unwrap();
        let mut editor = WorldEditor::new(std::env::temp_dir(), xzbbox, llbbox);
        editor.set_ground(Arc::new(ground));
        editor.set_ground_origin(0, 0);
        editor.set_projection_info("local", scale);
        if pack {
            let src = TreePackSource::embedded("eur");
            let lib = crate::trees::region::RegionLibrary::load(
                &src,
                scale,
                0,
                scale,
                SizeFilter::default(),
                false,
            )
            .unwrap();
            editor.set_tree_pack(Arc::new(lib));
        }
        editor
    }

    #[test]
    fn the_canopy_map_sets_the_wanted_height() {
        let xzbbox = XZBBox::rect_from_min_max(0, 0, 63, 63).unwrap();
        let editor = editor_with_canopy(&xzbbox, 1.0, false);
        assert_eq!(wanted_height_m(&editor, 12, 12, None), Some(20.0));
        // Beside the crown: a neighbour's height, not a random one.
        assert_eq!(wanted_height_m(&editor, 22, 12, None), Some(20.0));
        // Measured bare far from any crown: a young tree.
        let young = wanted_height_m(&editor, 40, 40, None).unwrap();
        assert!(
            (YOUNG_TREE_M.0..=YOUNG_TREE_M.1).contains(&young),
            "{young}"
        );
        // Unmeasured: nothing to go by.
        assert_eq!(wanted_height_m(&editor, 60, 40, None), None);

        // A mapped tree the map misses takes the fallback, never a random giant,
        // and a height tag beats the map.
        let untagged = crate::trees::mapped::MappedTree::from_tags(&HashMap::new(), 1);
        assert_eq!(
            wanted_height_m(&editor, 40, 40, Some(&untagged)),
            Some(MAPPED_TREE_M)
        );
        let tagged = crate::trees::mapped::MappedTree::from_tags(
            &HashMap::from([("height".to_string(), "7".to_string())]),
            1,
        );
        assert_eq!(wanted_height_m(&editor, 12, 12, Some(&tagged)), Some(7.0));
    }

    // A crown beside a house keeps its leaves out from under its eave, as from under its roof.
    #[test]
    fn a_crown_keeps_out_from_under_an_eave() {
        let xzbbox = XZBBox::rect_from_min_max(0, 0, 63, 63).unwrap();
        let leaves = |e: &WorldEditor, y0: i32, y1: i32| -> Vec<i32> {
            (13..=32)
                .flat_map(|x| (13..=14).flat_map(move |z| (y0..y1).map(move |y| (x, y, z))))
                .filter(|&(x, y, z)| {
                    e.get_block_absolute(x, y, z)
                        .is_some_and(|b| b.name().ends_with("_leaves"))
                })
                .map(|(_, y, _)| y)
                .collect()
        };
        let mut open = editor_with_canopy(&xzbbox, 1.0, true);
        Tree::create_from_canopy(&mut open, (14, 1, 11), None, None);
        let mut ys = leaves(&open, 1, 60);
        ys.sort();
        let eave = *ys.get(ys.len() / 2).expect("the crown reaches");
        let mut editor = editor_with_canopy(&xzbbox, 1.0, true);
        let mut fp = crate::floodfill_cache::BuildingFootprintBitmap::new(&xzbbox);
        for x in 15..=30 {
            for z in 15..=30 {
                fp.set(x, z);
            }
        }
        for x in 13..=32 {
            for z in 13..=14 {
                editor.set_block_absolute(BRICK_SLAB, x, eave, z, None, None);
            }
        }
        Tree::create_from_canopy(&mut editor, (14, 1, 11), Some(&fp), None);
        assert!(leaves(&editor, 1, eave).is_empty());

        // A trunk standing under the eave keeps its wood below it.
        let wood = |e: &WorldEditor| {
            (0..64)
                .flat_map(|x| (0..=14).flat_map(move |z| (1..eave).map(move |y| (x, y, z))))
                .filter(|&(x, y, z)| {
                    e.get_block_absolute(x, y, z)
                        .is_some_and(|b| b.name().ends_with("_log"))
                })
                .count()
        };
        let mut open = editor_with_canopy(&xzbbox, 1.0, true);
        Tree::create_from_canopy(&mut open, (16, 1, 13), None, None);
        let mut beside = editor_with_canopy(&xzbbox, 1.0, true);
        for x in 13..=32 {
            for z in 13..=14 {
                beside.set_block_absolute(BRICK_SLAB, x, eave, z, None, None);
            }
        }
        Tree::create_from_canopy(&mut beside, (16, 1, 13), Some(&fp), None);
        assert!(wood(&open) > 0);
        assert_eq!(wood(&beside), wood(&open));
    }

    // A placed drawing and the block round it take no trunk and no crown; beside it a tree stands.
    #[test]
    fn trees_keep_out_of_a_placed_drawing_and_the_block_round_it() {
        let xzbbox = XZBBox::rect_from_min_max(0, 0, 63, 63).unwrap();
        let mut mask = crate::floodfill_cache::CoordinateBitmap::new(&xzbbox);
        for x in 14..=31 {
            for z in 14..=31 {
                mask.set(x, z);
            }
        }
        let held_by = Arc::new(HeldColumns::new(vec![mask.clone()]).unwrap());
        let grown = |e: &WorldEditor, held: bool| {
            (0..64)
                .flat_map(|x| (0..64).map(move |z| (x, z)))
                .filter(|&(x, z)| mask.contains(x, z) == held)
                .flat_map(|(x, z)| (1..80).map(move |y| (x, y, z)))
                .filter(|&(x, y, z)| {
                    e.get_block_absolute(x, y, z).is_some_and(|b| {
                        b.name().ends_with("_leaves") || b.name().ends_with("_log")
                    })
                })
                .count()
        };
        for pack in [true, false] {
            let mut inside = editor_with_canopy(&xzbbox, 1.0, pack);
            inside.set_drawn(Arc::clone(&held_by));
            Tree::create_from_canopy(&mut inside, (15, 1, 15), None, None);
            assert_eq!(grown(&inside, true) + grown(&inside, false), 0);
            let mut open = editor_with_canopy(&xzbbox, 1.0, pack);
            Tree::create_from_canopy(&mut open, (14, 1, 11), None, None);
            assert!(grown(&open, true) > 0, "the crown reaches in");
            let mut beside = editor_with_canopy(&xzbbox, 1.0, pack);
            beside.set_drawn(Arc::clone(&held_by));
            Tree::create_from_canopy(&mut beside, (14, 1, 11), None, None);
            assert_eq!(grown(&beside, true), 0);
            assert_eq!(grown(&beside, false), grown(&open, false), "pack {pack}");
        }
    }

    /// Log cells a world holds in (or out of) the square `lo..=hi`.
    fn logs(e: &WorldEditor, lo: i32, hi: i32, held: bool) -> Vec<(i32, i32, i32)> {
        let square = move |x: i32, z: i32| (lo..=hi).contains(&x) && (lo..=hi).contains(&z);
        (0..64)
            .flat_map(|x| (0..64).map(move |z| (x, z)))
            .filter(|&(x, z)| square(x, z) == held)
            .flat_map(|(x, z)| (1..80).map(move |y| (x, y, z)))
            .filter(|&(x, y, z)| {
                e.get_block_absolute(x, y, z)
                    .is_some_and(|b| b.name().ends_with("_log"))
            })
            .collect()
    }

    fn held_square(xzbbox: &XZBBox, lo: i32, hi: i32) -> Arc<HeldColumns> {
        let mut mask = crate::floodfill_cache::CoordinateBitmap::new(xzbbox);
        for x in lo..=hi {
            for z in lo..=hi {
                mask.set(x, z);
            }
        }
        Arc::new(HeldColumns::new(vec![mask]).unwrap())
    }

    // A model whose trunk or branch a drawing would cut gives way to one it would not; it is not cut.
    #[test]
    fn a_pack_tree_whose_wood_a_drawing_would_cut_gives_way() {
        let xzbbox = XZBBox::rect_from_min_max(0, 0, 63, 63).unwrap();
        let held_by = held_square(&xzbbox, 14, 31);
        let mapped = MappedTree::from_tags(&HashMap::new(), 7);
        let mut reaching = 0;
        for x in 16..=29 {
            let mut open = editor_with_canopy(&xzbbox, 1.0, true);
            Tree::create_mapped(&mut open, (x, 1, 13), &mapped, None, None);
            if logs(&open, 14, 31, true).is_empty() {
                continue;
            }
            reaching += 1;
            let mut beside = editor_with_canopy(&xzbbox, 1.0, true);
            beside.set_drawn(Arc::clone(&held_by));
            Tree::create_mapped(&mut beside, (x, 1, 13), &mapped, None, None);
            assert!(logs(&beside, 14, 31, true).is_empty(), "{x}");
            assert!(
                !logs(&beside, 14, 31, false).is_empty(),
                "{x}: a tree stands beside"
            );
            assert_ne!(
                logs(&beside, 14, 31, false),
                logs(&open, 14, 31, false),
                "{x}"
            );
        }
        assert!(reaching > 0, "some model's wood reaches in");
    }

    // A mapped tree in the block round a drawing stands beside it; on the drawing it goes.
    #[test]
    fn a_mapped_tree_beside_a_drawing_steps_aside() {
        let xzbbox = XZBBox::rect_from_min_max(0, 0, 63, 63).unwrap();
        let held_by = held_square(&xzbbox, 13, 32);
        let mapped = MappedTree::from_tags(&HashMap::new(), 7);
        for pack in [true, false] {
            let mut beside = editor_with_canopy(&xzbbox, 1.0, pack);
            beside.set_drawn(Arc::clone(&held_by));
            Tree::create_mapped(&mut beside, (22, 1, 13), &mapped, None, None);
            assert!(logs(&beside, 13, 32, true).is_empty());
            assert!(!logs(&beside, 13, 32, false).is_empty(), "pack {pack}");
            let mut on = editor_with_canopy(&xzbbox, 1.0, pack);
            on.set_drawn(Arc::clone(&held_by));
            Tree::create_mapped(&mut on, (22, 1, 20), &mapped, None, None);
            assert!(logs(&on, 0, 63, true).is_empty(), "pack {pack}");
        }
    }

    /// Height of everything one tree placed at (12, 12) stamped, in blocks.
    fn planted_height(scale: f64) -> i32 {
        let xzbbox = XZBBox::rect_from_min_max(0, 0, 63, 63).unwrap();
        let mut editor = editor_with_canopy(&xzbbox, scale, true);
        Tree::create_from_canopy(&mut editor, (12, 1, 12), None, None);
        let ys: Vec<i32> = (0..64)
            .flat_map(|x| (0..64).map(move |z| (x, z)))
            .flat_map(|(x, z)| (0..120).map(move |y| (x, y, z)))
            .filter(|&(x, y, z)| editor.block_exists_absolute(x, y, z))
            .map(|(_, y, _)| y)
            .collect();
        assert!(!ys.is_empty(), "a tree stands at scale {scale}");
        ys.iter().max().unwrap() - ys.iter().min().unwrap() + 1
    }

    #[test]
    fn a_slot_keeps_the_first_tree_planted_in_it() {
        let xzbbox = XZBBox::rect_from_min_max(0, 0, 63, 63).unwrap();
        let mut editor = editor_with_canopy(&xzbbox, 1.0, true);
        let snapshot = |e: &WorldEditor| -> Vec<Option<Block>> {
            (0..64)
                .flat_map(|x| (0..64).map(move |z| (x, z)))
                .flat_map(|(x, z)| (0..60).map(move |y| (x, y, z)))
                .map(|(x, y, z)| e.get_block_absolute(x, y, z))
                .collect()
        };
        // Two requests in one lattice cell share its slot; the second asks for
        // another leaf type, so stamping it too would graft a second tree on.
        let before = snapshot(&editor);
        let cell = (25..45)
            .step_by(5)
            .flat_map(|x| (25..45).step_by(5).map(move |z| (x, z)))
            .find(|&(x, z)| {
                Tree::create_of_type(
                    &mut editor,
                    (x, 1, z),
                    TreeType::Spruce,
                    None,
                    None,
                    true,
                    true,
                );
                snapshot(&editor) != before
            })
            .expect("some cell holds a tree");
        let planted = snapshot(&editor);
        let (x, z) = (cell.0 + 2, cell.1 + 3);
        Tree::create_of_type(
            &mut editor,
            (x, 1, z),
            TreeType::Oak,
            None,
            None,
            true,
            true,
        );
        assert!(snapshot(&editor) == planted, "the slot was stamped twice");
    }

    // A 20 m crown is a 20 m tree next to equally scaled buildings: 20 blocks
    // at 1:1, 10 at half scale, never the same blocks at every scale.
    #[test]
    fn a_measured_crown_scales_with_the_world() {
        let full = planted_height(1.0);
        let half = planted_height(0.5);
        assert!((16..=24).contains(&full), "1:1 gave {full}");
        assert!((7..=13).contains(&half), "1:2 gave {half}");
    }
}

#[cfg(test)]
mod road_clearance_tests {
    use super::*;
    use crate::canopy::{CanopyData, CANOPY_NODATA};
    use crate::coordinate_system::cartesian::XZBBox;
    use crate::coordinate_system::geographic::LLBBox;
    use crate::floodfill_cache::{CoordinateBitmap, SealedSurfaceBitmap};
    use crate::ground::Ground;
    use crate::trees::mapped::MappedTree;
    use crate::trees::tree_library::SizeFilter;
    use crate::trees::tree_pack::TreePackSource;
    use std::collections::HashMap;
    use std::sync::Arc;

    const SIZE: i32 = 96;
    /// A road across the world: carriageway on z 44..=51, a footway beside it on 52..=53.
    const ROAD: std::ops::RangeInclusive<i32> = 44..=51;
    const FOOTWAY: std::ops::RangeInclusive<i32> = 52..=53;

    fn editor_with_road(xzbbox: &XZBBox, pack: bool) -> WorldEditor<'_> {
        editor_with(xzbbox, pack, true)
    }

    fn editor_with(xzbbox: &XZBBox, pack: bool, road: bool) -> WorldEditor<'_> {
        editor_at(xzbbox, pack, road, 1.0)
    }

    fn editor_at(xzbbox: &XZBBox, pack: bool, road: bool, scale: f64) -> WorldEditor<'_> {
        let n = SIZE as usize;
        let canopy = CanopyData::from_grid(vec![CANOPY_NODATA; n * n], n, n);
        let llbbox = LLBBox::new(48.0, 11.0, 48.001, 11.001).unwrap();
        let mut editor = WorldEditor::new(std::env::temp_dir(), xzbbox, llbbox);
        editor.set_ground(Arc::new(Ground::new_flat_canopy_test(canopy, n, n)));
        editor.set_ground_origin(0, 0);
        editor.set_projection_info("local", scale);
        let mut sealed = SealedSurfaceBitmap::new(xzbbox);
        let mut carriageway = CoordinateBitmap::new(xzbbox);
        for x in 0..SIZE {
            for z in ROAD {
                sealed.set(x, z);
                carriageway.set(x, z);
            }
            for z in FOOTWAY {
                sealed.set(x, z);
            }
        }
        if road {
            editor.set_sealed_surface(Arc::new(sealed));
            editor.set_carriageway(Arc::new(carriageway));
        }
        if pack {
            let src = TreePackSource::embedded("eur");
            let lib = crate::trees::region::RegionLibrary::load(
                &src,
                1.0,
                0,
                1.0,
                SizeFilter::default(),
                false,
            )
            .unwrap();
            editor.set_tree_pack(Arc::new(lib));
        }
        editor
    }

    fn is_wood(b: Block) -> bool {
        crate::ground_decoration::WOOD.contains(&b)
    }

    /// Tree blocks standing in the headroom over the columns `over` picks.
    fn in_the_way(editor: &WorldEditor, over: impl Fn(i32, i32) -> bool) -> Vec<(i32, i32, i32)> {
        let mut found = Vec::new();
        for x in 0..SIZE {
            for z in 0..SIZE {
                let Some(h) = headroom(editor, x, z).filter(|_| over(x, z)) else {
                    continue;
                };
                let ground = editor.get_ground_level(x, z);
                for y in ground + 1..=ground + h {
                    if editor.get_block_absolute(x, y, z).is_some() {
                        found.push((x, y, z));
                    }
                }
            }
        }
        found
    }

    fn wood_count(editor: &WorldEditor) -> usize {
        (0..SIZE)
            .flat_map(|x| (0..SIZE).map(move |z| (x, z)))
            .flat_map(|(x, z)| (-4..40).map(move |y| (x, y, z)))
            .filter(|&(x, y, z)| editor.get_block_absolute(x, y, z).is_some_and(is_wood))
            .count()
    }

    #[test]
    fn scattered_trees_leave_the_road_and_footway_clear() {
        for pack in [false, true] {
            let xzbbox = XZBBox::rect_from_min_max(0, 0, SIZE - 1, SIZE - 1).unwrap();
            let mut editor = editor_with_road(&xzbbox, pack);
            for x in (2..SIZE - 2).step_by(3) {
                for z in (2..SIZE - 2).step_by(3) {
                    Tree::create_from_canopy(&mut editor, (x, 1, z), None, None);
                }
            }
            assert!(
                wood_count(&editor) > 0,
                "pack {pack}: the verges still get trees"
            );
            let blocked = in_the_way(&editor, |_, _| true);
            assert!(
                blocked.is_empty(),
                "pack {pack}: tree blocks in the headroom at {:?}",
                &blocked[..blocked.len().min(8)]
            );
        }
    }

    /// Players and vehicles keep their size, so a bigger world does not clear more air.
    #[test]
    fn headroom_stops_growing_past_one_to_one() {
        let xzbbox = XZBBox::rect_from_min_max(0, 0, SIZE - 1, SIZE - 1).unwrap();
        let road = *ROAD.start();
        let path = *FOOTWAY.start();
        let at = |scale: f64| {
            let editor = editor_at(&xzbbox, false, true, scale);
            (headroom(&editor, 5, road), headroom(&editor, 5, path))
        };
        assert_eq!(at(1.0), (Some(4), Some(3)));
        assert_eq!(at(4.0), at(1.0));
        assert_eq!(at(0.5), (Some(2), Some(2)));
        assert_eq!(headroom(&editor_at(&xzbbox, false, true, 1.0), 5, 5), None);
    }

    /// A tree a few blocks tall in a scaled-down world keeps its leaves on a sidewalk,
    /// and one mapped in the road steps off it, though the road is wider than its reach
    /// in metres.
    #[test]
    fn micro_trees_keep_their_leaves_and_step_off_the_road() {
        let xzbbox = XZBBox::rect_from_min_max(0, 0, SIZE - 1, SIZE - 1).unwrap();
        let mut editor = editor_at(&xzbbox, false, true, 0.2);
        let mapped = MappedTree::from_tags(&HashMap::new(), 1);
        let on_path = (20, *FOOTWAY.start());
        Tree::create_mapped(&mut editor, (on_path.0, 1, on_path.1), &mapped, None, None);
        assert!(
            (0..40).any(|y| editor
                .get_block_absolute(on_path.0, y, on_path.1)
                .is_some_and(|b| !is_wood(b))),
            "the sidewalk tree keeps its crown"
        );
        let in_road = (60, *ROAD.end() - 2);
        Tree::create_mapped(&mut editor, (in_road.0, 1, in_road.1), &mapped, None, None);
        let planted: Vec<(i32, i32)> = (in_road.1 - 4..=in_road.1 + 4)
            .map(|z| (in_road.0, z))
            .chain((in_road.0 - 4..=in_road.0 + 4).map(|x| (x, in_road.1)))
            .filter(|&(x, z)| (0..40).any(|y| editor.get_block_absolute(x, y, z).is_some()))
            .collect();
        assert!(!planted.is_empty(), "the tree in the road is kept");
        let trunk_in_road = planted.iter().any(|&(x, z)| {
            editor.on_carriageway(x, z)
                && (0..40).any(|y| editor.get_block_absolute(x, y, z).is_some_and(is_wood))
        });
        assert!(
            !trunk_in_road,
            "and its trunk stands off the road: {planted:?}"
        );
    }

    #[test]
    fn mapped_crowns_spare_street_lamps_and_glazing() {
        let bbox = XZBBox::rect_from_min_max(0, 0, SIZE - 1, SIZE - 1).unwrap();
        let tree = MappedTree::from_tags(&HashMap::new(), 1);
        let plant = |e: &mut WorldEditor| Tree::create_mapped(e, (20, 1, 52), &tree, None, None);
        let mut open = editor_with_road(&bbox, true);
        plant(&mut open);
        let mut lit = editor_with_road(&bbox, true);
        // Place street furniture where this same crown would put its leaves.
        let mut leaves = (3..40)
            .flat_map(|y| (5..36).flat_map(move |x| (37..68).map(move |z| (x, y, z))))
            .filter(|&(x, y, z)| {
                open.get_block_absolute(x, y, z)
                    .is_some_and(|b| !is_wood(b))
            });
        let places = [REDSTONE_LAMP, IRON_TRAPDOOR, BLACK_STAINED_GLASS].map(|block| {
            let (x, y, z) = leaves.next().expect("mapped crown");
            lit.set_block_absolute(block, x, y, z, None, None);
            (x, y, z, block)
        });
        plant(&mut lit);
        for (x, y, z, block) in places {
            assert_eq!(lit.get_block_absolute(x, y, z), Some(block));
        }
        assert!(blocks_near(&lit, 20, 52, 16) > places.len());
    }

    /// Blocks standing within `r` of (x, z).
    fn blocks_near(editor: &WorldEditor, x: i32, z: i32, r: i32) -> usize {
        (x - r..=x + r)
            .flat_map(|bx| (z - r..=z + r).map(move |bz| (bx, bz)))
            .flat_map(|(bx, bz)| (-4..40).map(move |y| (bx, y, bz)))
            .filter(|&(bx, y, bz)| editor.get_block_absolute(bx, y, bz).is_some())
            .count()
    }

    /// Where the model a slot picks would put wood in the road, the slot still holds a
    /// tree: the model turns or gives way to one that keeps off.
    #[test]
    fn a_tree_whose_model_reaches_into_the_road_still_stands() {
        let xzbbox = XZBBox::rect_from_min_max(0, 0, SIZE - 1, SIZE - 1).unwrap();
        let mut open = editor_with(&xzbbox, true, false);
        let mut beside = editor_with_road(&xzbbox, true);
        let requests: Vec<(i32, i32)> = (4..SIZE - 4)
            .step_by(5)
            .flat_map(|x| [(x, *ROAD.start() - 3), (x, *FOOTWAY.end() + 3)])
            .collect();
        let (mut planted_open, mut planted_beside) = (0, 0);
        for &(x, z) in &requests {
            let before = blocks_near(&open, x, z, 16);
            Tree::create_from_canopy(&mut open, (x, 1, z), None, None);
            planted_open += usize::from(blocks_near(&open, x, z, 16) > before);
            let before = blocks_near(&beside, x, z, 16);
            Tree::create_from_canopy(&mut beside, (x, 1, z), None, None);
            planted_beside += usize::from(blocks_near(&beside, x, z, 16) > before);
        }
        let spilled = (0..SIZE)
            .flat_map(|x| ROAD.chain(FOOTWAY).map(move |z| (x, z)))
            .filter(|&(x, z)| {
                (1..=4).any(|y| open.get_block_absolute(x, y, z).is_some_and(is_wood))
            })
            .count();
        assert!(spilled > 0, "some models picked here reach into the road");
        assert!(planted_open > 0);
        // Slimmer stand-ins can leave a neighbour's slot free, so there may be more.
        assert!(
            planted_beside >= planted_open,
            "{planted_beside} trees beside the road, {planted_open} without it"
        );
        let blocked = in_the_way(&beside, |_, _| true);
        assert!(
            blocked.is_empty(),
            "tree blocks in the headroom at {blocked:?}"
        );
    }

    /// With measured trees, the trees that fill a canopy or a wood put no block over
    /// mapped water, while trees still line its banks; one OSM maps beside it stands,
    /// stepped aside.
    #[test]
    fn with_measured_trees_crowns_keep_off_mapped_water() {
        let xzbbox = XZBBox::rect_from_min_max(0, 0, SIZE - 1, SIZE - 1).unwrap();
        // A stream across the world where the road would be, kept clear a block beyond.
        let mut keep = CoordinateBitmap::new(&xzbbox);
        for x in 0..SIZE {
            for z in *ROAD.start() - 1..=*ROAD.end() + 1 {
                keep.set(x, z);
            }
        }
        let keep = Arc::new(keep);
        let over_water = |e: &WorldEditor| {
            (0..SIZE)
                .flat_map(|x| ROAD.map(move |z| (x, z)))
                .filter(|&(x, z)| (-4..60).any(|y| e.get_block_absolute(x, y, z).is_some()))
                .count()
        };
        let requests: Vec<(i32, i32)> = (4..SIZE - 4)
            .step_by(5)
            .flat_map(|x| [3, 8].map(|d| [(x, *ROAD.start() - d), (x, *ROAD.end() + d)]))
            .flatten()
            .collect();
        for pack in [false, true] {
            let mut open = editor_with(&xzbbox, pack, false);
            let mut kept = editor_with(&xzbbox, pack, false);
            kept.set_tree_keep_clear(Arc::clone(&keep));
            for e in [&mut open, &mut kept] {
                for &(x, z) in &requests {
                    Tree::create_from_canopy(e, (x, 1, z), None, None);
                    Tree::create_of_type(e, (x + 2, 1, z), TreeType::Oak, None, None, false, false);
                }
            }
            assert!(over_water(&open) > 0, "pack {pack}: some crowns reach over");
            assert_eq!(over_water(&kept), 0, "pack {pack}: blocks over the water");
            assert!(
                wood_count(&kept) > 0,
                "pack {pack}: trees still line the banks"
            );
        }
        let mut kept = editor_with(&xzbbox, true, false);
        kept.set_tree_keep_clear(keep);
        let mapped = MappedTree::from_tags(&HashMap::new(), 1);
        Tree::create_mapped(&mut kept, (40, 1, *ROAD.start() - 2), &mapped, None, None);
        assert!(wood_count(&kept) > 0, "the mapped tree stands");
        assert_eq!(over_water(&kept), 0, "and its crown keeps off the water");
    }

    #[test]
    fn a_mapped_tree_in_the_road_moves_out_of_it() {
        for pack in [false, true] {
            let xzbbox = XZBBox::rect_from_min_max(0, 0, SIZE - 1, SIZE - 1).unwrap();
            let mut editor = editor_with_road(&xzbbox, pack);
            let mapped = MappedTree::from_tags(&HashMap::new(), 1);
            // Two blocks in from the road's edge, as a street tree on a road drawn too wide.
            for x in (10..SIZE - 10).step_by(12) {
                Tree::create_mapped(&mut editor, (x, 1, 50), &mapped, None, None);
            }
            let in_road = in_the_way(&editor, |x, z| editor.on_carriageway(x, z));
            let wood_in_road: Vec<_> = in_road
                .iter()
                .filter(|&&(x, y, z)| editor.get_block_absolute(x, y, z).is_some_and(is_wood))
                .collect();
            assert!(
                wood_in_road.is_empty(),
                "pack {pack}: wood in the road at {:?}",
                &wood_in_road[..wood_in_road.len().min(8)]
            );
            assert!(
                in_road.is_empty(),
                "pack {pack}: leaves low over the road at {:?}",
                &in_road[..in_road.len().min(8)]
            );
            assert!(wood_count(&editor) > 0, "pack {pack}: the trees were kept");
        }
    }

    #[test]
    fn a_one_block_trunk_moves_to_the_nearest_column_off_the_road() {
        let xzbbox = XZBBox::rect_from_min_max(0, 0, SIZE - 1, SIZE - 1).unwrap();
        let mut editor = editor_with_road(&xzbbox, false);
        let mapped = MappedTree::from_tags(&HashMap::new(), 1);
        Tree::create_mapped(&mut editor, (40, 1, 50), &mapped, None, None);
        let trunk = (*ROAD.end() + 1, editor.get_absolute_y(40, 1, 52));
        assert!(
            editor
                .get_block_absolute(40, trunk.1, trunk.0)
                .is_some_and(is_wood),
            "the trunk stands on the footway beside the road"
        );
    }
}
