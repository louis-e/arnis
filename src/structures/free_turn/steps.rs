//! Where the three shears step: near the true line, but beside an opening and not through it.

use super::{Column, Moving, Palette, Shear, Source, AIR, DOOR, FULL, GLASS};

/// What a step costs per layer it cuts, against the square of how far a wall stands off its line.
const OFF_LINE: f64 = 0.6;
const THROUGH_OPENING: f64 = 3.0;
const THROUGH_ARCH: f64 = 1.0;
const AT_A_CHANGE: f64 = 0.1;
/// A step of two, or one back against the turn.
const JUMP: f64 = 1e4;
/// How many layers above an open cell a lintel or an arch is looked for.
const ARCH: i32 = 6;

/// Per index, how much wall wants which shift.
#[derive(Clone, Copy, Default)]
struct Wish {
    walls: f64,
    shift: f64,
}

impl Wish {
    fn add(&mut self, walls: f64, shift: f64) {
        self.walls += walls;
        self.shift += walls * shift;
    }
}

/// The shifts of least cost: a table of whole steps from the wishes, `cut[i]` the cost of a
/// step between `i` and `i + 1`, and `line` what an index without a wall takes.
fn shifts(wishes: &[Wish], cut: &[f64], line: impl Fn(usize) -> f64) -> (Vec<i32>, f64) {
    let mean = |i: usize| match wishes[i].walls {
        w if w > 0.0 => wishes[i].shift / w,
        _ => line(i),
    };
    let falls = wishes.len() > 1 && line(wishes.len() - 1) < line(0);
    let base: Vec<i32> = (0..wishes.len()).map(|i| super::round(mean(i))).collect();
    let mut from: Vec<[usize; 3]> = Vec::with_capacity(base.len());
    let mut costs = [0.0f64; 3];
    for i in 0..base.len() {
        let mut next = [f64::INFINITY; 3];
        let mut came = [0; 3];
        for k in 0..3 {
            let shift = base[i] + k as i32 - 1;
            let off = f64::from(shift) - mean(i);
            let own = OFF_LINE * (wishes[i].walls + 1.0) * off * off;
            for (j, &cost) in costs.iter().enumerate() {
                let step = match i {
                    0 => 0,
                    _ => shift - base[i - 1] - j as i32 + 1,
                };
                let through = if step != 0 { cut[i - 1] } else { 0.0 };
                let back = step != 0 && (step < 0) != falls;
                let jump = f64::from((step.abs() - 1).max(0) + i32::from(back));
                let total = cost + own + through + JUMP * jump;
                if total < next[k] {
                    (next[k], came[k]) = (total, j);
                }
            }
        }
        costs = next;
        from.push(came);
    }
    let mut k = (0..3).fold(1, |best, k| if costs[k] < costs[best] { k } else { best });
    let cost = costs[k];
    let mut out = vec![0; base.len()];
    for i in (0..base.len()).rev() {
        out[i] = base[i] + k as i32 - 1;
        k = from[i][k];
    }
    (out, cost)
}

/// Per column of the drawing: the wall that runs on along x and along z, and what a step
/// between it and the next column that way cuts.
struct Walls {
    wall: [Vec<f64>; 2],
    cut: [Vec<f64>; 2],
}

fn walls(source: &Source, palette: &Palette) -> Walls {
    let grid = &source.grid;
    let none = || vec![0.0; grid.columns.len()];
    let mut out = Walls {
        wall: [none(), none()],
        cut: [none(), none()],
    };
    let (mut open, mut todo) = (Vec::new(), Vec::new());
    let drawn: Vec<Column> = grid.drawn().collect();
    for y in source.origin[1]..grid.height {
        grid.open_air(y, &mut open, &mut todo);
        let is_open = |(x, z): Column| grid.at(x, z).is_none_or(|at| open[at]);
        let arch = |(x, z): Column| {
            is_open((x, z)) && (y + 1..=y + ARCH).any(|y| palette.rank(grid.get((x, y, z))) >= DOOR)
        };
        for &(x, z) in &drawn {
            let Some(at) = grid.at(x, z) else { continue };
            let id = grid.get((x, y, z));
            let rank = palette.rank(id);
            for (axis, (dx, dz)) in [(1, 0), (0, 1)].into_iter().enumerate() {
                let next = (x + dx, z + dz);
                let other = grid.get((next.0, y, next.1));
                if id == AIR {
                    if other == AIR && arch((x, z)) && arch(next) {
                        out.cut[axis][at] += THROUGH_ARCH;
                    }
                    continue;
                }
                // Along a wall one side of both cells looks into the open.
                let sides = [(dz, dx), (-dz, -dx)];
                let faces = sides.iter().any(|&(a, b)| is_open((x + a, z + b)));
                if rank < DOOR || other == AIR || !faces {
                    continue;
                }
                out.wall[axis][at] += 1.0;
                let sees = |rank: u8| rank == DOOR || rank == GLASS;
                let next_rank = palette.rank(other);
                out.cut[axis][at] += if sees(rank) && sees(next_rank) {
                    THROUGH_OPENING
                } else if id != other || rank < FULL {
                    AT_A_CHANGE
                } else {
                    0.0
                };
            }
        }
    }
    out
}

