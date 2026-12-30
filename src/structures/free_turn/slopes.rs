//! Stairs of roofs and cornices faced up the slope they lie on now, corners included.

use super::{Cell, Column, Grid, Moving, Palette, Shear, State, AIR, FULL, GLASS, SIDES};

/// The quarters of a stair's plan that stand full height, north-east first, then clockwise.
type Quarters = [bool; 4];

fn quarters_of(state: &State) -> Option<Quarters> {
    let f = state.faces()?;
    let mut full = [false; 4];
    // `f` counts the sides as the quarters are counted: side `f` lies between quarters f - 1 and f.
    let (left, right) = ((f + 3) % 4, f);
    let (back_left, back_right) = ((f + 2) % 4, (f + 1) % 4);
    let stand: &[usize] = match state.get("shape").unwrap_or("straight") {
        "outer_left" => &[left],
        "outer_right" => &[right],
        "inner_left" => &[left, right, back_left],
        "inner_right" => &[left, right, back_right],
        _ => &[left, right],
    };
    for &q in stand {
        full[q] = true;
    }
    Some(full)
}

fn faced(full: Quarters) -> Option<(usize, &'static str)> {
    let count = full.iter().filter(|&&q| q).count();
    let only = |stands: bool| (0..4).find(|&q| full[q] == stands);
    match count {
        1 => only(true).map(|q| ((q + 1) % 4, "outer_left")),
        2 => (0..4)
            .find(|&f| full[f] && full[(f + 3) % 4])
            .map(|f| (f, "straight")),
        3 => only(false).map(|q| ((q + 3) % 4, "inner_left")),
        _ => None,
    }
}

/// The way up over a stair, east and south.
fn way_up(full: Quarters) -> (f64, f64) {
    let ways = [(1.0, -1.0), (1.0, 1.0), (-1.0, 1.0), (-1.0, -1.0)];
    let stand = ways.iter().zip(full).filter(|q| q.1);
    stand.fold((0.0, 0.0), |sum, (way, _)| (sum.0 + way.0, sum.1 + way.1))
}

/// Cosine between two ways.
fn agree(a: (f64, f64), b: (f64, f64)) -> f64 {
    let long = a.0.hypot(a.1) * b.0.hypot(b.1);
    match long > 0.0 {
        true => (a.0 * b.0 + a.1 * b.1) / long,
        false => -1.0,
    }
}

/// The quarters a stair at `cell` has to raise to join what stands beside it.
fn wanted(grid: &Grid, palette: &Palette, cell: Cell) -> Option<Quarters> {
    let (x, y, z) = cell;
    let half = |s: &State| s.get("half").unwrap_or("bottom") == "top";
    let top = half(palette.state(grid.get(cell)));
    let side = |(dx, dz): (i32, i32)| {
        let id = grid.get((x + dx, y, z + dz));
        let state = palette.state(id);
        if id == AIR {
            -1
        } else if state.name.ends_with("_stairs") {
            i32::from(half(state) != top)
        } else if state.name.ends_with("_slab") {
            match state.get("type") {
                Some("double") => 1,
                Some("top") if !top => 1,
                Some("bottom") if top => 1,
                _ => -1,
            }
        } else if palette.rank(id) >= GLASS {
            1
        } else {
            -1
        }
    };
    let sides = SIDES.map(|(_, way)| side(way));
    let total: i32 = sides.iter().sum();
    let mut full = [false; 4];
    for (q, full) in full.iter_mut().enumerate() {
        let near = sides[q] + sides[(q + 1) % 4];
        let far = sides[(q + 2) % 4] + sides[(q + 3) % 4];
        *full = near > far || (near == far && total > 0);
    }
    faced(full).map(|_| full)
}

/// Marks the stairs of the drawing that lie as their slope has them, so that they follow it.
pub(super) fn mark(grid: &mut Grid, palette: &mut Palette) {
    let marks: Vec<(Cell, State)> = stairs(grid, palette)
        .into_iter()
        .filter_map(|cell| {
            let state = palette.state(grid.get(cell));
            let (drawn, slope) = (quarters_of(state)?, wanted(grid, palette, cell)?);
            let follows = agree(way_up(drawn), way_up(slope)) > 0.7;
            follows.then(|| {
                let mut state = state.clone();
                state.follows = true;
                (cell, state)
            })
        })
        .collect();
    for (cell, state) in marks {
        let id = palette.id(state);
        grid.set(cell, id);
    }
}

fn stairs(grid: &Grid, palette: &Palette) -> Vec<Cell> {
    let is: Vec<bool> = palette
        .states
        .iter()
        .map(|s| s.name.ends_with("_stairs"))
        .collect();
    grid.found(&is)
}

