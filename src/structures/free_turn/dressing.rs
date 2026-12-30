//! What the steps of a turned wall bare or part, dressed: linings, cornice ends, panes and walls.

use super::{most_common, Cell, Column, Moving, State, AIR, BESIDE, FULL, SIDES};
use crate::landmarks::sturdy_name;
use std::collections::{BTreeMap, HashMap, HashSet};

impl Moving {
    /// Dresses what a step bares; without `linings`, as only tests ask, just backs of windows.
    pub(super) fn dress_steps(&mut self, linings: bool) {
        let is_glassy = |s: &State| {
            let ends = ["_stained_glass", "_pane"];
            ["glass", "iron_bars"].contains(&s.name.as_str())
                || ends.iter().any(|end| s.name.ends_with(end))
        };
        let glassy: Vec<bool> = self.palette.states.iter().map(is_glassy).collect();
        let (w, l) = (self.source.grid.width, self.source.grid.length);
        let all: Vec<Column> = (0..w).flat_map(|x| (0..l).map(move |z| (x, z))).collect();
        let (mut was_open, mut open) = (Vec::new(), Vec::new());
        let mut todo = Vec::new();
        for y in 0..self.grid.height {
            self.source.grid.open_air(y, &mut was_open, &mut todo);
            self.grid.open_air(y, &mut open, &mut todo);
            let old = &self.source.grid;
            let columns: Vec<(Column, Column)> = all
                .iter()
                .map(|&from| (from, self.image_at(from, y)))
                .filter(|&(_, (x, z))| self.grid.get((x, y, z)) != AIR)
                .collect();
            let is_glass = |(x, z): Column| glassy[usize::from(old.get((x, y, z)))];
            // Beyond the box all is open.
            let lines = |(x, z): Column| {
                let inside = (1..w - 1).contains(&x) && (1..l - 1).contains(&z);
                let full = self.palette.rank(old.get((x, y, z))) == FULL;
                inside && full && old.get((x, y + 1, z)) != AIR
            };
            let behind = |(x, z): Column| {
                old.get((x, y, z)) != AIR
                    && !is_glass((x, z))
                    && (BESIDE.iter().any(|(dx, dz)| is_glass((x + dx, z + dz)))
                        || linings && lines((x, z)))
                    && !old.beside(&was_open, x, z)
            };
            let came_from_behind = |c: Column| self.came_to(c, y).is_some_and(behind);
            let mut changed: Vec<(Cell, u16)> = Vec::new();
            for &(from, (x, z)) in &columns {
                let id = self.grid.get((x, y, z));
                // A door beside glass isn't window lining, even if it hasn't moved.
                let carried = id == old.get((from.0, y, from.1));
                if !carried
                    || self.palette.is_door(id)
                    || !self.grid.beside(&open, x, z)
                    || !behind(from)
                {
                    continue;
                }
                let round = (-1..=1).flat_map(|dx| (-1..=1).map(move |dz| (x + dx, z + dz)));
                let faced = round.filter(|&c| {
                    c != (x, z)
                        && self.rank((c.0, y, c.1)) >= FULL
                        && self.grid.beside(&open, c.0, c.1)
                        && !came_from_behind(c)
                });
                if let Some(wall) = most_common(faced.map(|c| self.grid.get((c.0, y, c.1)))) {
                    changed.push(((x, y, z), wall));
                }
            }
            for (cell, id) in changed {
                self.grid.set(cell, id);
            }
            let mut ends: Vec<(Cell, State)> = Vec::new();
            for &(from, (x, z)) in &columns {
                let state = self.palette.state(self.grid.get((x, y, z)));
                let straight = state.get("shape").unwrap_or("straight") == "straight";
                if !state.name.ends_with("_stairs") || !straight {
                    continue;
                }
                let Some(faces) = state.faces().filter(|_| self.grid.beside(&open, x, z)) else {
                    continue;
                };
                let old = &self.source.grid;
                let bared = |side: usize| {
                    let (dx, dz) = SIDES[side % 4].1;
                    let ran = (from.0 + dx, y, from.1 + dz);
                    old.at(ran.0, ran.2).is_some()
                        && old.get(ran) == old.get((from.0, y, from.1))
                        && self.grid.at(x + dx, z + dz).is_some_and(|at| open[at])
                };
                let shape = match (bared(faces + 1), bared(faces + 3)) {
                    (true, false) => "outer_left",
                    (false, true) => "outer_right",
                    _ => continue,
                };
                let mut state = state.clone();
                state.props.insert("shape".to_string(), shape.to_string());
                ends.push(((x, y, z), state));
            }
            for (cell, state) in ends {
                let id = self.palette.id(state);
                self.grid.set(cell, id);
            }
        }
    }