/// Where each column goes, as an offset from the origin.
pub(super) fn plan(source: &Source, shear: &Shear, palette: &Palette) -> Vec<Column> {
    let walls = walls(source, palette);
    let (w, l) = (source.grid.width, source.grid.length);
    let [ox, _, oz] = source.origin;
    let at = |x: i32, z: i32| (x + z * w) as usize;
    let phases = [0.0, -0.125, 0.125, -0.25, 0.25, -0.375, 0.375];
    // The shears are a, then b, then a again. Each takes one shift for all that share its index.
    let best = |wishes: &[Wish], cut: &[f64], line: &dyn Fn(usize) -> f64| {
        let tried = phases.map(|phase| {
            let moved: Vec<Wish> = wishes
                .iter()
                .map(|w| Wish {
                    walls: w.walls,
                    shift: w.shift + phase * w.walls,
                })
                .collect();
            shifts(&moved, cut, |i| line(i) + phase)
        });
        let least = tried
            .into_iter()
            .reduce(|a, b| if b.1 < a.1 { b } else { a });
        least.map(|t| t.0).unwrap_or_default()
    };

    let mut wishes = vec![Wish::default(); l as usize];
    let mut cut = vec![0.0; l as usize];
    let first_line = |z: i32| shear.slant * f64::from(z - oz);
    for z in 0..l {
        for x in 0..w {
            wishes[z as usize].add(walls.wall[1][at(x, z)], first_line(z));
            cut[z as usize] += walls.cut[1][at(x, z)];
        }
    }
    let first = best(&wishes, &cut, &|z| first_line(z as i32));

    let a1 = |x: i32, z: i32| x - ox + first[z as usize];
    let ends = |f: &dyn Fn(i32, i32) -> i32| {
        let all = (0..l).flat_map(|z| (0..w).map(move |x| (x, z)));
        all.fold((i32::MAX, i32::MIN), |e, (x, z)| {
            (e.0.min(f(x, z)), e.1.max(f(x, z)))
        })
    };
    let (low, high) = ends(&a1);
    let mut wishes = vec![Wish::default(); (high - low + 1) as usize];
    let mut cut = vec![0.0; wishes.len()];
    for z in 0..l {
        for x in 0..w {
            let i = (a1(x, z) - low) as usize;
            let (_, b) = shear.exact(f64::from(x - ox), f64::from(z - oz));
            wishes[i].add(walls.wall[0][at(x, z)], b - f64::from(z - oz));
            cut[i] += walls.cut[0][at(x, z)];
        }
    }
    let second = best(&wishes, &cut, &|i| shear.sin * f64::from(i as i32 + low));

    let b2 = |x: i32, z: i32| z - oz + second[(a1(x, z) - low) as usize];
    let (low_b, high_b) = ends(&b2);
    let mut wishes = vec![Wish::default(); (high_b - low_b + 1) as usize];
    let mut cut = vec![0.0; wishes.len()];
    for z in 0..l {
        for x in 0..w {
            let i = (b2(x, z) - low_b) as usize;
            let (a, _) = shear.exact(f64::from(x - ox), f64::from(z - oz));
            wishes[i].add(walls.wall[1][at(x, z)], a - f64::from(a1(x, z)));
            // Where the first shear stepped already the wall is broken there anyway.
            if z + 1 < l && first[z as usize] == first[z as usize + 1] {
                cut[i] += walls.cut[1][at(x, z)];
            }
        }
    }
    let third = best(&wishes, &cut, &|i| {
        shear.slant * f64::from(i as i32 + low_b)
    });
    let all = (0..l).flat_map(|z| (0..w).map(move |x| (x, z)));
    all.map(|(x, z)| {
        let b = b2(x, z);
        (a1(x, z) + third[(b - low_b) as usize], b)
    })
    .collect()
}

impl Moving {
    /// How many steps of the walls go through an opening: what `plan` keeps low.
    #[cfg(test)]
    pub(super) fn cut_openings(&self) -> usize {
        let grid = &self.source.grid;
        let sees = |id: u16| [DOOR, GLASS].contains(&self.palette.rank(id));
        let mut cut = 0;
        for (x, z) in grid.drawn() {
            for (dx, dz) in [(1, 0), (0, 1)] {
                let to = (x + dx, z + dz);
                if grid.at(to.0, to.1).is_none() {
                    continue;
                }
                for y in 0..grid.height {
                    let both = sees(grid.get((x, y, z))) && sees(grid.get((to.0, y, to.1)));
                    let (a, b) = (self.image_at((x, z), y), self.image_at(to, y));
                    cut += usize::from(both && (b.0 - a.0).abs() + (b.1 - a.1).abs() > 1);
                }
            }
        }
        cut
    }
}
