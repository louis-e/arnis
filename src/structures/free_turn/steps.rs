//! Where the three shears step: near the true line, but beside an opening and not through it.

use super::{Column, Grid, Moving, Palette, Shear, Source, AIR, DOOR, FULL, GLASS};

/// What a step costs per layer it cuts, against the square of how far a wall stands off its line.
const OFF_LINE: f64 = 0.6;
const THROUGH_OPENING: f64 = 3.0;
const THROUGH_ARCH: f64 = 1.0;
const AT_A_CHANGE: f64 = 0.1;
/// An even rhythm is kept unless it cuts this many times what steps set one by one would.
const UNEVEN_WORTH: f64 = 1.15;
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

/// Shifts in one even rhythm from end to end: of the slopes that repeat within a few columns
/// and end within a block of the true one, and their phases, the one that cuts the least.
fn rhythm(count: usize, slope: f64, low: i32, cut: &[f64]) -> (Vec<i32>, f64) {
    let half = count as f64 / 2.0;
    let mut slopes = vec![slope];
    for treads in 1..=9 {
        let snapped = (slope * f64::from(treads)).round() / f64::from(treads);
        if (snapped - slope).abs() * half <= 1.0 {
            slopes.insert(0, snapped);
            break;
        }
    }
    let middle = f64::from(low) + half;
    let mut best: Option<(f64, Vec<i32>, f64)> = None;
    for (even, &slant) in slopes.iter().enumerate() {
        for phase in [0.0, -0.125, 0.125, -0.25, 0.25, -0.375, 0.375] {
            let line =
                |i: usize| slope * middle + slant * (f64::from(i as i32 + low) - middle) + phase;
            let shifts: Vec<i32> = (0..count).map(|i| super::round(line(i))).collect();
            let steps = shifts.windows(2).zip(cut).filter(|(s, _)| s[0] != s[1]);
            let through: f64 = steps.map(|(_, cut)| cut).sum();
            let cost = (through + 1.0) * (1.0 + 0.3 * even as f64);
            if best.as_ref().is_none_or(|b| cost < b.0) {
                best = Some((cost, shifts, through));
            }
        }
    }
    best.map(|b| (b.1, b.2)).unwrap_or_default()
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

/// The angle a drawing itself is drawn at and the rounding of its shears.
struct Own {
    shear: Shear,
    degrees: f64,
    phase: [f64; 3],
    /// What each row, and then each column, still slides by to line up with the next.
    slides: [Slides; 2],
}

/// Slides by index from the first one; none past the ends.
#[derive(Clone, Default)]
struct Slides {
    first: i32,
    by: Vec<i32>,
}

impl Slides {
    fn at(&self, i: i32) -> i32 {
        let i = usize::try_from(i - self.first).ok();
        i.and_then(|i| self.by.get(i)).copied().unwrap_or(0)
    }

    /// The slides, one block at most, that lay the walls of `layers` straight across the rows;
    /// a cell is its row and its place in it.
    fn lined_up(layers: &[Vec<Column>]) -> Slides {
        let rows = || layers.iter().flatten().map(|c| c.0);
        let (Some(first), Some(last)) = (rows().min(), rows().max()) else {
            return Slides::default();
        };
        let mut cells: Vec<Vec<(usize, i32)>> = vec![Vec::new(); (last - first + 1) as usize];
        for (layer, found) in layers.iter().enumerate() {
            for &(row, place) in found {
                cells[(row - first) as usize].push((layer, place));
            }
        }
        for row in &mut cells {
            row.sort_unstable();
        }
        let shared = |a: &[(usize, i32)], b: &[(usize, i32)], by: i32| {
            let on =
                |&&(layer, place): &&(usize, i32)| b.binary_search(&(layer, place + by)).is_ok();
            a.iter().filter(on).count() as i64
        };
        // A slide has to earn its place, or a round wall would be pulled about.
        const STILL: i64 = 1;
        let mut sums = [-STILL, 0, -STILL];
        let mut from: Vec<[usize; 3]> = Vec::new();
        for pair in cells.windows(2) {
            let mut next = [i64::MIN; 3];
            let mut came = [1; 3];
            for (k, sum) in next.iter_mut().enumerate() {
                for (j, before) in sums.iter().enumerate() {
                    // Row a slid by j - 1 meets row b slid by k - 1.
                    let meet = shared(&pair[0], &pair[1], j as i32 - k as i32);
                    let total = before + 2 * meet - if k == 1 { 0 } else { STILL };
                    if total > *sum {
                        (*sum, came[k]) = (total, j);
                    }
                }
            }
            sums = next;
            from.push(came);
        }
        let mut k = (0..3).fold(1, |best, k| if sums[k] > sums[best] { k } else { best });
        let mut by = vec![0; cells.len()];
        for i in (0..cells.len()).rev() {
            by[i] = k as i32 - 1;
            if i > 0 {
                k = from[i - 1][k];
            }
        }
        Slides { first, by }
    }
}

impl Own {
    /// Where a column lies once the drawing's own turn is undone.
    fn undone(&self, (a, b): Column) -> Column {
        let [first, second, third] = self.phase;
        let a = a - super::round(self.shear.slant * f64::from(b) + third);
        let b = b - super::round(self.shear.sin * f64::from(a) + second);
        let a = a - super::round(self.shear.slant * f64::from(b) + first);
        let a = a + self.slides[0].at(b);
        (a, b + self.slides[1].at(a))
    }

    /// How long the outer walls run straight in that frame.
    fn straightness(&self, layers: &[Vec<Column>], seen: &mut Vec<bool>) -> u64 {
        let mut sum = 0;
        for layer in layers {
            let cells: Vec<Column> = layer.iter().map(|&c| self.undone(c)).collect();
            let low = cells
                .iter()
                .fold((i32::MAX, i32::MAX), |l, c| (l.0.min(c.0), l.1.min(c.1)));
            let high = cells
                .iter()
                .fold((i32::MIN, i32::MIN), |h, c| (h.0.max(c.0), h.1.max(c.1)));
            let (w, l) = (high.0 - low.0 + 1, high.1 - low.1 + 1);
            seen.clear();
            seen.resize((w * l) as usize, false);
            for &(a, b) in &cells {
                seen[(a - low.0 + (b - low.1) * w) as usize] = true;
            }
            let mut runs = |count: i32, long: i32, at: &dyn Fn(i32, i32) -> usize| {
                for i in 0..count {
                    let mut run = 0u64;
                    for k in 0..=long {
                        if k < long && seen[at(i, k)] {
                            run += 1;
                        } else {
                            sum += run * run;
                            run = 0;
                        }
                    }
                }
            };
            runs(l, w, &|i, k| (k + i * w) as usize);
            runs(w, l, &|i, k| (i + k * w) as usize);
        }
        sum
    }
}

/// Least own angle worth undoing, and how much straighter the walls must run without it.
const LEAST_OWN_DEG: f64 = 3.0;
const STRAIGHTER_PERCENT: u64 = 118;
/// Least blocks of outer wall in the layers looked at to tell an angle by.
const LEAST_WALL: usize = 300;

/// The angle the drawing itself is drawn at, if its walls show one.
fn own_turn(source: &Source) -> Option<Own> {
    let grid = &source.grid;
    let [ox, ground, oz] = source.origin;
    let layers: Vec<Vec<Column>> = (0..8)
        .map(|i| ground + 1 + i * (grid.height - ground - 1) / 8)
        .map(|y| {
            let filled = |x: i32, z: i32| grid.get((x, y, z)) != AIR;
            let outer = |&(x, z): &Column| {
                filled(x, z) && super::BESIDE.iter().any(|(dx, dz)| !filled(x + dx, z + dz))
            };
            let all = grid.drawn().filter(outer);
            all.map(|(x, z)| (x - ox, z - oz)).collect()
        })
        .filter(|layer: &Vec<Column>| layer.len() > 10)
        .collect();
    // A shed's few blocks run straight at any angle.
    if layers.iter().map(Vec::len).sum::<usize>() < LEAST_WALL {
        return None;
    }
    let own = |degrees: f64, phase: [f64; 3]| Own {
        shear: Shear::new(degrees),
        degrees,
        phase,
        slides: Default::default(),
    };
    let mut seen = Vec::new();
    let mut score = |own: Own| (own.straightness(&layers, &mut seen), own);
    let (as_drawn, _) = score(own(0.0, [0.0; 3]));
    let mut coarse: Vec<(u64, Own)> = (-45..=45)
        .map(|degrees| score(own(f64::from(degrees), [0.0; 3])))
        .collect();
    coarse.sort_by_key(|c| std::cmp::Reverse(c.0));
    // Where no angle comes near, the drawing is square as it is, as most are.
    let least = coarse[0].0 * 9 / 10;
    coarse.retain(|c| c.0 >= least && c.1.degrees.abs() >= LEAST_OWN_DEG);
    coarse.truncate(4);
    let phases = [-0.375, -0.125, 0.125, 0.375];
    let mut best: Option<(u64, Own)> = None;
    for (_, near) in coarse {
        let grid = (0..64).map(|i| [phases[i % 4], phases[i / 4 % 4], phases[i / 16]]);
        let tried = grid.map(|phase| score(own(near.degrees, phase)));
        let mut at = tried.max_by_key(|t| t.0)?;
        for step in [0.125, 0.0625] {
            loop {
                let (degrees, phase) = (at.1.degrees, at.1.phase);
                let turned = [-4.0 * step, 4.0 * step].map(|by| (degrees + by, phase));
                let slid = (0..6).map(|i| {
                    let mut phase = phase;
                    phase[i / 2] += if i % 2 == 0 { step } else { -step };
                    (degrees, phase)
                });
                let near = turned.into_iter().chain(slid);
                let next = near.map(|(d, p)| score(own(d, p))).max_by_key(|t| t.0)?;
                if next.0 <= at.0 {
                    break;
                }
                at = next;
            }
        }
        if best.as_ref().is_none_or(|b| at.0 > b.0) {
            best = Some(at);
        }
    }
    let (_, mut own) = best?;
    let undone = |own: &Own, flip: bool| -> Vec<Vec<Column>> {
        let cell = |&c: &Column| {
            let (a, b) = own.undone(c);
            if flip {
                (b, a)
            } else {
                (a, b)
            }
        };
        let layers = layers.iter().map(|layer| layer.iter().map(cell).collect());
        layers.collect()
    };
    own.slides[0] = Slides::lined_up(&undone(&own, true));
    own.slides[1] = Slides::lined_up(&undone(&own, false));
    let straight = own.straightness(&layers, &mut seen);
    let worth =
        own.degrees.abs() >= LEAST_OWN_DEG && straight * 100 >= as_drawn * STRAIGHTER_PERCENT;
    worth.then_some(own)
}

/// Where each column goes under a turn by `degrees`, at most 45, as an offset from the origin.
/// A drawing made at an angle of its own is turned from its square plan, once and not twice.
pub(super) fn plan(source: &Source, degrees: f64, palette: &Palette) -> Vec<Column> {
    let Some(own) = own_turn(source) else {
        return plan_square(source, &Shear::new(degrees), palette);
    };
    let grid = &source.grid;
    let [ox, oy, oz] = source.origin;
    let all = || (0..grid.length).flat_map(|z| (0..grid.width).map(move |x| (x, z)));
    let flat: Vec<Column> = all().map(|(x, z)| own.undone((x - ox, z - oz))).collect();
    let (mut low, mut high) = ((0, 0), (0, 0));
    for &(a, b) in &flat {
        low = (low.0.min(a), low.1.min(b));
        high = (high.0.max(a), high.1.max(b));
    }
    let mut square = Grid::new(high.0 - low.0 + 1, grid.height, high.1 - low.1 + 1);
    for (from, &(a, b)) in all().zip(&flat) {
        let to = square.at(a - low.0, b - low.1);
        if let (Some(at), Some(column)) = (to, grid.column(from.0, from.1)) {
            square.columns[at] = square.cells.len() as u32;
            square.cells.extend_from_slice(column);
        }
    }
    let square = Source {
        grid: square,
        origin: [-low.0, oy, -low.1],
    };
    let (quarters, rest) = super::split(degrees + own.degrees);
    let image = plan_square(&square, &Shear::new(rest), palette);
    let width = square.grid.width;
    flat.iter()
        .map(|&(a, b)| {
            let (a, b) = image[(a - low.0 + (b - low.1) * width) as usize];
            [(a, b), (-b, a), (-a, -b), (b, -a)][usize::from(quarters)]
        })
        .collect()
}

/// Where each column of a drawing that lies square goes, as an offset from the origin.
fn plan_square(source: &Source, shear: &Shear, palette: &Palette) -> Vec<Column> {
    let walls = walls(source, palette);
    let (w, l) = (source.grid.width, source.grid.length);
    let [ox, _, oz] = source.origin;
    let at = |x: i32, z: i32| (x + z * w) as usize;
    let phases = [0.0, -0.125, 0.125, -0.25, 0.25, -0.375, 0.375];
    let choose = |even: (Vec<i32>, f64), planned: Vec<i32>, cut: &[f64]| {
        let through = |shifts: &[i32]| -> f64 {
            let steps = shifts.windows(2).zip(cut).filter(|(s, _)| s[0] != s[1]);
            steps.map(|(_, cut)| cut).sum()
        };
        match even.1 <= UNEVEN_WORTH * through(&planned) {
            true => even.0,
            false => planned,
        }
    };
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
    let planned = best(&wishes, &cut, &|z| first_line(z as i32));
    let first = choose(rhythm(l as usize, shear.slant, -oz, &cut), planned, &cut);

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
    let planned = best(&wishes, &cut, &|i| shear.sin * f64::from(i as i32 + low));
    let second = choose(rhythm(wishes.len(), shear.sin, low, &cut), planned, &cut);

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
    let planned = best(&wishes, &cut, &|i| {
        shear.slant * f64::from(i as i32 + low_b)
    });
    let third = choose(
        rhythm(wishes.len(), shear.slant, low_b, &cut),
        planned,
        &cut,
    );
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