/// Thickest roof shell that is moved whole, and how far one is moved at most.
const SHELL: usize = 6;
const LIFT: i32 = 3;
/// How far over a steep roof the seal may have left a block of its courses.
const STRAY: i32 = 8;

/// The top of a column that may belong to a roof: twice its height, and what it is made of.
#[derive(Clone, Copy, PartialEq)]
struct Top {
    twice: i32,
    /// The palette's block and slab of the roofing, `AIR` for one the drawing has none of.
    made: [u16; 2],
    stair: bool,
}

/// Rise per column of a slope and how far `at` lies off its line, both in half blocks.
fn slope(at: Top, beside: impl Fn(i32) -> Option<Top>) -> Option<(f64, f64)> {
    let twice = |i: i32| {
        let top = if i == 0 { Some(at) } else { beside(i) };
        top.filter(|t| t.made == at.made && t.stair == at.stair)
            .map(|t| t.twice)
    };
    for reach in [2, 1] {
        let tops: Option<Vec<i32>> = (-reach..=reach).map(twice).collect();
        let Some(tops) = tops else { continue };
        let steps: Vec<i32> = tops.windows(2).map(|w| w[1] - w[0]).collect();
        let one_way = steps.iter().all(|&s| (0..=5).contains(&s))
            || steps.iter().all(|&s| (-5..=0).contains(&s));
        if one_way && steps.iter().filter(|&&s| s != 0).count() >= 2 {
            let mean = f64::from(tops.iter().sum::<i32>()) / tops.len() as f64;
            let rise = f64::from(tops[tops.len() - 1] - tops[0]) / f64::from(2 * reach);
            return Some((rise, mean - f64::from(at.twice)));
        }
    }
    None
}

impl Moving {
    /// The roof top of a source column with its layer.
    fn roof_tops(&self) -> Vec<Option<(i32, Top)>> {
        let old = &self.source.grid;
        let mut kinds: Vec<Option<([u16; 2], bool)>> = Vec::new();
        for (id, state) in self.palette.states.iter().enumerate() {
            let id = id as u16;
            let base = state.name.strip_suffix("_slab").unwrap_or(&state.name);
            let find = |name: &str, slab: bool| {
                let is = |s: &State| s.name == name && (!slab || s.get("type") == Some("bottom"));
                self.palette.states.iter().position(is).unwrap_or(0) as u16
            };
            let bottom = state.get("half").unwrap_or("bottom") == "bottom";
            kinds.push(if state.follows && bottom {
                Some(([id, AIR], true))
            } else if state.name.ends_with("_slab") {
                let lies = state.get("type") == Some("bottom");
                lies.then(|| ([find(base, false), id], false))
            } else if self.palette.rank(id) == FULL {
                Some(([id, find(&format!("{base}_slab"), true)], false))
            } else {
                None
            });
        }
        let all = (0..old.length).flat_map(|z| (0..old.width).map(move |x| (x, z)));
        all.map(|(x, z)| {
            let column = old.column(x, z)?;
            let y = column.iter().rposition(|&id| id != AIR)?;
            let (made, stair) = kinds[usize::from(column[y])]?;
            let slab = made[1] == column[y];
            let twice = 2 * y as i32 + if slab { 1 } else { 2 };
            Some((y as i32, Top { twice, made, stair }))
        })
        .collect()
    }