    /// Finds what lost the block it hung on another: one beside it, or a new one at its back.
    pub(super) fn hold_to_walls(&mut self) {
        let hangs = |s: &State| {
            const ENDS: [&str; 3] = ["wall_torch", "_wall_sign", "_wall_banner"];
            s.name == "ladder"
                || ENDS.iter().any(|end| s.name.ends_with(end))
                || s.get("face") == Some("wall")
        };
        let hanging: Vec<bool> = self.palette.states.iter().map(hangs).collect();
        let ways: HashSet<Cell> = self
            .doors()
            .into_iter()
            .flat_map(|door| self.way_in(door))
            .collect();
        let mut changed: Vec<(Cell, State)> = Vec::new();
        for (x, y, z) in self.grid.found(&hanging) {
            let state = self.palette.state(self.grid.get((x, y, z))).clone();
            let Some(faces) = state.faces() else { continue };
            let beside = |side: usize| {
                let (dx, dz) = SIDES[side % 4].1;
                (x + dx, y, z + dz)
            };
            let old = |(a, b): Column| {
                let (dx, dz) = SIDES[(faces + 2) % 4].1;
                (a + dx, b + dz)
            };
            let came = self.came_to((x, z), y).map(old);
            let held_by = came.map_or(AIR, |(a, b)| self.source.grid.get((a, y, b)));
            let kind = |id: u16| self.palette.state(id).name.as_str();
            // As good as what the drawing had there, be it a fence or a stair's back.
            let holds = |side: usize| {
                let id = self.grid.get(beside(side));
                id != AIR && (self.palette.rank(id) == FULL || kind(id) == kind(held_by))
            };
            if self.kept_plan((x, y, z)) || held_by == AIR || holds(faces + 2) {
                continue;
            }
            if let Some(turn) = [1, 3, 2].into_iter().find(|t| holds(faces + t + 2)) {
                let mut state = state;
                let facing = SIDES[(faces + turn) % 4].0.to_string();
                state.props.insert("facing".to_string(), facing);
                changed.push(((x, y, z), state));
                continue;
            }
            // A button is not worth a bump in the wall; a way up or a light is.
            let wall = came.map(|from| self.image_at(from, y));
            let free = |t: usize| {
                let (a, y, b) = beside(faces + t + 2);
                self.is_free((a, y, b)) && !ways.contains(&(a, y, b))
            };
            // The nearest the old wall, or both would hang loose.
            let off = |t: usize| {
                let (a, _, b) = beside(faces + t + 2);
                wall.map_or(0, |w| (w.0 - a).pow(2) + (w.1 - b).pow(2))
            };
            let sides = [0, 1, 3, 2].into_iter().filter(|&t| free(t));
            let turn = sides.min_by_key(|&t| off(t));
            let worth = state.get("face") != Some("wall");
            match turn.filter(|_| worth) {
                Some(turn) => {
                    let mut state = state;
                    let facing = SIDES[(faces + turn) % 4].0.to_string();
                    state.props.insert("facing".to_string(), facing);
                    let block = self.palette.state(held_by).clone();
                    changed.push((beside(faces + turn + 2), block));
                    changed.push(((x, y, z), state));
                }
                None => changed.push(((x, y, z), State::read("minecraft:air"))),
            }
        }
        for (cell, state) in changed {
            let id = self.palette.id(state);
            self.grid.set(cell, id);
        }
    }

