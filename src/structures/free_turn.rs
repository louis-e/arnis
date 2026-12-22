//! A drawing turned by any angle: the nearest quarter turn, then whole columns moved by a
//! three-shear rotation, which gives every column a cell of its own, and the seams closed.

mod parts;
mod slopes;
mod steps;

use super::schematic::rotate_drawing_props;
use crate::landmarks::sturdy_name;
use fastnbt::Value;
use parts::Part;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

/// A drawing's filled cells: x, y, z and the state each holds.
pub(crate) struct Cells {
    pub size: [i32; 3],
    /// The cell it turns about.
    pub origin: [i32; 3],
    /// Block states as `minecraft:name[k=v,..]`, none of them air.
    pub states: Vec<String>,
    pub voxels: Vec<(i16, i16, i16, u16)>,
}

type Cell = (i32, i32, i32);
type Column = (i32, i32);

const AIR: u16 = 0;
/// North, east, south, west: each a quarter turn clockwise from the one before it.
const SIDES: [(&str, Column); 4] = [
    ("north", (0, -1)),
    ("east", (1, 0)),
    ("south", (0, 1)),
    ("west", (-1, 0)),
];
/// The order in which a cell's neighbours are asked.
const BESIDE: [Column; 4] = [(1, 0), (-1, 0), (0, 1), (0, -1)];

// How far a state closes a wall, a floor or a roof.
const DOOR: u8 = 1;
const SHAPED: u8 = 2;
const GLASS: u8 = 3;
const FULL: u8 = 4;

/// Closes nothing: no neighbour is owed to it.
fn loose(name: &str) -> bool {
    const NAMES: [&str; 24] = [
        "light",
        "lantern",
        "soul_lantern",
        "flower_pot",
        "lever",
        "chain",
        "iron_chain",
        "end_rod",
        "lightning_rod",
        "fern",
        "short_grass",
        "tall_grass",
        "large_fern",
        "torch",
        "wall_torch",
        "rail",
        "ladder",
        "vine",
        "grindstone",
        "cauldron",
        "bell",
        "cobweb",
        "snow",
        "scaffolding",
    ];
    const ENDS: [&str; 9] = [
        "_carpet",
        "_pressure_plate",
        "_button",
        "_leaves",
        "_sapling",
        "_torch",
        "_banner",
        "_sign",
        "_candle",
    ];
    NAMES.contains(&name)
        || name.starts_with("potted_")
        || ENDS.iter().any(|end| name.ends_with(end))
}

fn rank_of(name: &str) -> u8 {
    const SHAPES: [&str; 7] = [
        "_stairs",
        "_slab",
        "_pane",
        "_wall",
        "_fence",
        "_trapdoor",
        "_fence_gate",
    ];
    if loose(name) {
        0
    } else if name.ends_with("_door") {
        DOOR
    } else if name == "iron_bars" || SHAPES.iter().any(|end| name.ends_with(end)) {
        SHAPED
    } else if name == "glass" || name.ends_with("_stained_glass") {
        GLASS
    } else {
        FULL
    }
}

#[derive(Clone, PartialEq, Eq, Hash)]
struct State {
    name: String,
    props: BTreeMap<String, String>,
    /// A stair that lies as its slope has it: turned, it is faced anew.
    follows: bool,
}

impl State {
    fn read(state: &str) -> State {
        let (base, props) = state.split_once('[').unwrap_or((state, ""));
        let pairs = props.trim_end_matches(']').split(',');
        State {
            name: base.strip_prefix("minecraft:").unwrap_or(base).to_string(),
            props: pairs
                .filter_map(|kv| kv.split_once('='))
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
            follows: false,
        }
    }

    fn turned(mut self, quarters: u8) -> State {
        let props = self.props.into_iter().map(|(k, v)| (k, Value::String(v)));
        let props = rotate_drawing_props(&Value::Compound(props.collect()), quarters);
        self.props = match props {
            Value::Compound(props) => props
                .into_iter()
                .filter_map(|(k, v)| match v {
                    Value::String(v) => Some((k, v)),
                    _ => None,
                })
                .collect(),
            _ => BTreeMap::new(),
        };
        self
    }

