//! Seams the turn opens, closed: walls, floors and roofs stay whole.

use super::{
    most_common, Cell, Column, Moving, Shear, AIR, BESIDE, DOOR, FULL, GLASS, SAME, SHAPED,
};
use std::collections::{HashMap, HashSet};

impl Moving {
    /// Fills between cells that closed a wall, floor or roof and now share no side.
    pub(super) fn seal(&mut self, shear: &Shear) {
        let kept_free: HashSet<Cell> = self
            .doors()
            .into_iter()
            .flat_map(|d| self.way_in(d))
            .collect();
        let drawn: Vec<Column> = self.source.grid.drawn().collect();
        for (dx, dz) in [(1, 0), (0, 1)] {
            for &one in &drawn {
                let two = (one.0 + dx, one.1 + dz);
                if self.source.grid.column(two.0, two.1).is_none() {
                    continue;
                }
                let mut images = (one, one);
                let mut walk = Vec::new();
                for y in 0..self.grid.height {
                    let Some(fill) = self.fill(one, two, y) else {
                        continue;
                    };
                    let (from, to) = (self.image_at(one, y), self.image_at(two, y));
                    let (da, db) = ((to.0 - from.0).abs(), (to.1 - from.1).abs());
                    if da + db < 2 {
                        continue;
                    }
                    if images != (from, to) {
                        images = (from, to);
                        walk = self.between(shear, (one, two), images);
                    }
                    let at = |c: Column| (c.0, y, c.1);
                    let open =
                        |m: &Moving, c: Column| m.is_free(at(c)) && !kept_free.contains(&at(c));
                    if (da, db) == (1, 1) {
                        // Either corner joins the two; the one off the true line is second best.
                        let other = (from.0 + to.0 - walk[0].0, from.1 + to.1 - walk[0].1);
                        let corners = [walk[0], other];
                        if corners.iter().any(|&c| self.rank(at(c)) >= DOOR) {
                            continue;
                        }
                        if let Some(&c) = corners.iter().find(|&&c| open(self, c)) {
                            self.grid.set(at(c), fill);
                        }
                    } else {
                        for &c in &walk {
                            if open(self, c) {
                                self.grid.set(at(c), fill);
                            }
                        }
                    }
                }
            }
        }
    }

    /// Closes seams between blocks that met only along an edge and were pulled apart.
    pub(super) fn seal_edges(&mut self, shear: &Shear) {
        let drawn: Vec<Column> = self.source.grid.drawn().collect();
        let across = [(1, 1), (1, -1)].map(|way| (way, 0));
        let over = BESIDE.map(|way| (way, 1));
        for &one in &drawn {
            for &((dx, dz), up) in across.iter().chain(&over) {
                let two = (one.0 + dx, one.1 + dz);
                if self.source.grid.column(two.0, two.1).is_none() {
                    continue;
                }
                for y in 0..self.grid.height - up {
                    let rank =
                        |c: Column, y: i32| self.palette.rank(self.source.grid.get((c.0, y, c.1)));
                    let (low, high) = (rank(one, y), rank(two, y + up));
                    if low.min(high) < SHAPED {
                        continue;
                    }
                    let joined = match up {
                        0 => rank((one.0, two.1), y).max(rank((two.0, one.1), y)) >= DOOR,
                        _ => rank(one, y + up).max(rank(two, y)) >= DOOR,
                    };
                    if joined {
                        continue;
                    }
                    let (from, to) = (self.image_at(one, y), self.image_at(two, y + up));
                    let (da, db) = ((to.0 - from.0).abs(), (to.1 - from.1).abs());
                    let plain = up == 1 && low.min(high) >= GLASS;
                    if da.max(db) < 2 && !(plain && da + db == 2) {
                        continue;
                    }
                    let id = match low >= high || up == 1 {
                        true => self.source.grid.get((one.0, y, one.1)),
                        false => self.source.grid.get((two.0, y, two.1)),
                    };
                    for c in self.between(shear, (one, two), (from, to)) {
                        let (here, above) = ((c.0, y, c.1), (c.0, y + up, c.1));
                        if self.rank(above) < DOOR && self.is_free(here) {
                            self.grid.set(here, id);
                        }
                    }
                }
            }
        }
    }

    /// What joins two side-by-side source cells that both close: the plainer, never a door.
    pub(super) fn fill(&self, one: Column, two: Column, y: i32) -> Option<u16> {
        let [a, b] = [one, two].map(|c| self.source.grid.get((c.0, y, c.1)));
        let (ra, rb) = (self.palette.rank(a), self.palette.rank(b));
        (ra.min(rb) >= DOOR && ra.max(rb) > DOOR).then_some(if ra >= rb { a } else { b })
    }