    /// Turns standing signs, banners and heads by what the quarter turn left, in sixteenths.
    pub(super) fn turn_signs(&mut self, rest: f64) {
        let by = super::round(rest / 22.5);
        let turns: Vec<bool> = self
            .palette
            .states
            .iter()
            .map(|s| s.get("rotation").is_some_and(|r| r.parse::<i32>().is_ok()))
            .collect();
        for cell in self.grid.found(&turns) {
            if self.kept_plan(cell) {
                continue;
            }
            let mut state = self.palette.state(self.grid.get(cell)).clone();
            let was: i32 = state.get("rotation").map_or(0, |r| r.parse().unwrap_or(0));
            let turned = (was + by).rem_euclid(16).to_string();
            state.props.insert("rotation".to_string(), turned);
            let id = self.palette.id(state);
            self.grid.set(cell, id);
        }
    }

    /// Joins walls, panes, bars and fences anew; a pane beside nothing becomes its glass block.
    pub(super) fn join(&mut self) {
        // Walls, bars and panes join each other, fences only fences.
        let family = |s: &State| match s.name.as_str() {
            name if name.ends_with("_bars") || name.ends_with("_pane") => 1,
            name if name.ends_with("_wall") => 1,
            name if name.ends_with("_fence") => 2,
            _ => 0,
        };
        let families: Vec<u8> = self.palette.states.iter().map(family).collect();
        let is_full = |s: &State| s.name != "air" && sturdy_name(&s.name);
        let full: Vec<bool> = self.palette.states.iter().map(is_full).collect();
        let joining: Vec<bool> = families.iter().map(|&f| f > 0).collect();
        let mut known: HashMap<(u16, [bool; 4]), u16> = HashMap::new();
        let mut joined: Vec<(Cell, u16)> = Vec::new();
        for (x, y, z) in self.grid.found(&joining) {
            let id = self.grid.get((x, y, z));
            let own = usize::from(id);
            let thin = !self.palette.states[own].name.ends_with("_wall") && families[own] == 1;
            let sides = SIDES.map(|(_, (dx, dz))| {
                let other = usize::from(self.grid.get((x + dx, y, z + dz)));
                let gate = !thin && self.palette.states[other].name.ends_with("_fence_gate");
                families[other] == families[own] || gate || full[other]
            });
            let to = match known.get(&(id, sides)) {
                Some(&to) => to,
                None => {
                    let state = joined_state(self.palette.state(id), sides);
                    let to = self.palette.id(state);
                    known.insert((id, sides), to);
                    to
                }
            };
            joined.push(((x, y, z), to));
        }
        for (cell, id) in joined {
            self.grid.set(cell, id);
        }
    }
}

/// `state` joined on `sides`, given as `SIDES` lists them.
fn joined_state(state: &State, sides: [bool; 4]) -> State {
    let name = &state.name;
    if let Some(glass) = name
        .strip_suffix("_pane")
        .filter(|_| !sides.contains(&true))
    {
        return State::read(glass);
    }
    let wall = name.ends_with("_wall");
    let mut props = BTreeMap::from([("waterlogged".to_string(), "false".to_string())]);
    for ((side, _), joins) in SIDES.into_iter().zip(sides) {
        let word = match (wall, joins) {
            (false, true) => "true",
            (false, false) => "false",
            (true, true) if state.get(side) == Some("tall") => "tall",
            (true, true) => "low",
            (true, false) => "none",
        };
        props.insert(side.to_string(), word.to_string());
    }
    if wall {
        let straight = sides[0] == sides[2] && sides[1] == sides[3] && sides[0] != sides[1];
        let post = !straight || state.get("up") == Some("true");
        props.insert("up".to_string(), post.to_string());
    }
    State {
        name: name.clone(),
        props,
        follows: false,
    }
}
