//! Domes, drums and spires, alike from every side: found and moved whole, their plan kept.

use super::{Column, Grid, AIR, BESIDE};
use std::collections::{HashMap, HashSet};

/// Cells that go together: per layer their columns in the drawing, and how far all move.
pub(super) struct Part {
    pub layers: Vec<(i32, Vec<Column>)>,
    pub by: Column,
}

/// Widest part looked for, and how many layers one goes on for at least.
const WIDEST: i32 = 64;
const FEWEST_LAYERS: usize = 3;
/// Up to this width any plan that is the same after a quarter turn counts as round.
const SMALL: i32 = 7;
/// Side of the squares blobs are looked up by.
const SQUARE: i32 = 16;

/// What hangs together in one layer, with all it encloses.
struct Blob {
    low: Column,
    size: Column,
    inside: Vec<bool>,
}

impl Blob {
    /// Twice the middle, so that it is whole.
    fn middle(&self) -> Column {
        (
            2 * self.low.0 + self.size.0 - 1,
            2 * self.low.1 + self.size.1 - 1,
        )
    }

    fn holds(&self, (x, z): Column) -> bool {
        let (x, z) = (x - self.low.0, z - self.low.1);
        let in_box = (0..self.size.0).contains(&x) && (0..self.size.1).contains(&z);
        in_box && self.inside[(x + z * self.size.0) as usize]
    }

    fn columns(&self) -> Vec<Column> {
        let (w, l) = self.size;
        let all = (0..l).flat_map(|z| (0..w).map(move |x| (x + self.low.0, z + self.low.1)));
        all.filter(|&c| self.holds(c)).collect()
    }

    /// Share of the plan that stays covered when it is turned by `sin` and `cos`.
    fn stays(&self, sin: f64, cos: f64) -> f64 {
        let (w, l) = self.size;
        let (mx, mz) = (f64::from(w - 1) / 2.0, f64::from(l - 1) / 2.0);
        let (mut both, mut either) = (0, 0);
        for (x, z) in (-1..=l).flat_map(|z| (-1..=w).map(move |x| (x, z))) {
            let (a, b) = (f64::from(x) - mx, f64::from(z) - mz);
            let to = (
                super::round(a * cos - b * sin + mx) + self.low.0,
                super::round(a * sin + b * cos + mz) + self.low.1,
            );
            let (here, there) = (self.holds((x + self.low.0, z + self.low.1)), self.holds(to));
            both += i32::from(here && there);
            either += i32::from(here || there);
        }
        f64::from(both) / f64::from(either.max(1))
    }

    fn is_even(&self) -> bool {
        // A wide plan has niches and pilasters that a quarter turn does not bring back.
        let least = if self.size.0 < 12 { 0.9 } else { 0.8 };
        self.size.0 == self.size.1 && self.stays(1.0, 0.0) >= least
    }

    fn is_round(&self) -> bool {
        let half = std::f64::consts::FRAC_1_SQRT_2;
        self.size.0 <= SMALL || self.stays(half, half) >= 0.84
    }

    fn within(&self, low: Column, high: Column) -> bool {
        self.low.0 >= low.0
            && self.low.1 >= low.1
            && self.low.0 + self.size.0 - 1 <= high.0
            && self.low.1 + self.size.1 - 1 <= high.1
    }
}

