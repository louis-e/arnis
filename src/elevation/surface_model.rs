//! Buildings and trees out of a surface model.
//!
//! Where Mapterhorn has no national terrain model it falls back to GLO-30, a radar surface
//! model: the roofs and treetops it sees count as ground. A town sits several metres high,
//! a city of towers on a hill of its own, and a forest stands as a plateau with its
//! clearings as pits. The Gaussian over built-up land only moves that around.
//!
//! Measured against LiDAR with GLO-30 sampled as Arnis samples it: built-up ground in
//! Stuttgart, Cologne, San Francisco and Los Angeles stood 2.6 to 5.8 m too high and 4.2
//! to 6.4 m RMS off. Taking out the mapped buildings, three quarters of their height spread
//! over GLO-30's footprint and no more than GLO-30 stands over the open ground around them,
//! brings that to 3.0 to 3.5 m. Forest stood 4 to 12 m too high in Baden-Württemberg,
//! Washington, Tennessee and French Guiana and 2 m in Lapland, about three quarters of the
//! canopy map's height spread the same way, and a third in Lapland. Half of it improves all
//! of them: forest RMS 13.3 to 7.4 m in the Schurwald, 2.9 to 2.1 m in Lapland. A shape
//! filter cannot do the same: a building block or a wood 30 m wide and a hill 30 m wide look
//! alike at 30 m, and a lower envelope wore down real hills by tens of metres.
//!
//! Water GLO-30 sees, 30 m wide and more, is a surface already and keeps its height, and the
//! land along it comes down no lower than it. Smaller water, a pool among the roofs, is
//! under a pixel that saw the roofs and comes out with them.
//!
//! Terrain models are of the bare earth already and keep their heights.

use super::provider::SourcePixels;
use crate::canopy::{CanopyData, CANOPY_NODATA};
use crate::coordinate_system::geographic::LLBBox;
use crate::land_cover::{LC_TREE_COVER, LC_WATER};
use rayon::prelude::*;

/// The mapped buildings: their outlines as `[lat, lon]` points and the height each stands
/// over the ground. Single precision, a metre at worst, is plenty under a 15 m spread.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Buildings {
    points: Vec<[f32; 2]>,
    /// Each ring as a range of `points`.
    rings: Vec<(u32, u32)>,
    /// Each building as a range of `rings`, filled by the even-odd rule so an inner ring is
    /// a courtyard, and its height in metres.
    buildings: Vec<(u32, u32, f32)>,
}

impl Buildings {
    /// Adds a building of `height_m` with the `rings` of its outline, outer and inner.
    pub fn push(&mut self, rings: impl IntoIterator<Item = Vec<(f64, f64)>>, height_m: f64) {
        let first = self.rings.len() as u32;
        for ring in rings {
            if ring.len() < 3 {
                continue;
            }
            let start = self.points.len() as u32;
            self.points
                .extend(ring.iter().map(|&(lat, lon)| [lat as f32, lon as f32]));
            self.rings.push((start, self.points.len() as u32));
        }
        let end = self.rings.len() as u32;
        if end > first {
            self.buildings.push((first, end, height_m as f32));
        }
    }

    pub fn is_empty(&self) -> bool {
        self.buildings.is_empty()
    }
}

/// Share of a building's height the surface model shows over its footprint.
const BUILDING_SEEN_SHARE: f64 = 0.75;
/// Height taken for a building nothing maps a height for.
pub const UNMAPPED_HEIGHT_M: f64 = 9.0;
/// Most of a building's height counted. Taller ones are towers on a smaller base, or a
/// church mapped to its spire over the whole nave, and GLO-30 sees little of that: over
/// the Chicago Loop more overshot, and Manhattan gained little.
const COUNTED_HEIGHT_M: f64 = 45.0;
/// Share of the canopy map's height taken out. More fits temperate and tropical forest,
/// but overshoots the boreal, where the radar reaches further down.
const CANOPY_SEEN_SHARE: f64 = 0.5;
/// Metres taken out under land cover's trees where the canopy map has no height.
const TREE_COVER_SEEN_M: f64 = 4.0;
/// Spread of a building or a tree over the surface model's 30 m pixels. Wider spreads
/// scored the same against LiDAR and left the ground lumpier.
const SPREAD_M: f64 = 15.0;
/// Size of the blocks the heights to take out are averaged over before the spread, and the
/// most blocks along the longer side: a lattice of a few megabytes where a grid of the
/// heights would take hundreds.
const BLOCK_M: f64 = 6.0;
const MAX_BLOCKS: usize = 2048;
/// Land near water stays over it: no lower than its level and this much, less this share of
/// the distance from it. A bank stands over its water, and a city or a forest taken down past
/// a lake's or a river's level would stand under it behind a wall of water: Singapore's banks
/// went 3 m under its reservoirs. Gathered per block, so the land comes down to it gradually.
/// Past the reach the floor is far under the water and holds nothing.
const BANK_M: f64 = 0.5;
const BANK_SLOPE: f64 = 0.1;
const BANK_REACH_M: f64 = 200.0;
/// Water at least this wide is a surface GLO-30 sees: Copernicus flattened its lakes and
/// rivers from about that width. It keeps its height and holds its banks up. A swimming pool
/// or a fountain lies within a pixel, which sees the roofs around it, and comes out with them.
const RESOLVED_WATER_M: f64 = 30.0;