    /// The columns joining the images of two neighbours, nearest the line between their true places.
    pub(super) fn between(
        &self,
        shear: &Shear,
        (one, two): (Column, Column),
        (from, to): (Column, Column),
    ) -> Vec<Column> {
        let [ox, _, oz] = self.source.origin;
        let low = (f64::from(self.low.0), f64::from(self.low.1));
        let truly = |x: f64, z: f64| {
            let (a, b) = shear.exact(x - f64::from(ox), z - f64::from(oz));
            (a - low.0, b - low.1)
        };
        let sum = |a: i32, b: i32| f64::from(a + b) / 2.0;
        if (to.0 - from.0).abs() == 1 && (to.1 - from.1).abs() == 1 {
            let mid = truly(sum(one.0, two.0), sum(one.1, two.1));
            let off = |c: Column| {
                let (a, b) = (f64::from(c.0) - mid.0, f64::from(c.1) - mid.1);
                a * a + b * b
            };
            let (first, second) = ((from.0, to.1), (to.0, from.1));
            return vec![if off(second) < off(first) - SAME {
                second
            } else {
                first
            }];
        }
        let start = truly(f64::from(one.0), f64::from(one.1));
        let end = truly(f64::from(two.0), f64::from(two.1));
        let along = (end.0 - start.0, end.1 - start.1);
        let long = (along.0 * along.0 + along.1 * along.1).max(1e-9);
        let off = |c: Column| {
            let (a, b) = (f64::from(c.0) - start.0, f64::from(c.1) - start.1);
            let t = ((a * along.0 + b * along.1) / long).clamp(0.0, 1.0);
            let (a, b) = (a - t * along.0, b - t * along.1);
            a * a + b * b
        };
        let (mut at, mut walk) = (from, Vec::new());
        loop {
            let across = (at.0 + (to.0 - at.0).signum(), at.1);
            let down = (at.0, at.1 + (to.1 - at.1).signum());
            at = match (across != at, down != at) {
                (true, true) if off(down) < off(across) - SAME => down,
                (true, _) => across,
                _ => down,
            };
            if at == to {
                return walk;
            }
            walk.push(at);
        }
    }

    /// Takes the walls under a part down to what they stood on and closes the hole round them.
    pub(super) fn close_under_parts(&mut self) {
        let mut lowest: HashMap<Column, (i32, Column)> = HashMap::new();
        for (&from, layers) in &self.parts {
            if let Some(&low) = layers.iter().min_by_key(|l| l.0) {
                lowest.insert(from, low);
            }
        }
        let mut froms: Vec<(Column, i32, Column)> = lowest
            .iter()
            .map(|(&from, &(y, to))| (from, y, to))
            .collect();
        froms.sort_unstable();
        let mut fills: Vec<(Cell, u16)> = Vec::new();
        let mut bared: Vec<(Cell, u16)> = Vec::new();
        for &((x, z), y, to) in &froms {
            let under = self.source.grid.get((x, y - 1, z));
            let closes = |id: u16| self.palette.rank(id) >= SHAPED;
            if y < 1 || !closes(self.source.grid.get((x, y, z))) || !closes(under) {
                continue;
            }
            fills.push(((to.0, y - 1, to.1), under));
        }
        for &((x, z), y, _) in &froms {
            let seen = self.image_of((x, z));
            let covered = self.grid.get((seen.0, y, seen.1)) != AIR;
            if y < 1 || covered || self.kept_plan((seen.0, y, seen.1)) {
                continue;
            }
            // The roof round it: what lies open to the sky on that layer.
            let round = (-5..=5).flat_map(|dx| (-5..=5).map(move |dz| (x + dx, z + dz)));
            let roof = round
                .filter(|&(x, z)| {
                    self.source.grid.get((x, y, z)) == AIR && !self.parts.contains_key(&(x, z))
                })
                .map(|(x, z)| self.source.grid.get((x, y - 1, z)))
                .filter(|&id| self.palette.rank(id) == FULL);
            if let Some(id) = most_common(roof) {
                let cell = (seen.0, y - 1, seen.1);
                if self.is_free(cell) || self.rank(cell) == FULL {
                    bared.push((cell, id));
                }
            }
        }
        for (cell, id) in fills {
            if self.is_free(cell) {
                self.grid.set(cell, id);
            }
        }
        for (cell, id) in bared {
            self.grid.set(cell, id);
        }
    }
}