    fn get(&self, key: &str) -> Option<&str> {
        self.props.get(key).map(String::as_str)
    }

    /// The way it faces as a place in `SIDES`.
    fn faces(&self) -> Option<usize> {
        SIDES
            .iter()
            .position(|side| Some(side.0) == self.get("facing"))
    }

    fn is_lower_door(&self) -> bool {
        self.name.ends_with("_door") && self.get("half").unwrap_or("lower") == "lower"
    }
}

impl std::fmt::Display for State {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "minecraft:{}", self.name)?;
        for (i, (k, v)) in self.props.iter().enumerate() {
            write!(f, "{}{k}={v}", if i == 0 { "[" } else { "," })?;
        }
        f.write_str(if self.props.is_empty() { "" } else { "]" })
    }
}

/// Every state of the drawing, air first, each once.
struct Palette {
    states: Vec<State>,
    ranks: Vec<u8>,
    ids: HashMap<State, u16>,
}

impl Palette {
    fn new() -> Palette {
        let air = State::read("air");
        Palette {
            states: vec![air.clone()],
            ranks: vec![0],
            ids: HashMap::from([(air, AIR)]),
        }
    }

    fn id(&mut self, state: State) -> u16 {
        if let Some(&id) = self.ids.get(&state) {
            return id;
        }
        let id = self.states.len() as u16;
        self.ranks.push(rank_of(&state.name));
        self.states.push(state.clone());
        self.ids.insert(state, id);
        id
    }

    fn rank(&self, id: u16) -> u8 {
        self.ranks[usize::from(id)]
    }

    fn state(&self, id: u16) -> &State {
        &self.states[usize::from(id)]
    }

    fn is_door(&self, id: u16) -> bool {
        self.rank(id) == DOOR
    }

    /// Whether the cell may be filled: air, or a light no one sees.
    fn is_free(&self, id: u16) -> bool {
        id == AIR || self.state(id).name == "light"
    }

    /// The side a door opens to; without one named, north.
    fn door_side(&self, id: u16) -> Column {
        SIDES[self.state(id).faces().unwrap_or(0)].1
    }
}

/// Cells by column, only the columns that hold something kept.
struct Grid {
    width: i32,
    height: i32,
    length: i32,
    columns: Vec<u32>,
    cells: Vec<u16>,
}

const EMPTY: u32 = u32::MAX;

impl Grid {
    fn new(width: i32, height: i32, length: i32) -> Grid {
        Grid {
            width,
            height,
            length,
            columns: vec![EMPTY; (width * length) as usize],
            cells: Vec::new(),
        }
    }

    /// Where the column lies in a table of all columns.
    fn at(&self, x: i32, z: i32) -> Option<usize> {
        let inside = (0..self.width).contains(&x) && (0..self.length).contains(&z);
        inside.then(|| (x + z * self.width) as usize)
    }

    fn column(&self, x: i32, z: i32) -> Option<&[u16]> {
        let start = self.columns[self.at(x, z)?];
        let start = (start != EMPTY).then_some(start as usize)?;
        Some(&self.cells[start..start + self.height as usize])
    }

    fn get(&self, (x, y, z): Cell) -> u16 {
        let inside = (0..self.height).contains(&y);
        let column = self.column(x, z).filter(|_| inside);
        column.map_or(AIR, |c| c[y as usize])
    }

    fn set(&mut self, (x, y, z): Cell, id: u16) {
        let Some(at) = self.at(x, z).filter(|_| (0..self.height).contains(&y)) else {
            return;
        };
        if self.columns[at] == EMPTY {
            self.columns[at] = self.cells.len() as u32;
            self.cells
                .resize(self.cells.len() + self.height as usize, AIR);
        }
        self.cells[self.columns[at] as usize + y as usize] = id;
    }