/// The blobs of layer `y` no wider than a part may be.
fn blobs(grid: &Grid, y: i32) -> Vec<Blob> {
    let mut seen = vec![false; grid.columns.len()];
    let mut found = Vec::new();
    for start in grid.drawn() {
        let mut cells = Vec::new();
        let mut todo = vec![start];
        while let Some((x, z)) = todo.pop() {
            let Some(at) = grid.at(x, z).filter(|&at| !seen[at]) else {
                continue;
            };
            if grid.get((x, y, z)) == AIR {
                continue;
            }
            seen[at] = true;
            cells.push((x, z));
            todo.extend((-1..=1).flat_map(|dx| (-1..=1).map(move |dz| (x + dx, z + dz))));
        }
        let Some(&first) = cells.first() else {
            continue;
        };
        let (mut low, mut high) = (first, first);
        for &(x, z) in &cells {
            low = (low.0.min(x), low.1.min(z));
            high = (high.0.max(x), high.1.max(z));
        }
        let size = (high.0 - low.0 + 1, high.1 - low.1 + 1);
        if size.0.max(size.1) > WIDEST {
            continue;
        }
        let at = |(x, z): Column| {
            let in_box = (0..size.0).contains(&x) && (0..size.1).contains(&z);
            in_box.then_some((x + z * size.0) as usize)
        };
        let mut solid = vec![false; (size.0 * size.1) as usize];
        for &(x, z) in &cells {
            if let Some(i) = at((x - low.0, z - low.1)) {
                solid[i] = true;
            }
        }
        let mut inside = vec![true; solid.len()];
        let mut todo: Vec<Column> = (0..size.0)
            .flat_map(|x| [(x, 0), (x, size.1 - 1)])
            .collect();
        todo.extend((0..size.1).flat_map(|z| [(0, z), (size.0 - 1, z)]));
        while let Some((x, z)) = todo.pop() {
            let Some(i) = at((x, z)).filter(|&i| inside[i] && !solid[i]) else {
                continue;
            };
            inside[i] = false;
            todo.extend(BESIDE.map(|(dx, dz)| (x + dx, z + dz)));
        }
        found.push(Blob { low, size, inside });
    }
    found
}

/// The parts of the drawing that keep their plan. `place` is where the turn takes a column.
pub(super) fn round_parts(grid: &Grid, place: impl Fn(Column) -> Column) -> Vec<Part> {
    let layers: Vec<Vec<Blob>> = (0..grid.height).map(|y| blobs(grid, y)).collect();
    // Runs of even blobs one over another about one axis, as (layer, blob).
    let mut runs: Vec<Vec<(usize, usize)>> = Vec::new();
    // The runs that reached the layer below, by the middle they had there.
    let mut open: HashMap<Column, usize> = HashMap::new();
    for (y, layer) in layers.iter().enumerate() {
        let mut next = HashMap::new();
        for (i, blob) in layer.iter().enumerate() {
            if blob.size.0 < 3 || !blob.is_even() {
                continue;
            }
            let (a, b) = blob.middle();
            let near = (-1..=1).flat_map(|da| (-1..=1).map(move |db| (a + da, b + db)));
            let on = near.filter_map(|c| open.get(&c).copied()).min();
            let run = on.unwrap_or_else(|| {
                runs.push(Vec::new());
                runs.len() - 1
            });
            runs[run].push((y, i));
            next.insert((a, b), run);
        }
        open = next;
    }
    for run in &mut runs {
        let clear = clear_from(grid, &layers, run);
        run.drain(..clear);
    }
    runs.sort_by_key(|run| std::cmp::Reverse(run.len()));
    // Each layer's blobs by the square of the plan their corner lies in.
    let squares: Vec<HashMap<Column, Vec<usize>>> = layers
        .iter()
        .map(|layer| {
            let mut squares: HashMap<Column, Vec<usize>> = HashMap::new();
            for (i, blob) in layer.iter().enumerate() {
                let square = (blob.low.0 / SQUARE, blob.low.1 / SQUARE);
                squares.entry(square).or_default().push(i);
            }
            squares
        })
        .collect();
    let mut taken: HashSet<(usize, usize)> = HashSet::new();
    let mut parts = Vec::new();
    for run in runs {
        let blob = |&(y, i): &(usize, usize)| &layers[y][i];
        if run.len() < FEWEST_LAYERS || run.iter().any(|at| taken.contains(at)) {
            continue;
        }
        let round = run.iter().filter(|at| blob(at).is_round()).count();
        let (bottom, top) = (run[0].0, run[run.len() - 1].0);
        let mut part: Vec<(i32, Vec<Column>)> = Vec::new();
        let (mut low, mut high) = (blob(&run[0]).low, (0, 0));
        for at in &run {
            let b = blob(at);
            low = (low.0.min(b.low.0), low.1.min(b.low.1));
            high.0 = high.0.max(b.low.0 + b.size.0 - 1);
            high.1 = high.1.max(b.low.1 + b.size.1 - 1);
            part.push((at.0 as i32, b.columns()));
        }
        // Down to what it stands on, as long as its own wall goes on by itself.
        let plan = blob(&run[0]);
        let rim: Vec<Column> = plan.columns();
        let edge: Vec<Column> = rim
            .iter()
            .copied()
            .filter(|&(x, z)| BESIDE.iter().any(|(dx, dz)| !plan.holds((x + dx, z + dz))))
            .collect();
        let mut round_it: HashSet<Column> = HashSet::new();
        for &(x, z) in &edge {
            for (dx, dz) in BESIDE {
                if !plan.holds((x + dx, z + dz)) {
                    round_it.insert((x + dx, z + dz));
                }
            }
        }
        let mut lowest = bottom as i32;
        while lowest > 0 {
            let y = lowest - 1;
            let filled = |c: &Column| grid.get((c.0, y, c.1)) != AIR;
            let walls = edge.iter().filter(|c| filled(c)).count();
            let beside = round_it.iter().filter(|c| filled(c)).count();
            if walls * 10 < edge.len() * 9 || beside * 5 > round_it.len() * 2 {
                break;
            }
            part.push((y, rim.clone()));
            lowest = y;
        }
        let is_round = round * 10 >= run.len() * 7;
        if !is_round {
            continue;
        }
        taken.extend(&run);
        // Up to its finial: whatever stands on it and nowhere else.
        for (y, layer) in layers.iter().enumerate().skip(top + 1) {
            let across = low.0 / SQUARE..=high.0 / SQUARE;
            let near = across.flat_map(|a| (low.1 / SQUARE..=high.1 / SQUARE).map(move |b| (a, b)));
            let mut on: Vec<usize> = near
                .filter_map(|square| squares[y].get(&square))
                .flatten()
                .copied()
                .filter(|&i| layer[i].within(low, high) && !taken.contains(&(y, i)))
                .collect();
            on.sort_unstable();
            if on.is_empty() {
                break;
            }
            part.push((
                y as i32,
                on.iter().flat_map(|&i| layer[i].columns()).collect(),
            ));
            taken.extend(on.iter().map(|&i| (y, i)));
        }
        let middle = most_common_middle(run.iter().map(|at| blob(at).middle()));
        parts.push(Part {
            layers: part,
            by: carried(middle, &place),
        });
    }
    parts
}

