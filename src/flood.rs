//! A world built flooded (`--flood-level`): the rivers, lakes and sea stand a set height above
//! their usual level, and the low ground connected to them is under water.
//!
//! Where the water reaches, and how high it stands there, is worked out from the terrain before
//! anything is placed, the way a Disasters flood rises: from every body of water large enough,
//! spilling over the lowest ground on its way, so land behind a ridge or a dyke stays dry until
//! the water tops it. The terrain data is noisy over water, and two rivers can read a few metres
//! apart where they meet, so the surface is then evened out into terraces a block high. The
//! water goes in as each region is written, when its blocks are final
//! (see `WorldEditor::flood_region`), so it fills the streets and the rooms of buildings and
//! stops at the ground.

use crate::coordinate_system::cartesian::{XZBBox, XZPoint};
use crate::datapack::disasters::{Column, Grid, Terrain, LAND, WATER};
use crate::floodfill_cache::CoordinateBitmap;
use crate::ground::Ground;
use crate::land_cover::LC_WATER;

/// Most blocks the water may rise: `Grid::spread` counts levels in a byte.
const MAX_LEVELS: f64 = 250.0;
/// A column the water does not reach.
const DRY: i16 = i16::MIN;
/// How far, in blocks, the water's surface is evened out over.
const SMOOTH_RADIUS: i32 = 10;
/// Deepest the ground beside the flood may lie under its evened surface and be filled too. Lower
/// ground is a hollow the water would have to pour into, which the rise itself never does.
const SPILL_DEPTH: i32 = 3;

/// The terrain as the generator will build it, read before any block is placed.
struct Planned<'a> {
    ground: &'a Ground,
    water: &'a CoordinateBitmap,
    world: &'a XZBBox,
}

impl Terrain for Planned<'_> {
    fn column(&self, x: i32, z: i32) -> Column {
        if !self.world.contains(&XZPoint::new(x, z)) {
            return Column::Outside;
        }
        let p = XZPoint::new(x - self.world.min_x(), z - self.world.min_z());
        if self.water.contains(x, z) || self.ground.cover_class(p) == LC_WATER {
            Column::Water(self.ground.water_level(p))
        } else {
            Column::Land(self.ground.level(p))
        }
    }
}

/// The highest block the water fills over each column of the area, sampled every `step`
/// blocks on a large one.
pub struct FloodMap {
    x0: i32,
    z0: i32,
    step: i32,
    w: usize,
    h: usize,
    tops: Vec<i16>,
    /// How many blocks the water rises, from `metres` at the world's vertical scale.
    levels: u8,
}

impl FloodMap {
    /// The flood `metres` above the area's water, or `None` when nothing would flood: no
    /// river, lake or sea large enough to rise from, or no height asked for.
    pub fn build(
        ground: &Ground,
        water: &CoordinateBitmap,
        world: &XZBBox,
        metres: f64,
    ) -> Option<Self> {
        let levels = levels_for(metres, ground.blocks_per_meter())?;
        let grid = Grid::sample(
            &Planned {
                ground,
                water,
                world,
            },
            world,
        );
        let sources = grid.sources(None);
        if !sources.iter().any(|&s| s) {
            return None;
        }
        let (need, src) = grid.spread(&sources, levels);
        let max_y = crate::world_editor::world_max_y();
        let mut tops: Vec<i16> = need
            .iter()
            .zip(&src)
            .zip(&grid.kind)
            .map(|((&need, &src), &kind)| {
                if (kind == LAND || kind == WATER) && need <= levels {
                    (i32::from(src) + i32::from(levels)).min(max_y) as i16
                } else {
                    DRY
                }
            })
            .collect();
        if tops.iter().all(|&t| t == DRY) {
            return None;
        }
        even_out(
            &mut tops,
            grid.w,
            grid.h,
            (SMOOTH_RADIUS / grid.step).max(1) as usize,
        );
        spill(&mut tops, &grid);
        Some(Self {
            x0: grid.x0,
            z0: grid.z0,
            step: grid.step,
            w: grid.w,
            h: grid.h,
            tops,
            levels,
        })
    }

    /// The highest block the water fills over column (x, z), or `None` where it stays dry.
    #[inline]
    pub fn top_at(&self, x: i32, z: i32) -> Option<i32> {
        let gx = (x - self.x0).div_euclid(self.step);
        let gz = (z - self.z0).div_euclid(self.step);
        if gx < 0 || gz < 0 || gx as usize >= self.w || gz as usize >= self.h {
            return None;
        }
        let top = self.tops[gz as usize * self.w + gx as usize];
        (top != DRY).then_some(i32::from(top))
    }