    /// The columns that hold something, along x and then z.
    fn drawn(&self) -> impl Iterator<Item = Column> + '_ {
        let all = (0..self.width).flat_map(|x| (0..self.length).map(move |z| (x, z)));
        all.filter(|&(x, z)| self.column(x, z).is_some())
    }

    /// The cells a state of which `wanted` holds is in, along x, then y, then z.
    fn found(&self, wanted: &[bool]) -> Vec<Cell> {
        let mut found: Vec<Cell> = self
            .drawn()
            .flat_map(|(x, z)| {
                let column = self.column(x, z).unwrap_or_default();
                let hits = (0..).zip(column).filter(|c| wanted[usize::from(*c.1)]);
                hits.map(move |(y, _)| (x, y, z))
            })
            .collect();
        found.sort_unstable();
        found
    }

    /// Per column of layer `y`, whether it is air joined to the open air round the box.
    fn open_air(&self, y: i32, open: &mut Vec<bool>, todo: &mut Vec<Column>) {
        open.clear();
        open.resize(self.columns.len(), false);
        let (w, l) = (self.width, self.length);
        todo.extend((0..w).flat_map(|x| [(x, 0), (x, l - 1)]));
        todo.extend((0..l).flat_map(|z| [(0, z), (w - 1, z)]));
        while let Some((x, z)) = todo.pop() {
            let Some(at) = self.at(x, z) else { continue };
            if open[at] || self.get((x, y, z)) != AIR {
                continue;
            }
            open[at] = true;
            todo.extend(BESIDE.map(|(dx, dz)| (x + dx, z + dz)));
        }
    }

    fn beside(&self, of: &[bool], x: i32, z: i32) -> bool {
        let is = |(dx, dz): &Column| self.at(x + dx, z + dz).is_some_and(|at| of[at]);
        BESIDE.iter().any(is)
    }

    /// Cells joined to nothing that reaches the layer `ground` or lies under it.
    fn hanging(&self, ground: i32) -> Vec<Cell> {
        let place = |x: i32, y: i32, z: i32| {
            let start = self.columns[self.at(x, z)?];
            let inside = start != EMPTY && (0..self.height).contains(&y);
            inside.then(|| start as usize + y as usize)
        };
        let mut held = vec![false; self.cells.len()];
        let mut todo: Vec<Cell> = Vec::new();
        for (x, z) in self.drawn() {
            todo.extend((0..=ground).map(|y| (x, y, z)));
        }
        while let Some((x, y, z)) = todo.pop() {
            let Some(i) = place(x, y, z).filter(|&i| !held[i] && self.cells[i] != AIR) else {
                continue;
            };
            held[i] = true;
            for near in 0..27 {
                let next = (x + near % 3 - 1, y + near / 3 % 3 - 1, z + near / 9 - 1);
                if place(next.0, next.1, next.2).is_some_and(|i| !held[i]) {
                    todo.push(next);
                }
            }
        }
        let cells = self
            .drawn()
            .flat_map(|(x, z)| (0..self.height).map(move |y| (x, y, z)));
        cells
            .filter(|&(x, y, z)| place(x, y, z).is_some_and(|i| self.cells[i] != AIR && !held[i]))
            .collect()
    }
}

/// Offsets from the origin turned clockwise by at most 45 degrees.
struct Shear {
    sin: f64,
    cos: f64,
    slant: f64,
}

fn round(v: f64) -> i32 {
    (v + 0.5).floor() as i32
}

impl Shear {
    fn new(degrees: f64) -> Shear {
        let angle = degrees.to_radians();
        Shear {
            sin: angle.sin(),
            cos: angle.cos(),
            slant: -(angle / 2.0).tan(),
        }
    }

    /// Three shears, each rounded, so no two columns meet.
    #[cfg(test)]
    fn cell(&self, (a, b): Column) -> Column {
        let a = a + round(self.slant * f64::from(b));
        let b = b + round(self.sin * f64::from(a));
        (a + round(self.slant * f64::from(b)), b)
    }

    fn exact(&self, a: f64, b: f64) -> (f64, f64) {
        (a * self.cos - b * self.sin, a * self.sin + b * self.cos)
    }
}

