//! Doors after the turn: leaves side by side and the way free on both sides.

use super::{most_common, Cell, Column, Moving, State, AIR, BESIDE, DOOR, GLASS, SHAPED};
use std::collections::HashSet;

impl Moving {
    /// The lower halves of the doors.
    pub(super) fn doors(&self) -> Vec<Cell> {
        let lower: Vec<bool> = self
            .palette
            .states
            .iter()
            .map(State::is_lower_door)
            .collect();
        self.grid.found(&lower)
    }

    /// The two cells straight before a door.
    pub(super) fn way_in(&self, door: Cell) -> impl Iterator<Item = Cell> {
        let (x, y, z) = door;
        let (dx, dz) = self.palette.door_side(self.grid.get(door));
        let height = self.grid.height;
        [y, y + 1]
            .into_iter()
            .filter(move |&y| y < height)
            .map(move |y| (x + dx, y, z + dz))
    }

    pub(super) fn is_barred(&self, door: Cell) -> bool {
        self.way_in(door).any(|c| self.rank(c) >= SHAPED)
    }

    /// Puts the leaves of a double door that came apart side by side again.
    pub(super) fn pair_doors(&mut self) {
        let lower: Vec<bool> = self
            .palette
            .states
            .iter()
            .map(State::is_lower_door)
            .collect();
        let mut second_leaves: HashSet<Cell> = HashSet::new();
        for leaf in self.source.grid.found(&lower) {
            let (x, y, z) = leaf;
            let across = self.palette.door_side(self.source.grid.get(leaf)).0 == 0;
            let side = if across { (1, 0) } else { (0, 1) };
            let other = (x + side.0, z + side.1);
            let second = (other.0, y, other.1);
            let is_leaf = |c: Cell| self.palette.is_door(self.source.grid.get(c));
            if !is_leaf(second) || second_leaves.contains(&leaf) {
                continue;
            }
            second_leaves.insert(second);
            let (one, two) = (self.image_at((x, z), y), self.image_at(other, y));
            let want = (one.0 + side.0, one.1 + side.1);
            let layers: Vec<i32> = (0..self.grid.height)
                .filter(|&y| is_leaf((other.0, y, other.1)))
                .collect();
            if two == want || layers.iter().any(|&y| self.is_door((want.0, y, want.1))) {
                continue;
            }
            for y in layers {
                let beside = BESIDE.map(|(dx, dz)| self.grid.get((two.0 + dx, y, two.1 + dz)));
                let plain = beside
                    .into_iter()
                    .filter(|&id| self.palette.rank(id) >= GLASS);
                let wall = most_common(plain).unwrap_or(AIR);
                let leaf = self.source.grid.get((other.0, y, other.1));
                self.grid.set((want.0, y, want.1), leaf);
                self.grid.set((two.0, y, two.1), wall);
            }
        }
    }

    /// A door whose way in the next step of its wall takes changes places with that step.
    pub(super) fn step_doors_out(&mut self) {
        let doors = self.doors();
        let known: HashSet<Cell> = doors.iter().copied().collect();
        let barred: Vec<Cell> = doors.into_iter().filter(|&d| self.is_barred(d)).collect();
        let mut done: HashSet<Cell> = HashSet::new();
        for door in barred {
            if done.contains(&door) {
                continue;
            }
            let (x, y, z) = door;
            let facing = |m: &Moving, c: Cell| m.palette.door_side(m.grid.get(c));
            let (dx, dz) = facing(self, door);
            let side = if dx == 0 { (1, 0) } else { (0, 1) };
            let beside = [(x + side.0, y, z + side.1), (x - side.0, y, z - side.1)];
            let mut leaves = vec![door];
            leaves.extend(
                beside
                    .into_iter()
                    .filter(|c| known.contains(c) && facing(self, *c) == (dx, dz)),
            );
            let halves = |m: &Moving, (x, y, z): Cell| -> Vec<Cell> {
                let both = [(x, y, z), (x, y + 1, z)];
                both.into_iter().filter(|&c| m.is_door(c)).collect()
            };
            // Swapped with open ground a leaf would leave a hole.
            let steps_out = leaves.iter().all(|&leaf| {
                halves(self, leaf).into_iter().all(|(x, y, z)| {
                    self.rank((x + dx, y, z + dz)) >= SHAPED
                        && self.rank((x + 2 * dx, y, z + 2 * dz)) < SHAPED
                })
            });
            if !steps_out {
                continue;
            }
            for leaf in leaves {
                for (x, y, z) in halves(self, leaf) {
                    let (here, before) = ((x, y, z), (x + dx, y, z + dz));
                    let (door, step) = (self.grid.get(here), self.grid.get(before));
                    self.grid.set(here, step);
                    self.grid.set(before, door);
                }
                done.insert(leaf);
            }
        }
    }