    pub fn levels(&self) -> u8 {
        self.levels
    }

    /// How many columns the water covers, land and water both, for the log.
    pub fn wet_columns(&self) -> u64 {
        let per = (self.step * self.step) as u64;
        self.tops.iter().filter(|&&t| t != DRY).count() as u64 * per
    }
}

/// Each wet column's top as the mean of the wet ones within `r` columns, rounded: the noise goes,
/// and where two rivers' floods meet at different heights the water steps down a block at a time.
fn even_out(tops: &mut [i16], w: usize, h: usize, r: usize) {
    // Summed-area tables of the wet columns' tops and of their count.
    let (sw, sh) = (w + 1, h + 1);
    let mut sum = vec![0i64; sw * sh];
    let mut count = vec![0i32; sw * sh];
    for z in 0..h {
        let (mut row_sum, mut row_count) = (0i64, 0i32);
        for x in 0..w {
            let t = tops[z * w + x];
            if t != DRY {
                row_sum += i64::from(t);
                row_count += 1;
            }
            sum[(z + 1) * sw + x + 1] = sum[z * sw + x + 1] + row_sum;
            count[(z + 1) * sw + x + 1] = count[z * sw + x + 1] + row_count;
        }
    }
    let rect = |t: &[i64], x0: usize, z0: usize, x1: usize, z1: usize| {
        t[z1 * sw + x1] - t[z0 * sw + x1] - t[z1 * sw + x0] + t[z0 * sw + x0]
    };
    let rect_count = |x0: usize, z0: usize, x1: usize, z1: usize| {
        count[z1 * sw + x1] - count[z0 * sw + x1] - count[z1 * sw + x0] + count[z0 * sw + x0]
    };
    for z in 0..h {
        for x in 0..w {
            let i = z * w + x;
            if tops[i] == DRY {
                continue;
            }
            let (x0, z0) = (x.saturating_sub(r), z.saturating_sub(r));
            let (x1, z1) = ((x + r + 1).min(w), (z + r + 1).min(h));
            let n = rect_count(x0, z0, x1, z1);
            let mean = rect(&sum, x0, z0, x1, z1) as f64 / f64::from(n.max(1));
            tops[i] = mean.round() as i16;
        }
    }
}

/// The ground right beside the flood that its evened surface now stands over fills too, so no
/// water stands in a wall over dry land. Only shallow ground: see `SPILL_DEPTH`.
fn spill(tops: &mut [i16], grid: &Grid) {
    let mut queue: std::collections::VecDeque<usize> =
        (0..tops.len()).filter(|&i| tops[i] != DRY).collect();
    while let Some(i) = queue.pop_front() {
        let top = i32::from(tops[i]);
        for j in grid.neighbours(i) {
            let kind = grid.kind[j];
            if tops[j] != DRY || (kind != LAND && kind != WATER) {
                continue;
            }
            let floor = i32::from(grid.floor[j]);
            if floor < top && floor >= top - SPILL_DEPTH {
                tops[j] = tops[i];
                queue.push_back(j);
            }
        }
    }
}

/// Blocks the water rises for `metres`, at least one for any flood at all.
fn levels_for(metres: f64, blocks_per_meter: f64) -> Option<u8> {
    if metres.is_nan() || metres <= 0.0 {
        return None;
    }
    Some((metres * blocks_per_meter).round().clamp(1.0, MAX_LEVELS) as u8)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn two_floods_meet_in_steps_a_block_high() {
        // One row: a flood standing at 10 meets one at 14, with a dry column at either end.
        let mut tops: Vec<i16> = vec![DRY, 10, 10, 10, 10, 10, 14, 14, 14, 14, 14, DRY];
        let w = tops.len();
        even_out(&mut tops, w, 1, 2);
        assert_eq!(tops[0], DRY);
        assert_eq!(tops[11], DRY);
        let wet = &tops[1..11];
        assert!(wet.windows(2).all(|p| (p[1] - p[0]).abs() <= 1), "{wet:?}");
        assert_eq!((wet[0], wet[9]), (10, 14));
    }

    #[test]
    fn a_flood_rises_a_block_at_least() {
        assert_eq!(levels_for(0.0, 1.0), None);
        assert_eq!(levels_for(-2.0, 1.0), None);
        assert_eq!(levels_for(0.3, 1.0), Some(1));
        assert_eq!(levels_for(3.0, 1.0), Some(3));
        // Half scale: four metres are two blocks.
        assert_eq!(levels_for(4.0, 0.5), Some(2));
        assert_eq!(levels_for(1000.0, 1.0), Some(250));
    }
}