/// Quarter turns clockwise nearest to `degrees`, and what is left of it, at most 45 degrees.
fn split(degrees: f64) -> (u8, f64) {
    let quarters = (degrees / 90.0).round_ties_even();
    (quarters.rem_euclid(4.0) as u8, degrees - 90.0 * quarters)
}

/// Drawings that touch, as one: each with where its origin lies from the first one's.
pub(crate) struct Together {
    pub members: Vec<(Cells, Column)>,
    /// The member asked for.
    pub which: usize,
}

/// The member asked for of drawings turned as one clockwise by `degrees` about the first one's
/// origin, so that what stood side by side still does. Its origin is the first one's.
pub(crate) fn turned_together(group: Together, degrees: f64) -> Cells {
    let (cells, owners) = group.merged();
    dressed(cells, degrees, Some((owners, group.which as u8)))
}

/// `cells` turned clockwise by `degrees` about their origin, and dressed to look drawn so.
pub(crate) fn turned(cells: Cells, degrees: f64) -> Cells {
    dressed(cells, degrees, None)
}

/// Per column of the merged drawing the member that draws it.
type Owners = HashMap<Column, u8>;

impl Together {
    /// One drawing of all, their ground layers level, and whose each column is. Where two draw
    /// a cell the first has it.
    fn merged(&self) -> (Cells, Owners) {
        let (mut low, mut high) = ([i32::MAX; 3], [i32::MIN; 3]);
        let base = |(cells, at): &(Cells, Column)| {
            let [ox, oy, oz] = cells.origin;
            [at.0 - ox, -oy, at.1 - oz]
        };
        for member in &self.members {
            let from = base(member);
            for i in 0..3 {
                low[i] = low[i].min(from[i]);
                high[i] = high[i].max(from[i] + member.0.size[i]);
            }
        }
        let (mut states, mut slots) = (Vec::new(), HashMap::new());
        let mut taken: HashSet<(i16, i16, i16)> = HashSet::new();
        let (mut voxels, mut owners) = (Vec::new(), Owners::new());
        for (i, member) in self.members.iter().enumerate() {
            let from = base(member);
            let [dx, dy, dz] = [0, 1, 2].map(|k| (from[k] - low[k]) as i16);
            let ids: Vec<u16> = member
                .0
                .states
                .iter()
                .map(|state| {
                    *slots.entry(state.clone()).or_insert_with(|| {
                        states.push(state.clone());
                        (states.len() - 1) as u16
                    })
                })
                .collect();
            for &(x, y, z, state) in &member.0.voxels {
                let at = (x + dx, y + dy, z + dz);
                if taken.insert(at) {
                    voxels.push((at.0, at.1, at.2, ids[usize::from(state)]));
                    owners.entry((at.0.into(), at.2.into())).or_insert(i as u8);
                }
            }
        }
        let cells = Cells {
            size: [0, 1, 2].map(|i| high[i] - low[i]),
            origin: low.map(|v| -v),
            states,
            voxels,
        };
        (cells, owners)
    }
}

fn dressed(cells: Cells, degrees: f64, whose: Option<(Owners, u8)>) -> Cells {
    let box_size = cells.size;
    let (mut source, mut palette, shear) = quartered_and_rest(cells, degrees);
    slopes::mark(&mut source.grid, &mut palette);
    let turn = quarter_of(box_size, split(degrees).0);
    let whose = whose.map(|(owners, which)| {
        let owners = owners.into_iter().map(|((x, z), i)| (turn(x, z), i));
        (owners.collect::<Owners>(), which)
    });
    let rest = split(degrees).1;
    // Each of several drawings has a plan of its own, all about the one origin.
    let image = match &whose {
        None => steps::plan(&source, rest, &palette),
        Some((owners, _)) => {
            let members: BTreeSet<u8> = owners.values().copied().collect();
            let mut image: Vec<Column> = Vec::new();
            for member in members {
                let own = |c: &Column| owners.get(c) == Some(&member);
                let planned = steps::plan(&source.only(own), rest, &palette);
                if image.is_empty() {
                    image = planned;
                    continue;
                }
                for (i, to) in planned.into_iter().enumerate() {
                    let w = source.grid.width;
                    if own(&(i as i32 % w, i as i32 / w)) {
                        image[i] = to;
                    }
                }
            }
            image
        }
    };
    let width = source.grid.width;
    let [ox, _, oz] = source.origin;
    let place = |(x, z): Column| {
        let (a, b) = image[(x + z * width) as usize];
        (a + ox, b + oz)
    };
    let parts = parts::round_parts(&source.grid, place);
    let mut moving = Moving::new(source, image, parts, palette);
    moving.seal(&shear);
    moving.seal_edges(&shear);
    moving.close_under_parts();
    moving.pair_doors();
    moving.step_doors_out();
    moving.clear_ways_in();
    moving.open_doors(true);
    moving.lay_slopes(&shear);
    moving.dress_steps(true);
    moving.face_slopes(shear.sin, shear.cos);
    // What one door had closed beside it may stand before the next.
    moving.open_doors(false);
    moving.join();
    let whose = whose.map(|(owners, which)| (moving.shared_out(&owners), which));
    moving.cropped(whose)
}