    /// A step still before a door goes, and the wall is closed beside the door instead.
    pub(super) fn clear_ways_in(&mut self) {
        for door in self.doors() {
            let steps: Vec<Cell> = self
                .way_in(door)
                .filter(|&c| self.rank(c) >= SHAPED)
                .collect();
            self.clear_way(door, &steps);
        }
    }

    /// Clears what still bars a door; with `closing` the wall beside it is closed again.
    pub(super) fn open_doors(&mut self, closing: bool) {
        for door in self.doors() {
            let (x, y, z) = door;
            let (dx, dz) = self.palette.door_side(self.grid.get(door));
            for way in [1, -1] {
                for y in [y, y + 1] {
                    let step = (x + way * dx, y, z + way * dz);
                    let id = self.grid.get(step);
                    if self.palette.rank(id) < SHAPED {
                        continue;
                    }
                    self.grid.set(step, AIR);
                    for side in [1, -1] {
                        let beside = (x + side * dz, y, z + side * dx);
                        if closing && self.is_free(beside) {
                            self.grid.set(beside, id);
                        }
                    }
                }
            }
        }
    }

    /// Takes `steps` from a door's way if the wall stays closed without them.
    pub(super) fn clear_way(&mut self, door: Cell, steps: &[Cell]) {
        if steps.is_empty() {
            return;
        }
        let (x, _, z) = door;
        let across = self.palette.door_side(self.grid.get(door)).0 == 0;
        let sides = if across {
            [(1, 0), (-1, 0)]
        } else {
            [(0, 1), (0, -1)]
        };
        let mut plan: Vec<(Cell, u16)> = Vec::new();
        for &step in steps {
            for (dx, dz) in sides {
                let beside = (x + dx, step.1, z + dz);
                let joins = self.rank((step.0 + dx, step.1, step.2 + dz)) >= DOOR;
                if joins && self.rank(beside) < DOOR {
                    plan.push((beside, self.grid.get(step)));
                }
            }
            plan.push((step, AIR));
        }
        if plan.iter().any(|&(c, id)| id != AIR && !self.is_free(c)) {
            return;
        }
        let before: Vec<(Cell, u16)> = plan.iter().map(|p| (p.0, self.grid.get(p.0))).collect();
        for &(cell, id) in &plan {
            self.grid.set(cell, id);
        }
        if !steps.iter().all(|&step| self.still_joined(step)) {
            for (cell, id) in before {
                self.grid.set(cell, id);
            }
        }
    }

    /// Whether what closed beside a cell taken away is joined within two cells of it.
    pub(super) fn still_joined(&self, (x, y, z): Cell) -> bool {
        let closes = |(dx, dz): Column| {
            dx.abs().max(dz.abs()) <= 2
                && (dx, dz) != (0, 0)
                && self.rank((x + dx, y, z + dz)) >= DOOR
        };
        let mut beside = BESIDE.into_iter().filter(|&c| closes(c));
        let Some(first) = beside.next() else {
            return true;
        };
        let (mut seen, mut todo) = (HashSet::from([first]), vec![first]);
        while let Some((a, b)) = todo.pop() {
            for next in BESIDE.map(|(dx, dz)| (a + dx, b + dz)) {
                if closes(next) && seen.insert(next) {
                    todo.push(next);
                }
            }
        }
        beside.all(|c| seen.contains(&c))
    }
}