    /// Gives each column of a sloping roof the height its slope has where the column truly lies.
    pub(super) fn lay_slopes(&mut self, shear: &Shear) {
        let tops = self.roof_tops();
        let old = &self.source.grid;
        let [ox, _, oz] = self.source.origin;
        let mut laid: Vec<(Column, i32, Top, i32)> = Vec::new();
        for from in old.drawn() {
            let to = self.image_of(from);
            let top = |x: i32, z: i32| old.at(x, z).and_then(|at| tops[at]);
            let Some((y, at)) = top(from.0, from.1) else {
                continue;
            };
            let along = |(dx, dz): Column| {
                slope(at, |i| top(from.0 + i * dx, from.1 + i * dz).map(|t| t.1))
            };
            let ways = [along((1, 0)), along((0, 1))];
            let sloped = ways.iter().flatten().count();
            let whole = self
                .parts
                .get(&from)
                .is_some_and(|p| p.iter().any(|l| l.0 == y));
            if sloped == 0 || whole || self.kept_plan((to.0, y, to.1)) {
                continue;
            }
            // Rebuilding from the old column must neither restore a door that moved
            // away nor overwrite a leaf that moved in.
            let over_door = old
                .column(from.0, from.1)
                .into_iter()
                .chain(self.grid.column(to.0, to.1))
                .flatten()
                .any(|&id| self.palette.is_door(id));
            if over_door {
                continue;
            }
            let (a, b) = (f64::from(to.0 + self.low.0), f64::from(to.1 + self.low.1));
            let truly = [
                a * shear.cos + b * shear.sin + f64::from(ox - from.0),
                b * shear.cos - a * shear.sin + f64::from(oz - from.1),
            ];
            let mut lift = 0.0;
            for (way, off) in ways.iter().zip(truly) {
                if let Some((rise, line)) = way {
                    lift += rise * off + line / sloped as f64;
                }
            }
            let twice = super::round(f64::from(at.twice) + lift);
            let blocks_only = at.stair || at.made.contains(&AIR);
            let twice = match blocks_only {
                true => at.twice + 2 * super::round(lift / 2.0),
                false => twice,
            };
            laid.push((
                from,
                y,
                at,
                twice.clamp(at.twice - 2 * LIFT, at.twice + 2 * LIFT),
            ));
        }
        for (from, y, at, twice) in laid {
            let to = self.image_of(from);
            let old = self.source.grid.column(from.0, from.1).unwrap_or_default();
            let thick = old[..=y as usize].iter().rev().take_while(|&&id| id != AIR);
            let thick = thick.count();
            let [block, slab] = at.made;
            // The layer of the new top, and what tops it.
            let (top, head) = match twice % 2 {
                _ if at.stair => (y + (twice - at.twice) / 2, block),
                0 => (twice / 2 - 1, if block == AIR { slab } else { block }),
                _ => (twice / 2, if slab == AIR { block } else { slab }),
            };
            let lift = top - y;
            let body: Vec<u16> = old[y as usize + 1 - thick..y as usize].to_vec();
            let low = y + 1 - thick as i32;
            // A thin roof moves whole; of a wall up to the roof only the head grows or is cut.
            let shell = thick <= SHELL;
            let least = if shell { thick as i32 - 1 } else { low + 1 };
            if top < least || top + 1 >= self.grid.height {
                continue;
            }
            let inner = |y: i32| {
                let at = if shell { y - lift - low } else { y - low };
                let id = usize::try_from(at).ok().and_then(|i| body.get(i)).copied();
                // Higher than it was, it grows by its own roofing.
                id.or((at >= 0).then_some(block))
            };
            let foot = if shell { low + lift.min(0) } else { low };
            for y in foot..=(y.max(top) + STRAY).min(self.grid.height - 1) {
                let cell = (to.0, y, to.1);
                if self.kept_plan(cell) {
                    break;
                }
                // A block of another kind up there closes the corner of a wall beside the roof.
                if y > top && !at.made.contains(&self.grid.get(cell)) {
                    continue;
                }
                let id = match y.cmp(&top) {
                    std::cmp::Ordering::Less => inner(y).unwrap_or(AIR),
                    std::cmp::Ordering::Equal => head,
                    std::cmp::Ordering::Greater => AIR,
                };
                self.grid.set(cell, id);
            }
        }
    }

    /// Faces the marked stairs up the slope they lie on after the turn by `sin` and `cos`.
    pub(super) fn face_slopes(&mut self, sin: f64, cos: f64) {
        let mut anew: Vec<(Cell, State)> = Vec::new();
        for cell in stairs(&self.grid, &self.palette) {
            let state = self.palette.state(self.grid.get(cell));
            // What moved whole lies as it was drawn.
            if !state.follows || self.kept_plan(cell) {
                continue;
            }
            let Some(drawn) = quarters_of(state) else {
                continue;
            };
            let Some(slope) = wanted(&self.grid, &self.palette, cell) else {
                continue;
            };
            let up = way_up(drawn);
            let truly = (up.0 * cos - up.1 * sin, up.0 * sin + up.1 * cos);
            if agree(truly, way_up(slope)) < 0.35 {
                continue;
            }
            if let Some((facing, shape)) = faced(slope) {
                // The end of a run that a step has bared turns its corner already.
                let ends = state.get("shape").is_some_and(|s| s.starts_with("outer"));
                if ends && shape == "straight" && state.faces() == Some(facing) {
                    continue;
                }
                let mut state = state.clone();
                state
                    .props
                    .insert("facing".to_string(), SIDES[facing].0.to_string());
                state.props.insert("shape".to_string(), shape.to_string());
                anew.push((cell, state));
            }
        }
        for (cell, state) in anew {
            let id = self.palette.id(state);
            self.grid.set(cell, id);
        }
    }
}