/// The bare move: whole columns by three rounded shears, sealed, its states joined.
#[cfg(test)]
pub(crate) fn moved(cells: Cells, degrees: f64) -> Cells {
    let (source, palette, shear) = quartered_and_rest(cells, degrees);
    let [ox, _, oz] = source.origin;
    let (w, l) = (source.grid.width, source.grid.length);
    let all = (0..l).flat_map(|z| (0..w).map(move |x| (x, z)));
    let image = all.map(|(x, z)| shear.cell((x - ox, z - oz))).collect();
    let mut moving = Moving::new(source, image, Vec::new(), palette);
    moving.seal(&shear);
    moving.pair_doors();
    moving.step_doors_out();
    moving.clear_ways_in();
    moving.dress_steps(false);
    moving.join();
    moving.cropped(None)
}

/// The drawing after its nearest quarter turn, and the shear that is left to do.
fn quartered_and_rest(cells: Cells, degrees: f64) -> (Source, Palette, Shear) {
    let (quarters, rest) = split(degrees);
    let mut palette = Palette::new();
    let ids: Vec<u16> = cells
        .states
        .iter()
        .map(|s| palette.id(State::read(s).turned(quarters)))
        .collect();
    (quartered(&cells, &ids, quarters), palette, Shear::new(rest))
}

struct Source {
    grid: Grid,
    origin: [i32; 3],
}

impl Source {
    /// The same box with only the columns `own` holds of.
    fn only(&self, own: impl Fn(&Column) -> bool) -> Source {
        let mut grid = Grid::new(self.grid.width, self.grid.height, self.grid.length);
        for (x, z) in self.grid.drawn().filter(own) {
            if let (Some(at), Some(column)) = (grid.at(x, z), self.grid.column(x, z)) {
                grid.columns[at] = grid.cells.len() as u32;
                grid.cells.extend_from_slice(column);
            }
        }
        Source {
            grid,
            origin: self.origin,
        }
    }
}

/// Where a quarter turn takes a column of a box of `size`.
fn quarter_of([w, _, l]: [i32; 3], quarters: u8) -> impl Fn(i32, i32) -> Column {
    move |x, z| match quarters {
        0 => (x, z),
        1 => (l - 1 - z, x),
        2 => (w - 1 - x, l - 1 - z),
        _ => (z, w - 1 - x),
    }
}

fn quartered(cells: &Cells, ids: &[u16], quarters: u8) -> Source {
    let [w, h, l] = cells.size;
    let turn = quarter_of(cells.size, quarters);
    let (width, length) = if quarters.is_multiple_of(2) {
        (w, l)
    } else {
        (l, w)
    };
    let mut grid = Grid::new(width, h, length);
    for &(x, y, z, state) in &cells.voxels {
        let (x, z) = turn(x.into(), z.into());
        grid.set((x, y.into(), z), ids[usize::from(state)]);
    }
    let [ox, oy, oz] = cells.origin;
    let (ox, oz) = turn(ox, oz);
    Source {
        grid,
        origin: [ox, oy, oz],
    }
}