/// Lowers `heights` (metres, rows north to south over `bbox`) where `source` says they come
/// from a surface model, by the `buildings` and the trees standing there: the canopy map's
/// heights, or land cover's trees where it has none. Returns the cells lowered.
pub(crate) fn take_out_surface(
    heights: &mut [Vec<f64>],
    bbox: &LLBBox,
    buildings: &Buildings,
    canopy: Option<&CanopyData>,
    land_cover: Option<&[Vec<u8>]>,
    source: &SourcePixels,
    m_per_cell: f64,
) -> usize {
    let rows = heights.len();
    let cols = heights.first().map_or(0, Vec::len);
    if rows < 2 || cols < 2 || m_per_cell <= 0.0 || source.height() != rows {
        return 0;
    }
    let canopy = canopy.filter(|c| c.width == cols && c.height == rows);
    let land_cover = land_cover.filter(|lc| lc.len() == rows && lc.iter().all(|r| r.len() == cols));
    if !source.any_surface_model()
        || (buildings.is_empty() && canopy.is_none() && land_cover.is_none())
    {
        return 0;
    }
    let block = ((BLOCK_M / m_per_cell).round() as usize)
        .max(1)
        .max(rows.max(cols).div_ceil(MAX_BLOCKS));
    let (bw, bh) = (cols.div_ceil(block), rows.div_ceil(block));

    // The outlines in grid coordinates, each listed under the block rows it crosses.
    let (min_lat, max_lat) = (bbox.min().lat(), bbox.max().lat());
    let (min_lon, max_lon) = (bbox.min().lng(), bbox.max().lng());
    let points: Vec<(f64, f64)> = buildings
        .points
        .iter()
        .map(|&[lat, lon]| {
            (
                (f64::from(lon) - min_lon) / (max_lon - min_lon) * (cols - 1) as f64,
                (max_lat - f64::from(lat)) / (max_lat - min_lat) * (rows - 1) as f64,
            )
        })
        .collect();
    let mut crossing: Vec<Vec<u32>> = vec![Vec::new(); bh];
    for (k, &(first, end, _)) in buildings.buildings.iter().enumerate() {
        let (lo, hi) = buildings.rings[first as usize..end as usize]
            .iter()
            .flat_map(|&(start, stop)| &points[start as usize..stop as usize])
            .fold((f64::MAX, f64::MIN), |(lo, hi), p| {
                (lo.min(p.1), hi.max(p.1))
            });
        if hi < 0.0 || lo > (rows - 1) as f64 {
            continue;
        }
        let first = lo.ceil().max(0.0) as usize / block;
        let last = (hi.floor().min((rows - 1) as f64)).max(0.0) as usize / block;
        for list in &mut crossing[first..=last.min(bh - 1)] {
            list.push(k as u32);
        }
    }

    // What the surface model shows over the ground, averaged over each block.
    let tree = |x: usize, y: usize| -> f64 {
        match canopy.map(|c| c.at(x, y)) {
            Some(h) if h != CANOPY_NODATA => CANOPY_SEEN_SHARE * f64::from(h),
            _ => land_cover.map_or(0.0, |lc| {
                if lc[y][x] == LC_TREE_COVER {
                    TREE_COVER_SEEN_M
                } else {
                    0.0
                }
            }),
        }
    };
    let open = |x: usize, y: usize| {
        land_cover.is_none_or(|lc| !matches!(lc[y][x], LC_WATER | LC_TREE_COVER))
    };
    let water = |x: usize, y: usize| land_cover.is_some_and(|lc| lc[y][x] == LC_WATER);
    // Per block: what stands on the ground, the mean height, and the share of open land.
    let block_rows: Vec<BlockRow> = (0..bh)
        .into_par_iter()
        .map(|j| {
            let mut line = vec![0.0f64; cols];
            let mut sums = vec![0.0f64; bw];
            let mut tree_sums = vec![0.0f64; bw];
            let mut heights_sum = vec![0.0f64; bw];
            let mut finite = vec![0u32; bw];
            let mut opens = vec![0u32; bw];
            let (mut water_sum, mut waters) = (vec![0.0f64; bw], vec![0u32; bw]);
            let mut xs: Vec<f64> = Vec::new();
            let (y0, y1) = (j * block, ((j + 1) * block).min(rows));
            for (y, height_row) in heights.iter().enumerate().take(y1).skip(y0) {
                line.fill(0.0);
                let yc = y as f64;
                for &k in &crossing[j] {
                    let (first, end, height) = buildings.buildings[k as usize];
                    let seen = BUILDING_SEEN_SHARE * f64::from(height).min(COUNTED_HEIGHT_M);
                    if !seen.is_finite() || seen <= 0.0 {
                        continue;
                    }
                    xs.clear();
                    for &(start, stop) in &buildings.rings[first as usize..end as usize] {
                        let ring = &points[start as usize..stop as usize];
                        for (i, &(ax, az)) in ring.iter().enumerate() {
                            let (bx, bz) = ring[(i + 1) % ring.len()];
                            // Half-open in z, so a vertex on the row counts once.
                            if (az <= yc) != (bz <= yc) {
                                xs.push(ax + (yc - az) * (bx - ax) / (bz - az));
                            }
                        }
                    }
                    xs.sort_by(f64::total_cmp);
                    for pair in xs.as_chunks::<2>().0 {
                        let from = pair[0].ceil().max(0.0) as usize;
                        let to = pair[1].floor().min((cols - 1) as f64);
                        if to < 0.0 {
                            continue;
                        }
                        for v in line.iter_mut().take(to as usize + 1).skip(from) {
                            *v = v.max(seen);
                        }
                    }
                }
                for (x, &b) in line.iter().enumerate() {
                    let i = x / block;
                    sums[i] += b;
                    // A building's roof is no canopy, whatever the canopy map says.
                    if b <= 0.0 {
                        tree_sums[i] += tree(x, y);
                    }
                    let v = height_row[x];
                    if v.is_finite() {
                        heights_sum[i] += v;
                        finite[i] += 1;
                        if water(x, y) {
                            water_sum[i] += v;
                            waters[i] += 1;
                        }
                    }
                    opens[i] += u32::from(open(x, y));
                }
            }
            let block_rows = (y1 - y0) as f64;
            let mut ground = vec![f64::NAN; bw];
            let mut open_share = vec![0.0f64; bw];
            let water_level: Vec<f64> = water_sum
                .iter()
                .zip(&waters)
                .map(|(&s, &n)| if n > 0 { s / f64::from(n) } else { f64::NAN })
                .collect();
            let water_share: Vec<f64> = waters
                .iter()
                .enumerate()
                .map(|(i, &n)| {
                    f64::from(n) / (block_rows * (((i + 1) * block).min(cols) - i * block) as f64)
                })
                .collect();
            for (i, (s, t)) in sums.iter_mut().zip(&mut tree_sums).enumerate() {
                let cells = block_rows * (((i + 1) * block).min(cols) - i * block) as f64;
                *s /= cells;
                *t /= cells;
                if finite[i] > 0 {
                    ground[i] = heights_sum[i] / f64::from(finite[i]);
                }
                open_share[i] = f64::from(opens[i]) / cells;
            }
            BlockRow {
                buildings: sums,
                trees: tree_sums,
                ground,
                open_share,
                water_level,
                water_share,
            }
        })
        .collect();
    let (mut built, mut trees, mut ground, mut open_share) =
        (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    let (mut water_level, mut water_share) = (Vec::new(), Vec::new());
    for row in block_rows {
        built.push(row.buildings);
        trees.push(row.trees);
        ground.push(row.ground);
        open_share.push(row.open_share);
        water_level.push(row.water_level);
        water_share.push(row.water_share);
    }
    drop(crossing);
    drop(points);
    let block_m = block as f64 * m_per_cell;
    let banks = banks(&water_level, &water_share, block_m);
    drop(water_level);
    drop(water_share);

    // Each lattice spread as soon as it is complete, the unspread one let go at once: on the
    // largest grid a lattice is 32 MB.
    let spread = |g: Vec<Vec<f64>>| super::postprocess::gaussian_blur_grid(&g, SPREAD_M / block_m);
    let (built, trees) = (spread(built), spread(trees));
    // The buildings no higher than the surface model shows them. The trees stay whole: a
    // forest in a valley stands under the fields around it, and a tree the model is older
    // than is a few metres at most.
    let mut spread = capped_by_open_ground(built, &trees, ground, open_share, block_m);
    for (row, tree_row) in spread.iter_mut().zip(&trees) {
        for (v, t) in row.iter_mut().zip(tree_row) {
            *v += t;
        }
    }
    drop(trees);
    // Water the surface model sees keeps its height, also in the blocks along its edge.
    let keeps_water = |x: usize, y: usize| {
        let (j, i) = (y / block, x / block);
        water(x, y)
            && (j.saturating_sub(1)..=(j + 1).min(bh - 1)).any(|jj| {
                (i.saturating_sub(1)..=(i + 1).min(bw - 1)).any(|ii| banks.resolved[jj][ii])
            })
    };

    // Read back bilinearly between block centres, where the source is the surface model.
    let at = |g: usize, n: usize| {
        let f = ((g as f64 + 0.5) / block as f64 - 0.5).clamp(0.0, (n - 1) as f64);
        let i = (f.floor() as usize).min(n.saturating_sub(2));
        (i, (i + 1).min(n - 1), f - i as f64)
    };
    let (lowered, total) = heights
        .par_iter_mut()
        .enumerate()
        .map(|(y, row)| {
            let (j0, j1, ty) = at(y, bh);
            let (mut n, mut sum) = (0usize, 0.0f64);
            for (x, v) in row.iter_mut().enumerate() {
                let share = source.surface_share(x, y);
                if share <= 0.0 || !v.is_finite() || keeps_water(x, y) {
                    continue;
                }
                let (i0, i1, tx) = at(x, bw);
                let top = spread[j0][i0] * (1.0 - tx) + spread[j0][i1] * tx;
                let bottom = spread[j1][i0] * (1.0 - tx) + spread[j1][i1] * tx;
                let mut seen = (top * (1.0 - ty) + bottom * ty) * share;
                // Never under the bank floor, read bilinearly too so it holds the land without
                // a step; ground already under it keeps its height.
                let f = &banks.floor;
                let bank = (f[j0][i0] * (1.0 - tx) + f[j0][i1] * tx) * (1.0 - ty)
                    + (f[j1][i0] * (1.0 - tx) + f[j1][i1] * tx) * ty;
                if bank.is_finite() {
                    seen = seen.min((*v - bank).max(0.0));
                }
                if seen > 0.01 {
                    *v -= seen;
                    n += 1;
                    sum += seen;
                }
            }
            (n, sum)
        })
        .reduce(|| (0, 0.0), |a, b| (a.0 + b.0, a.1 + b.1));
    if lowered > 0 {
        println!(
            "Surface model: took buildings and trees out of {lowered} cells, {:.1} m on average",
            total / lowered as f64
        );
    }
    lowered
}

/// One row of blocks: the buildings and the trees standing on the ground in each, its mean
/// height, its share of open land, and the mean level and share of its water.
struct BlockRow {
    buildings: Vec<f64>,
    trees: Vec<f64>,
    ground: Vec<f64>,
    open_share: Vec<f64>,
    water_level: Vec<f64>,
    water_share: Vec<f64>,
}

/// Per block, whether it is water the surface model sees, and the lowest the land there may
/// come down to, `NaN` where no such water is within `BANK_REACH_M`.
struct Banks {
    resolved: Vec<Vec<bool>>,
    floor: Vec<Vec<f64>>,
}

/// The water at least `RESOLVED_WATER_M` wide, each block of it at the level of the nearest
/// block that wide inside it, so a river keeps its fall and its edge, where the pixels mix
/// in the bank, does not count; and out from it, the floor of the land, by the level of its
/// nearest such water.
fn banks(level: &[Vec<f64>], share: &[Vec<f64>], block_m: f64) -> Banks {
    use std::collections::VecDeque;
    let bh = level.len();
    let bw = level.first().map_or(0, Vec::len);
    let water = |j: usize, i: usize| share[j][i] >= 0.5 && level[j][i].is_finite();
    let neighbours = move |j: usize, i: usize| {
        (j.saturating_sub(1)..=(j + 1).min(bh - 1))
            .flat_map(move |jj| (i.saturating_sub(1)..=(i + 1).min(bw - 1)).map(move |ii| (jj, ii)))
            .filter(move |&n| n != (j, i))
    };
    let mut resolved = vec![vec![false; bw]; bh];
    let mut floor = vec![vec![f64::NAN; bw]; bh];
    if !(0..bh).any(|j| (0..bw).any(|i| water(j, i))) {
        return Banks { resolved, floor };
    }
    // Blocks of water this many blocks from any land are inside water wide enough.
    let core = ((RESOLVED_WATER_M / 2.0 / block_m).ceil() as u16).max(1);
    let mut depth = vec![vec![u16::MAX; bw]; bh];
    let mut queue: VecDeque<(usize, usize)> = VecDeque::new();
    for (j, row) in depth.iter_mut().enumerate() {
        for (i, d) in row.iter_mut().enumerate() {
            if !water(j, i) {
                *d = 0;
                // Only the land along the water starts the search: the rest reaches no further.
                if neighbours(j, i).any(|(jj, ii)| water(jj, ii)) {
                    queue.push_back((j, i));
                }
            }
        }
    }
    while let Some((j, i)) = queue.pop_front() {
        let d = depth[j][i] + 1;
        if d > core {
            continue;
        }
        for (jj, ii) in neighbours(j, i) {
            if depth[jj][ii] == u16::MAX {
                depth[jj][ii] = d;
                queue.push_back((jj, ii));
            }
        }
    }
    // Through the water from its wide parts, each block at their nearest one's level.
    let mut source = vec![vec![f64::NAN; bw]; bh];
    for j in 0..bh {
        for i in 0..bw {
            if water(j, i) && depth[j][i] >= core {
                source[j][i] = level[j][i];
                resolved[j][i] = true;
                queue.push_back((j, i));
            }
        }
    }
    drop(depth);
    while let Some((j, i)) = queue.pop_front() {
        for (jj, ii) in neighbours(j, i) {
            if water(jj, ii) && !resolved[jj][ii] {
                resolved[jj][ii] = true;
                source[jj][ii] = source[j][i];
                queue.push_back((jj, ii));
            }
        }
    }
    // Out from it over everything else, the floor falling with the distance.
    let reach = ((BANK_REACH_M / block_m).ceil() as u16).max(1);
    let mut steps = vec![vec![u16::MAX; bw]; bh];
    for j in 0..bh {
        for i in 0..bw {
            if resolved[j][i] {
                steps[j][i] = 0;
                floor[j][i] = source[j][i] + BANK_M;
                queue.push_back((j, i));
            }
        }
    }
    while let Some((j, i)) = queue.pop_front() {
        let s = steps[j][i] + 1;
        if s > reach {
            continue;
        }
        for (jj, ii) in neighbours(j, i) {
            if steps[jj][ii] == u16::MAX {
                steps[jj][ii] = s;
                source[jj][ii] = source[j][i];
                // The first blocks of land along the water hold the bank's full height.
                let away = f64::from(s - 1) * block_m;
                floor[jj][ii] = source[j][i] + BANK_M - BANK_SLOPE * away;
                queue.push_back((jj, ii));
            }
        }
    }
    Banks { resolved, floor }
}

/// Spreads of the open ground the surface model's own excess is read against: the near one,
/// and where that finds too little, the far one. The size of the cells it is gathered on.
const REFERENCE_M: [f64; 2] = [150.0, 500.0];
const REFERENCE_CELL_M: f64 = 32.0;
/// A block counts as open ground with at least this share of land neither water nor trees,
/// and less than this much to take out.
const REFERENCE_OPEN_SHARE: f64 = 0.5;
const REFERENCE_SEEN_M: f64 = 1.0;
/// A reference counts with this share of open ground around, fading in from half of it.
const REFERENCE_WEIGHT: f64 = 0.05;
/// Slack over the excess, for the noise in both.
const EXCESS_SLACK_M: f64 = 1.0;

/// `seen` (block rows, the buildings) no higher than the surface model stands over the open
/// ground around it, where there is open ground near enough to tell: Dubai Marina's towers
/// stand 19 m in the mapped heights but 1.3 m in GLO-30, newer than it or lost to radar
/// layover. Singapore's towers stand 5 m in it, with the nearest open ground a few hundred
/// metres off. Open ground is open land with little of `seen` or `trees` on it. Measured
/// against LiDAR this holds the corrections in Stuttgart, Cologne, Los Angeles, New York
/// and Chicago within 0.7 m, San Francisco's within 0.4 m RMS.
fn capped_by_open_ground(
    mut seen: Vec<Vec<f64>>,
    trees: &[Vec<f64>],
    ground: Vec<Vec<f64>>,
    open_share: Vec<Vec<f64>>,
    block_m: f64,
) -> Vec<Vec<f64>> {
    let bh = seen.len();
    let bw = seen.first().map_or(0, Vec::len);
    let reference: Vec<Vec<bool>> = (0..bh)
        .map(|j| {
            (0..bw)
                .map(|i| {
                    ground[j][i].is_finite()
                        && open_share[j][i] >= REFERENCE_OPEN_SHARE
                        && seen[j][i] + trees[j][i] < REFERENCE_SEEN_M
                })
                .collect()
        })
        .collect();
    drop(open_share);
    if !reference.iter().flatten().any(|&r| r) {
        return seen;
    }
    // The near reach first; the far one counts only for the share of a block the near one
    // left, so the two meet without a seam.
    let mut left = vec![vec![1.0f64; bw]; bh];
    for reach in REFERENCE_M {
        let (weight, excess) =
            excess_over_open_ground(&ground, &|j, i| reference[j][i], bw, bh, block_m, reach);
        for j in 0..bh {
            for i in 0..bw {
                let t = left[j][i]
                    * smoothstep(REFERENCE_WEIGHT / 2.0, REFERENCE_WEIGHT * 2.0, weight[j][i]);
                seen[j][i] -= t * (seen[j][i] - excess[j][i] - EXCESS_SLACK_M).max(0.0);
                left[j][i] -= t;
            }
        }
    }
    seen
}

/// For each block, the share of `reference` blocks around it within about `reach_m`, and how
/// far its ground stands over theirs, spread like what is taken out.
fn excess_over_open_ground(
    ground: &[Vec<f64>],
    reference: &dyn Fn(usize, usize) -> bool,
    bw: usize,
    bh: usize,
    block_m: f64,
    reach_m: f64,
) -> (Vec<Vec<f64>>, Vec<Vec<f64>>) {
    let f = ((REFERENCE_CELL_M / block_m).round() as usize).max(1);
    let (cw, ch) = (bw.div_ceil(f), bh.div_ceil(f));
    let mut sum = vec![vec![0.0f64; cw]; ch];
    let mut count = vec![vec![0.0f64; cw]; ch];
    let mut all = vec![vec![0.0f64; cw]; ch];
    for j in 0..bh {
        for i in 0..bw {
            all[j / f][i / f] += 1.0;
            if reference(j, i) {
                sum[j / f][i / f] += ground[j][i];
                count[j / f][i / f] += 1.0;
            }
        }
    }
    let sigma = reach_m / (f as f64 * block_m);
    let blur = |g: &[Vec<f64>]| super::postprocess::gaussian_blur_grid(g, sigma);
    let (sum, count, all) = (blur(&sum), blur(&count), blur(&all));
    // Bilinear between reference cell centres.
    let at = |g: &[Vec<f64>], i: usize, j: usize| {
        let pos = |b: usize, n: usize| {
            let p = ((b as f64 + 0.5) / f as f64 - 0.5).clamp(0.0, (n - 1) as f64);
            let k = (p.floor() as usize).min(n.saturating_sub(2));
            (k, (k + 1).min(n - 1), p - k as f64)
        };
        let ((i0, i1, tx), (j0, j1, ty)) = (pos(i, cw), pos(j, ch));
        let row = |j: usize| g[j][i0] * (1.0 - tx) + g[j][i1] * tx;
        row(j0) * (1.0 - ty) + row(j1) * ty
    };
    let mut weight = vec![vec![0.0f64; bw]; bh];
    let mut excess = vec![vec![0.0f64; bw]; bh];
    for j in 0..bh {
        for i in 0..bw {
            let (n, total) = (at(&count, i, j), at(&all, i, j));
            if n <= 1e-9 || total <= 0.0 || !ground[j][i].is_finite() {
                continue;
            }
            weight[j][i] = n / total;
            excess[j][i] = (ground[j][i] - at(&sum, i, j) / n).max(0.0);
        }
    }
    let excess = super::postprocess::gaussian_blur_grid(&excess, SPREAD_M / block_m);
    (weight, excess)
}

fn smoothstep(edge0: f64, edge1: f64, x: f64) -> f64 {
    let t = ((x - edge0) / (edge1 - edge0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::elevation::provider::SourceRow;

    /// A source of `metres` pixels over `rows` x `cols` cells, GLO-30 alone where `glo30`.
    fn source(rows: usize, cols: usize, metres: f32, glo30: bool) -> SourcePixels {
        let mut s = SourcePixels::new(
            (0..rows)
                .map(|_| {
                    let mut r = SourceRow::default();
                    for x in 0..cols {
                        r.push(x, metres);
                    }
                    r
                })
                .collect(),
        );
        let (lc, lr) = SourcePixels::lattice_dims(cols, rows, 8);
        s.mark_surface_model(cols, 8, vec![glo30; lc * lr], 30.0);
        s
    }

    /// A block of 30 m by 30 m, cells 110 to 140 across and 80 to 110 down.
    fn block(height_m: f64) -> Buildings {
        let mut b = Buildings::default();
        let (lat, lon) = (
            |y: f64| 48.002 - y / 219.0 * 0.002,
            |x: f64| 9.0 + x / 219.0 * 0.003,
        );
        b.push(
            [vec![
                (lat(110.0), lon(110.0)),
                (lat(110.0), lon(140.0)),
                (lat(80.0), lon(140.0)),
                (lat(80.0), lon(110.0)),
            ]],
            height_m,
        );
        b
    }

    /// A flat 220 m square at 100 m with the block's footprint, cells 70 to 99 from the
    /// south-west, standing `shown` metres higher in the surface model.
    fn surface(shown: f64) -> Vec<Vec<f64>> {
        (0..220)
            .map(|y| {
                (0..220)
                    .map(|x| {
                        let inside = (110..=140).contains(&x) && (80..=110).contains(&y);
                        100.0 + if inside { shown } else { 0.0 }
                    })
                    .collect()
            })
            .collect()
    }

    fn lowered(buildings: &Buildings, source: &SourcePixels, shown: f64) -> Vec<Vec<f64>> {
        let bbox = LLBBox::new(48.0, 9.0, 48.002, 9.003).unwrap();
        let mut heights = surface(shown);
        take_out_surface(&mut heights, &bbox, buildings, None, None, source, 1.0);
        heights
    }

    #[test]
    fn buildings_come_out_of_glo30_only() {
        let before = surface(12.0);
        let glo30 = lowered(&block(20.0), &source(220, 220, 30.0, true), 12.0);
        let taken = before[95][125] - glo30[95][125];
        // 15 m seen over a 30 m block, spread: about 7 m at its middle.
        assert!(taken > 5.0, "{taken}");
        assert!(
            (glo30[5][5] - 100.0).abs() < 1e-9,
            "far from the block stays"
        );
        // A terrain model, however coarse, keeps its heights.
        let terrain = lowered(&block(20.0), &source(220, 220, 20.0, false), 12.0);
        assert_eq!(terrain, before);
        // And so does a source that does not say.
        let unknown = SourcePixels::new(vec![SourceRow::default(); 220]);
        assert_eq!(lowered(&block(20.0), &unknown, 12.0), before);
    }

    #[test]
    fn a_pool_among_the_roofs_comes_out_with_them() {
        use crate::land_cover::LC_GRASSLAND;
        // A pool 10 m across in the middle of the block, at the roofs' height in GLO-30.
        let mut lc = vec![vec![LC_GRASSLAND; 220]; 220];
        for row in lc.iter_mut().take(100).skip(90) {
            for c in row.iter_mut().take(130).skip(120) {
                *c = LC_WATER;
            }
        }
        let bbox = LLBBox::new(48.0, 9.0, 48.002, 9.003).unwrap();
        let before = surface(12.0);
        let mut after = before.clone();
        let glo30 = source(220, 220, 30.0, true);
        take_out_surface(
            &mut after,
            &bbox,
            &block(20.0),
            None,
            Some(&lc),
            &glo30,
            1.0,
        );
        let (pool, roof) = (
            before[95][125] - after[95][125],
            before[95][115] - after[95][115],
        );
        assert!(pool > 5.0 && (pool - roof).abs() < 1.0, "{pool} {roof}");
    }

    #[test]
    fn a_bank_comes_down_no_lower_than_its_water() {
        use crate::land_cover::LC_GRASSLAND;
        // A lake 80 m wide in the west at 100 m, land a metre over it, and a block on the
        // bank standing 12 m in GLO-30.
        let mut lc = vec![vec![LC_GRASSLAND; 220]; 220];
        for row in lc.iter_mut() {
            for c in row.iter_mut().take(80) {
                *c = LC_WATER;
            }
        }
        let mut before: Vec<Vec<f64>> = (0..220)
            .map(|y| {
                (0..220)
                    .map(|x| {
                        if x < 80 {
                            100.0
                        } else if (82..=112).contains(&x) && (80..=110).contains(&y) {
                            113.0
                        } else {
                            101.0
                        }
                    })
                    .collect()
            })
            .collect();
        let mut b = Buildings::default();
        let (lat, lon) = (
            |y: f64| 48.002 - y / 219.0 * 0.002,
            |x: f64| 9.0 + x / 219.0 * 0.003,
        );
        b.push(
            [vec![
                (lat(110.0), lon(82.0)),
                (lat(110.0), lon(112.0)),
                (lat(80.0), lon(112.0)),
                (lat(80.0), lon(82.0)),
            ]],
            20.0,
        );
        let bbox = LLBBox::new(48.0, 9.0, 48.002, 9.003).unwrap();
        let glo30 = source(220, 220, 30.0, true);
        // The bank along the water, its first 4 m.
        let lowest_bank = |after: &[Vec<f64>]| {
            (60..130)
                .flat_map(|y| (80..84).map(move |x| after[y][x]))
                .fold(f64::MAX, f64::min)
        };
        let mut after = before.clone();
        take_out_surface(&mut after, &bbox, &b, None, Some(&lc), &glo30, 1.0);
        assert!(lowest_bank(&after) > 100.0, "{}", lowest_bank(&after));
        assert!(
            after[95][100] < before[95][100] - 5.0,
            "the block still comes out inland"
        );
        assert!(
            (0..220).all(|y| (0..80).all(|x| after[y][x] == 100.0)),
            "the lake stays"
        );
        // Without the lake the bank goes lower.
        for row in before.iter_mut() {
            for v in row.iter_mut().take(80) {
                *v = 101.0;
            }
        }
        let dry = vec![vec![LC_GRASSLAND; 220]; 220];
        take_out_surface(&mut before, &bbox, &b, None, Some(&dry), &glo30, 1.0);
        assert!(lowest_bank(&before) < 99.0, "{}", lowest_bank(&before));
    }

    #[test]
    fn a_building_the_surface_model_does_not_show_is_not_dug_out() {
        // Mapped 60 m high, but standing only 1 m over the open ground around it, as Dubai
        // Marina's towers do in GLO-30.
        let before = surface(1.0);
        let after = lowered(&block(60.0), &source(220, 220, 30.0, true), 1.0);
        let deepest = before
            .iter()
            .flatten()
            .zip(after.iter().flatten())
            .map(|(b, a)| b - a)
            .fold(0.0, f64::max);
        assert!(deepest < 2.0, "{deepest}");
    }

    #[test]
    fn a_courtyard_is_no_roof_and_a_roof_no_canopy() {
        let glo30 = source(220, 220, 30.0, true);
        let bbox = LLBBox::new(48.0, 9.0, 48.002, 9.003).unwrap();
        let (lat, lon) = (
            |y: f64| 48.002 - y / 219.0 * 0.002,
            |x: f64| 9.0 + x / 219.0 * 0.003,
        );
        let square = |x0: f64, y0: f64, x1: f64, y1: f64| {
            vec![
                (lat(y0), lon(x0)),
                (lat(y0), lon(x1)),
                (lat(y1), lon(x1)),
                (lat(y1), lon(x0)),
            ]
        };
        // A block 100 m across around a courtyard 70 m across, the surface model 10 m up over
        // its ring of buildings only.
        let mut ring = Buildings::default();
        ring.push(
            [
                square(60.0, 60.0, 160.0, 160.0),
                square(75.0, 75.0, 145.0, 145.0),
            ],
            20.0,
        );
        let mut solid = Buildings::default();
        solid.push([square(60.0, 60.0, 160.0, 160.0)], 20.0);
        let surface: Vec<Vec<f64>> = (0..220)
            .map(|y| {
                (0..220)
                    .map(|x| {
                        let inside =
                            |a: usize, b: usize| (a..=b).contains(&x) && (a..=b).contains(&y);
                        100.0
                            + if inside(60, 160) && !inside(75, 145) {
                                10.0
                            } else {
                                0.0
                            }
                    })
                    .collect()
            })
            .collect();
        let taken = |b: &Buildings, canopy: Option<&CanopyData>| {
            let mut heights = surface.clone();
            take_out_surface(&mut heights, &bbox, b, canopy, None, &glo30, 1.0);
            surface[110][110] - heights[110][110]
        };
        assert!(
            taken(&ring, None) < 0.5 * taken(&solid, None),
            "{} {}",
            taken(&ring, None),
            taken(&solid, None)
        );
        // A canopy map that reads the roofs as 20 m trees takes nothing more out of them.
        let mut canopy = CanopyData::from_grid(vec![0; 220 * 220], 220, 220);
        for y in 60..=160 {
            for x in 60..=160 {
                canopy.set(x, y, 20);
            }
        }
        let corner = |canopy: Option<&CanopyData>| {
            let mut heights = surface.clone();
            take_out_surface(&mut heights, &bbox, &solid, canopy, None, &glo30, 1.0);
            surface[110][110] - heights[110][110]
        };
        assert!(
            (corner(Some(&canopy)) - corner(None)).abs() < 1.0,
            "{} {}",
            corner(Some(&canopy)),
            corner(None)
        );
    }

    #[test]
    fn a_spire_counts_no_higher_than_a_tall_building() {
        let glo30 = source(220, 220, 30.0, true);
        let depth = |h: f64| 100.0 + 40.0 - lowered(&block(h), &glo30, 40.0)[95][125];
        assert_eq!(depth(157.0), depth(COUNTED_HEIGHT_M));
        assert!(depth(10.0) < depth(COUNTED_HEIGHT_M));
    }

    #[test]
    fn a_forest_comes_out_by_its_canopy_or_its_land_cover() {
        let bbox = LLBBox::new(48.0, 9.0, 48.002, 9.003).unwrap();
        let glo30 = source(200, 200, 30.0, true);
        // Trees over the west half, 20 m tall.
        let mut canopy = CanopyData::from_grid(vec![0; 200 * 200], 200, 200);
        let mut lc = vec![vec![crate::land_cover::LC_GRASSLAND; 200]; 200];
        for (y, row) in lc.iter_mut().enumerate() {
            for (x, cover) in row.iter_mut().enumerate().take(100) {
                canopy.set(x, y, 20);
                *cover = LC_TREE_COVER;
            }
        }
        // The surface model stands 12 m higher over the forest.
        let run = |canopy: Option<&CanopyData>| {
            let mut heights: Vec<Vec<f64>> = (0..200)
                .map(|_| {
                    (0..200)
                        .map(|x| if x < 100 { 112.0 } else { 100.0 })
                        .collect()
                })
                .collect();
            take_out_surface(
                &mut heights,
                &bbox,
                &Buildings::default(),
                canopy,
                Some(&lc),
                &glo30,
                1.0,
            );
            heights
        };
        let by_canopy = run(Some(&canopy));
        // Half the canopy's 20 m comes out deep in the forest, and none of the field.
        assert!(
            (by_canopy[100][20] - 102.0).abs() < 0.1,
            "{}",
            by_canopy[100][20]
        );
        assert!(
            (by_canopy[100][180] - 100.0).abs() < 0.1,
            "{}",
            by_canopy[100][180]
        );
        // The forest's edge over the field is lower: 12 m before, ramping over the spread.
        let edge = |h: &[Vec<f64>]| h[100][95] - h[100][105];
        assert!(edge(&by_canopy) < 10.0, "{}", edge(&by_canopy));
        // Land cover's trees alone take out less.
        let by_cover = run(None);
        assert!(
            (by_cover[100][20] - 108.0).abs() < 0.1,
            "{}",
            by_cover[100][20]
        );
    }
}