/// Where from the run goes up by itself, holding nothing beside it and held by nothing there.
fn clear_from(grid: &Grid, layers: &[Vec<Blob>], run: &[(usize, usize)]) -> usize {
    for i in (1..run.len()).rev() {
        let (y, upper) = (run[i].0 as i32, &layers[run[i].0][run[i].1]);
        let lower = &layers[run[i - 1].0][run[i - 1].1];
        let filled = |(x, z): Column, y: i32| grid.get((x, y, z)) != AIR;
        let stands_on_it = |c: &Column| filled(*c, y) && filled(*c, y - 1) && !upper.holds(*c);
        let stands_beside = |c: &Column| filled(*c, y) && filled(*c, y - 1) && !lower.holds(*c);
        if lower.columns().iter().any(stands_on_it) || upper.columns().iter().any(stands_beside) {
            return i;
        }
    }
    0
}

fn most_common_middle(middles: impl Iterator<Item = Column>) -> Column {
    let mut counts: HashMap<Column, usize> = HashMap::new();
    for middle in middles {
        *counts.entry(middle).or_default() += 1;
    }
    let most = counts.into_iter().max_by_key(|&(at, n)| (n, at));
    most.map_or((0, 0), |m| m.0)
}

/// How far the turn carries the axis at twice `middle`, in whole blocks.
fn carried(middle: Column, place: &impl Fn(Column) -> Column) -> Column {
    let (x, z) = (middle.0.div_euclid(2), middle.1.div_euclid(2));
    let (dx, dz) = (middle.0.rem_euclid(2), middle.1.rem_euclid(2));
    let round = [(x, z), (x + dx, z), (x, z + dz), (x + dx, z + dz)];
    let sum = round.iter().fold((0, 0), |sum, &c| {
        let to = place(c);
        (sum.0 + to.0 - c.0, sum.1 + to.1 - c.1)
    });
    (
        super::round(f64::from(sum.0) / 4.0),
        super::round(f64::from(sum.1) / 4.0),
    )
}