/// A drawing between its quarter turn and its place in the turned world.
struct Moving {
    source: Source,
    grid: Grid,
    /// The offset from the origin at the grid's first column.
    low: Column,
    /// Per column of the source, the column of the grid it went to.
    image: Vec<Column>,
    /// Per column of the grid, the column of the source it came from.
    came: Vec<Option<Column>>,
    /// Per column of the source, the layers of it that moved with a part, and where to.
    parts: HashMap<Column, Vec<(i32, Column)>>,
    /// Per cell a part takes in the grid, the column of the source it came from.
    part_came: HashMap<Cell, Column>,
    palette: Palette,
}

/// The state most often in `found`, the first of several.
fn most_common(found: impl Iterator<Item = u16>) -> Option<u16> {
    let mut counts: Vec<(u16, usize)> = Vec::new();
    for id in found {
        match counts.iter_mut().find(|c| c.0 == id) {
            Some(count) => count.1 += 1,
            None => counts.push((id, 1)),
        }
    }
    let most = counts.iter().map(|c| c.1).max()?;
    counts.iter().find(|c| c.1 == most).map(|c| c.0)
}

impl Moving {
    fn new(source: Source, mut image: Vec<Column>, parts: Vec<Part>, palette: Palette) -> Moving {
        let (w, height) = (source.grid.width, source.grid.height);
        let [ox, _, oz] = source.origin;
        let part_cells = || {
            parts.iter().flat_map(|part| {
                let by = (part.by.0 - ox, part.by.1 - oz);
                let layers = part.layers.iter();
                layers.flat_map(move |(y, columns)| {
                    let to = move |c: &Column| (*y, *c, (c.0 + by.0, c.1 + by.1));
                    columns.iter().map(to)
                })
            })
        };
        let (mut low, mut high) = (image[0], image[0]);
        for (a, b) in image.iter().copied().chain(part_cells().map(|c| c.2)) {
            low = (low.0.min(a), low.1.min(b));
            high = (high.0.max(a), high.1.max(b));
        }
        // Two columns of air all round, for what the doors move.
        low = (low.0 - 2, low.1 - 2);
        let mut grid = Grid::new(high.0 - low.0 + 3, height, high.1 - low.1 + 3);
        let mut came = vec![None; grid.columns.len()];
        for (i, to) in image.iter_mut().enumerate() {
            *to = (to.0 - low.0, to.1 - low.1);
            let from = (i as i32 % w, i as i32 / w);
            let Some(at) = grid.at(to.0, to.1) else {
                continue;
            };
            let Some(column) = source.grid.column(from.0, from.1) else {
                came[at] = came[at].or(Some(from));
                continue;
            };
            if grid.columns[at] == EMPTY {
                came[at] = Some(from);
                grid.columns[at] = grid.cells.len() as u32;
                grid.cells.extend_from_slice(column);
                continue;
            }
            // Two drawings that touch can meet in a column: the later fills what the first leaves.
            for (y, &id) in (0..).zip(column) {
                if grid.get((to.0, y, to.1)) == AIR {
                    grid.set((to.0, y, to.1), id);
                }
            }
        }
        let mut placed: HashMap<Column, Vec<(i32, Column)>> = HashMap::new();
        let mut part_came = HashMap::new();
        for (y, from, _) in part_cells() {
            let to = image[(from.0 + from.1 * w) as usize];
            if grid.column(to.0, to.1).is_some() {
                grid.set((to.0, y, to.1), AIR);
            }
        }
        for (y, from, to) in part_cells() {
            let to = (to.0 - low.0, to.1 - low.1);
            let id = source.grid.get((from.0, y, from.1));
            if id != AIR || grid.column(to.0, to.1).is_some() {
                grid.set((to.0, y, to.1), id);
            }
            placed.entry(from).or_default().push((y, to));
            part_came.insert((to.0, y, to.1), from);
        }
        Moving {
            source,
            grid,
            low,
            image,
            came,
            parts: placed,
            part_came,
            palette,
        }
    }

    /// Whether the cell moved with a part that keeps its plan.
    fn kept_plan(&self, cell: Cell) -> bool {
        self.part_came.contains_key(&cell)
    }

    /// Where layer `y` of a source column went.
    fn image_at(&self, from: Column, y: i32) -> Column {
        let part = self.parts.get(&from);
        let there = part.and_then(|layers| layers.iter().find(|l| l.0 == y));
        there.map_or_else(|| self.image_of(from), |l| l.1)
    }

    /// The source column whose layer `y` went to `to`.
    fn came_to(&self, to: Column, y: i32) -> Option<Column> {
        let part = self.part_came.get(&(to.0, y, to.1)).copied();
        part.or_else(|| {
            let from = self.came[self.grid.at(to.0, to.1)?]?;
            (self.image_at(from, y) == to).then_some(from)
        })
    }

    fn rank(&self, cell: Cell) -> u8 {
        self.palette.rank(self.grid.get(cell))
    }

    fn is_door(&self, cell: Cell) -> bool {
        self.palette.is_door(self.grid.get(cell))
    }

    fn is_free(&self, cell: Cell) -> bool {
        self.palette.is_free(self.grid.get(cell))
    }

    fn image_of(&self, (x, z): Column) -> Column {
        self.image[(x + z * self.source.grid.width) as usize]
    }

    /// Fills between side-by-side cells that closed a wall, a floor or a roof and whose
    /// columns no longer share a side, never in the way into a door.
    fn seal(&mut self, shear: &Shear) {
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

    /// Closes the seams between blocks that met only along an edge in the drawing, across a
    /// corner or one a layer over the other, where the turn has pulled them apart.
    fn seal_edges(&mut self, shear: &Shear) {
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
    fn fill(&self, one: Column, two: Column, y: i32) -> Option<u16> {
        let [a, b] = [one, two].map(|c| self.source.grid.get((c.0, y, c.1)));
        let (ra, rb) = (self.palette.rank(a), self.palette.rank(b));
        (ra.min(rb) >= DOOR && ra.max(rb) > DOOR).then_some(if ra >= rb { a } else { b })
    }

    /// The columns that join the images of two side-by-side source columns, nearest the line
    /// between where the two truly lie.
    fn between(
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
            return vec![if off(second) < off(first) {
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
                (true, true) if off(down) < off(across) => down,
                (true, _) => across,
                _ => down,
            };
            if at == to {
                return walk;
            }
            walk.push(at);
        }
    }

    /// The lower halves of the doors.
    fn doors(&self) -> Vec<Cell> {
        let lower: Vec<bool> = self
            .palette
            .states
            .iter()
            .map(State::is_lower_door)
            .collect();
        self.grid.found(&lower)
    }

    /// The two cells straight before a door.
    fn way_in(&self, door: Cell) -> impl Iterator<Item = Cell> {
        let (x, y, z) = door;
        let (dx, dz) = self.palette.door_side(self.grid.get(door));
        let height = self.grid.height;
        [y, y + 1]
            .into_iter()
            .filter(move |&y| y < height)
            .map(move |y| (x + dx, y, z + dz))
    }

    fn is_barred(&self, door: Cell) -> bool {
        self.way_in(door).any(|c| self.rank(c) >= SHAPED)
    }

    /// Puts the leaves of a double door that came apart side by side again.
    fn pair_doors(&mut self) {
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
    fn step_doors_out(&mut self) {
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
    fn clear_ways_in(&mut self) {
        for door in self.doors() {
            let steps: Vec<Cell> = self
                .way_in(door)
                .filter(|&c| self.rank(c) >= SHAPED)
                .collect();
            self.clear_way(door, &steps);
        }
    }

    /// Leaves no door barred on either side: what still stands there goes, and with `closing`
    /// the wall is closed beside the door, where the step met it.
    fn open_doors(&mut self, closing: bool) {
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
    fn clear_way(&mut self, door: Cell, steps: &[Cell]) {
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
    fn still_joined(&self, (x, y, z): Cell) -> bool {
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

    /// Where a step bares what the drawing hid: a window's back becomes the wall round it, and
    /// a run of stairs that ends there turns its corner. With `linings` whatever lay hidden
    /// behind the outer blocks goes the way of the window's back, and stairs on a slope wait.
    fn dress_steps(&mut self, linings: bool) {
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
                // Only what still stands where it was carried to: a door may have moved in.
                let carried = id == old.get((from.0, y, from.1));
                if !carried || !self.grid.beside(&open, x, z) || !behind(from) {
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

    /// Closes the seam under a part: its walls go down to what they stood on, and what opens
    /// beside it over the hole it covered is closed with the blocks round that hole.
    fn close_under_parts(&mut self) {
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

    /// Joins walls, panes, bars and fences to what stands beside them now; a pane beside
    /// nothing becomes its glass block.
    fn join(&mut self) {
        // Walls, bars and panes join each other, fences only fences.
        let family = |s: &State| match s.name.as_str() {
            "iron_bars" => 1,
            name if name.ends_with("_pane") || name.ends_with("_wall") => 1,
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

    /// Per column of the grid whose it is: whose most of its cells came from, and for what was
    /// filled in, whose stands beside it.
    fn shared_out(&self, owners: &Owners) -> Owners {
        let mut out = Owners::new();
        let mut left = Vec::new();
        for (x, z) in self.grid.drawn() {
            let layers = (0..self.grid.height).filter(|&y| self.grid.get((x, y, z)) != AIR);
            let whose = layers
                .filter_map(|y| owners.get(&self.came_to((x, z), y)?))
                .map(|&i| u16::from(i));
            match most_common(whose) {
                Some(i) => {
                    out.insert((x, z), i as u8);
                }
                None => left.push((x, z)),
            }
        }
        for (x, z) in left {
            let near = |r: i32| {
                let round = (-r..=r).flat_map(move |dx| (-r..=r).map(move |dz| (x + dx, z + dz)));
                most_common(round.filter_map(|c| out.get(&c)).map(|&i| u16::from(i)))
            };
            if let Some(i) = (1..=3).find_map(near) {
                out.insert((x, z), i as u8);
            }
        }
        out
    }

    /// The box drawn in, its origin inside it. What only a corner held and the turn let go is
    /// left out, unless the drawing had loose cells of its own.
    fn cropped(mut self, whose: Option<(Owners, u8)>) -> Cells {
        let ground = self.source.origin[1];
        let origin = (-self.low.0, -self.low.1);
        let own = |c: &Column| {
            let is = |(owners, which): &(Owners, u8)| owners.get(c) == Some(which);
            whose.as_ref().is_none_or(is)
        };
        // One of several may lie apart from the origin it shares.
        let mut ends = whose.is_none().then_some((origin, origin));
        for (x, z) in self.grid.drawn().filter(own) {
            let column = self.grid.column(x, z).unwrap_or_default();
            if column.iter().any(|&id| id != AIR) {
                let (low, high) = ends.unwrap_or(((x, z), (x, z)));
                ends = Some(((low.0.min(x), low.1.min(z)), (high.0.max(x), high.1.max(z))));
            }
        }
        let (low, high) = ends.unwrap_or((origin, origin));
        if self.source.grid.hanging(ground).is_empty() {
            for cell in self.grid.hanging(ground) {
                self.grid.set(cell, AIR);
            }
        }
        drop(self.source);
        let mut slots: HashMap<u16, u16> = HashMap::new();
        let (mut states, mut voxels) = (Vec::new(), Vec::new());
        for (x, z) in self.grid.drawn().filter(own) {
            let column = self.grid.column(x, z).unwrap_or_default();
            for (y, &id) in (0i16..).zip(column).filter(|c| *c.1 != AIR) {
                let slot = *slots.entry(id).or_insert_with(|| {
                    states.push(self.palette.state(id).to_string());
                    (states.len() - 1) as u16
                });
                voxels.push(((x - low.0) as i16, y, (z - low.1) as i16, slot));
            }
        }
        Cells {
            size: [high.0 - low.0 + 1, self.grid.height, high.1 - low.1 + 1],
            origin: [origin.0 - low.0, ground, origin.1 - low.1],
            states,
            voxels,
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

#[cfg(test)]
mod tests;
