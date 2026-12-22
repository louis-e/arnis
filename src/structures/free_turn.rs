//! A drawing turned by any angle: a quarter turn, then three shears of whole columns, sealed.

mod doors;
mod dressing;
mod parts;
mod seams;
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
    /// What it shares with a drawing turned with it, for where that one is not placed.
    pub shared: Vec<(i16, i16, i16, u16)>,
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

fn rank_of(name: &str) -> u8 {
    const SHAPES: [&str; 8] = [
        "_stairs",
        "_slab",
        "_pane",
        "_wall",
        "_fence",
        "_trapdoor",
        "_fence_gate",
        "_bars",
    ];
    // Whole cubes, though no fence joins them.
    const CUBES: [&str; 4] = ["pumpkin", "carved_pumpkin", "jack_o_lantern", "melon"];
    if name.ends_with("_door") {
        DOOR
    } else if name == "water" || SHAPES.iter().any(|end| name.ends_with(end)) {
        SHAPED
    } else if name == "glass" || name.ends_with("_stained_glass") {
        GLASS
    } else if sturdy_name(name) || CUBES.contains(&name) || name.ends_with("shulker_box") {
        FULL
    } else {
        0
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
        // Marked when noted, so no cell waits twice.
        let mut hold = |(x, y, z): Cell, todo: &mut Vec<Cell>| {
            if let Some(i) = place(x, y, z).filter(|&i| !held[i] && self.cells[i] != AIR) {
                held[i] = true;
                todo.push((x, y, z));
            }
        };
        for (x, z) in self.drawn() {
            (0..=ground).for_each(|y| hold((x, y, z), &mut todo));
        }
        while let Some((x, y, z)) = todo.pop() {
            for near in 0..27 {
                let next = (x + near % 3 - 1, y + near / 3 % 3 - 1, z + near / 9 - 1);
                hold(next, &mut todo);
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

/// Less than this apart two values are one: a sine's last digit differs between machines.
const SAME: f64 = 1e-9;

/// To the nearest whole, a half and what only noise keeps from one going up.
fn round(v: f64) -> i32 {
    (v + 0.5 + SAME).floor() as i32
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

/// Drawings that touch turned as one about the first's origin, each given with its offset from it.
pub(crate) fn turned_together(members: Vec<(Cells, Column)>, degrees: f64) -> Vec<Cells> {
    let plans = members
        .iter()
        .map(|(cells, at)| Plan::new(cells, *at, degrees));
    let plans: Vec<Plan> = plans.collect();
    let (cells, owners, drawers) = merged(&members);
    drop(members);
    dressed(cells, degrees, Some((owners, drawers, plans)))
}

/// Where the columns of one of several drawings go, made from its own cells alone.
struct Plan {
    size: Column,
    /// Its box from the first drawing's origin, after the quarter turn.
    low: Column,
    image: Vec<Column>,
}

impl Plan {
    fn new(cells: &Cells, (x, z): Column, degrees: f64) -> Plan {
        let (quarters, rest) = split(degrees);
        let at = [(x, z), (-z, x), (-x, -z), (z, -x)][usize::from(quarters)];
        let (mut source, palette, _) = quartered_and_rest(cells, degrees);
        source.origin[0] -= at.0;
        source.origin[2] -= at.1;
        Plan {
            size: (source.grid.width, source.grid.length),
            low: (-source.origin[0], -source.origin[2]),
            image: steps::plan(&source, rest, &palette),
        }
    }
}

/// `cells` turned clockwise by `degrees` about their origin, and dressed to look drawn so.
pub(crate) fn turned(cells: Cells, degrees: f64) -> Cells {
    dressed(cells, degrees, None).remove(0)
}

/// Per column of the merged drawing the member that draws it.
type Owners = HashMap<Column, u8>;
/// Per column that several drew, the layers each of them drew there.
type Drawers = HashMap<Column, BTreeMap<u8, BTreeSet<i32>>>;

/// One drawing of all, their ground layers level; where two draw a cell the first has it.
fn merged(members: &[(Cells, Column)]) -> (Cells, Owners, Drawers) {
    let (mut low, mut high) = ([i32::MAX; 3], [i32::MIN; 3]);
    let base = |(cells, at): &(Cells, Column)| {
        let [ox, oy, oz] = cells.origin;
        [at.0 - ox, -oy, at.1 - oz]
    };
    for member in members {
        let from = base(member);
        for i in 0..3 {
            low[i] = low[i].min(from[i]);
            high[i] = high[i].max(from[i] + member.0.size[i]);
        }
    }
    let size = [0, 1, 2].map(|i| high[i] - low[i]);
    let volume = size.iter().map(|&s| s as usize).product::<usize>();
    let mut taken = vec![0u64; volume.div_ceil(64)];
    let (mut states, mut slots) = (Vec::new(), HashMap::new());
    let (mut voxels, mut owners) = (Vec::new(), Owners::new());
    for (i, member) in members.iter().enumerate() {
        let from = base(member);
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
            let place = [x, y, z].map(i32::from);
            let [x, y, z] = [0, 1, 2].map(|k| place[k] + from[k] - low[k]);
            let at = x as usize + (z as usize + y as usize * size[2] as usize) * size[0] as usize;
            if taken[at / 64] & (1 << (at % 64)) == 0 {
                taken[at / 64] |= 1 << (at % 64);
                voxels.push((x as i16, y as i16, z as i16, ids[usize::from(state)]));
                owners.entry((x, z)).or_insert(i as u8);
            }
        }
    }
    let mut drawers = Drawers::new();
    let drawn = || {
        (0u8..).zip(members).flat_map(|(i, member)| {
            let from = base(member);
            member.0.voxels.iter().map(move |&(x, y, z, _)| {
                let place = [x, y, z].map(i32::from);
                let [x, y, z] = [0, 1, 2].map(|k| place[k] + from[k] - low[k]);
                (i, (x, z), y)
            })
        })
    };
    for (i, column, _) in drawn() {
        if owners.get(&column) != Some(&i) {
            drawers.entry(column).or_default();
        }
    }
    if !drawers.is_empty() {
        for (i, column, y) in drawn() {
            if let Some(layers) = drawers.get_mut(&column) {
                layers.entry(i).or_default().insert(y);
            }
        }
    }
    let cells = Cells {
        size,
        origin: low.map(|v| -v),
        states,
        voxels,
        shared: Vec::new(),
    };
    (cells, owners, drawers)
}

fn dressed(cells: Cells, degrees: f64, group: Option<(Owners, Drawers, Vec<Plan>)>) -> Vec<Cells> {
    let box_size = cells.size;
    let (mut source, mut palette, shear) = quartered_and_rest(&cells, degrees);
    drop(cells);
    slopes::mark(&mut source.grid, &mut palette);
    let turn = quarter_of(box_size, split(degrees).0);
    let group = group.map(|(owners, drawers, plans)| {
        let owners = owners.into_iter().map(|((x, z), i)| (turn(x, z), i));
        let drawers = drawers.into_iter().map(|((x, z), by)| (turn(x, z), by));
        (
            owners.collect::<Owners>(),
            drawers.collect::<Drawers>(),
            plans,
        )
    });
    let rest = split(degrees).1;
    let image = match &group {
        None => steps::plan(&source, rest, &palette),
        Some((owners, _, plans)) => {
            let mut image: Vec<Column> = (0..source.grid.columns.len() as i32)
                .map(|i| (i % source.grid.width, i / source.grid.width))
                .map(|(x, z)| shear.cell((x - source.origin[0], z - source.origin[2])))
                .collect();
            for (member, plan) in (0u8..).zip(plans) {
                let (w, l) = plan.size;
                for (x, z) in (0..l).flat_map(|z| (0..w).map(move |x| (x, z))) {
                    let at = (
                        x + plan.low.0 + source.origin[0],
                        z + plan.low.1 + source.origin[2],
                    );
                    // Its open columns too, what is in a court has to know its place.
                    if owners.get(&at).is_none_or(|&owner| owner == member) {
                        if let Some(at) = source.grid.at(at.0, at.1) {
                            image[at] = plan.image[(x + z * w) as usize];
                        }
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
    moving.hold_to_walls();
    moving.turn_signs(rest);
    moving.join();
    moving.drop_hanging();
    match group {
        None => vec![moving.cropped(None)],
        Some((owners, drawers, plans)) => moving
            .shares(&owners, &drawers, plans.len())
            .iter()
            .map(|share| moving.cropped(Some(share)))
            .collect(),
    }
}

/// What one of several drawings has of the grid.
#[derive(Default)]
struct Share {
    own: Vec<Column>,
    /// Cells of its columns that only another drew, above all of its own.
    left: HashSet<Cell>,
    /// Cells of another's columns that it drew or that close it, and of its own that are shared.
    copies: BTreeSet<Cell>,
}

/// The bare move: whole columns by three rounded shears, sealed, its states joined.
#[cfg(test)]
pub(crate) fn moved(cells: Cells, degrees: f64) -> Cells {
    let (source, palette, shear) = quartered_and_rest(&cells, degrees);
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
    moving.drop_hanging();
    moving.cropped(None)
}

/// The drawing after its nearest quarter turn, and the shear that is left to do.
fn quartered_and_rest(cells: &Cells, degrees: f64) -> (Source, Palette, Shear) {
    let (quarters, rest) = split(degrees);
    let mut palette = Palette::new();
    // The file lists them in no order, and what is alike is picked by its place.
    let mut order: Vec<usize> = (0..cells.states.len()).collect();
    order.sort_by_cached_key(|&i| State::read(&cells.states[i]).to_string());
    let mut ids = vec![AIR; order.len()];
    for i in order {
        ids[i] = palette.id(State::read(&cells.states[i]).turned(quarters));
    }
    (quartered(cells, &ids, quarters), palette, Shear::new(rest))
}

struct Source {
    grid: Grid,
    origin: [i32; 3],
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

    /// Whose each column is: most of its cells decide, and for a fill what stands beside it.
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

    /// Drops what only a corner held and the turn let go, unless the drawing hung cells itself.
    fn drop_hanging(&mut self) {
        let ground = self.source.origin[1];
        if self.source.grid.hanging(ground).is_empty() {
            for cell in self.grid.hanging(ground) {
                self.grid.set(cell, AIR);
            }
        }
    }

    /// Shares the grid out: of a column two meet in the one that does not own it has a copy.
    fn shares(&self, owners: &Owners, drawers: &Drawers, count: usize) -> Vec<Share> {
        let whose = self.shared_out(owners);
        let mut shares: Vec<Share> = (0..count).map(|_| Share::default()).collect();
        let filled = |&(x, y, z): &Cell| self.grid.get((x, y, z)) != AIR;
        let claims = |from: Column, layers: Option<&BTreeSet<i32>>| {
            let layers = layers.cloned();
            (0..self.grid.height)
                .filter(move |y| layers.as_ref().is_none_or(|layers| layers.contains(y)))
                .filter(move |&y| self.source.grid.get((from.0, y, from.1)) != AIR)
                .map(move |y| (self.image_at(from, y), y))
                .map(|((x, z), y)| (x, y, z))
        };
        let mut drawn: Vec<(Column, u8, Option<&BTreeSet<i32>>)> = Vec::new();
        for from in self.source.grid.drawn() {
            match (drawers.get(&from), owners.get(&from)) {
                (Some(by), _) => drawn.extend(by.iter().map(|(&m, y)| (from, m, Some(y)))),
                (None, Some(&m)) => drawn.push((from, m, None)),
                _ => {}
            }
        }
        for &(from, m, layers) in &drawn {
            let others = claims(from, layers).filter(|&(x, _, z)| whose.get(&(x, z)) != Some(&m));
            shares[usize::from(m)].copies.extend(others.filter(filled));
        }
        let mut met: HashMap<Column, i32> = HashMap::new();
        for &(x, _, z) in shares.iter().flat_map(|share| &share.copies) {
            met.insert((x, z), -1);
        }
        for &(from, m, layers) in &drawn {
            for (x, y, z) in claims(from, layers) {
                if let Some(top) = met.get_mut(&(x, z)) {
                    if whose.get(&(x, z)) == Some(&m) {
                        *top = y.max(*top);
                    }
                }
            }
        }
        // Whether what stands there came from the drawing and not from a seam closed.
        let came = |(x, y, z): Cell| {
            let from = self.came_to((x, z), y);
            from.is_some_and(|c| self.source.grid.get((c.0, y, c.1)) != AIR)
        };
        let mut fills: Vec<(u8, Cell)> = Vec::new();
        let mut others: Vec<(u8, Cell)> = Vec::new();
        for (&(x, z), &own) in &whose {
            shares[usize::from(own)].own.push((x, z));
            let round = (-1..=1).flat_map(|dx| (-1..=1).map(move |dz| (x + dx, z + dz)));
            let round: Vec<Column> = round.filter(|&c| c != (x, z)).collect();
            let alone = |c: &Column| whose.get(c).is_none_or(|&m| m == own) && !met.contains_key(c);
            if round.iter().chain([&(x, z)]).all(alone) {
                continue;
            }
            for cell in (0..self.grid.height).map(|y| (x, y, z)).filter(filled) {
                if came(cell) || shares.iter().any(|share| share.copies.contains(&cell)) {
                    continue;
                }
                let drew = |m: u8| {
                    round.iter().map(|c| (c.0, cell.1, c.1)).any(|at| {
                        let below = met.get(&(at.0, at.2)).is_none_or(|&top| at.1 <= top);
                        let owns = whose.get(&(at.0, at.2)) == Some(&m);
                        shares[usize::from(m)].copies.contains(&at) || owns && below && came(at)
                    })
                };
                // What only closes a wall closes that of whoever stands beside it.
                let by: Vec<u8> = (0..count as u8).filter(|&m| drew(m)).collect();
                fills.extend(by.iter().filter(|&&m| m != own).map(|&m| (m, cell)));
                if !by.is_empty() && !by.contains(&own) {
                    others.push((own, cell));
                }
            }
        }
        for (own, cell) in others {
            shares[usize::from(own)].left.insert(cell);
        }
        for (m, cell) in fills {
            shares[usize::from(m)].copies.insert(cell);
        }
        let mut marked: BTreeSet<Column> = BTreeSet::new();
        for m in 0..count {
            let copies: Vec<Cell> = shares[m].copies.iter().copied().collect();
            for (x, y, z) in copies {
                marked.insert((x, z));
                if met.get(&(x, z)).is_some_and(|&top| y > top) {
                    if let Some(&own) = whose.get(&(x, z)) {
                        shares[usize::from(own)].left.insert((x, y, z));
                    }
                }
            }
        }
        // The placer clears nothing of another's over a column with shared cells.
        for (x, z) in marked {
            if let Some(&own) = whose.get(&(x, z)) {
                let share = &mut shares[usize::from(own)];
                let cells = (0..self.grid.height).rev().map(|y| (x, y, z));
                let mark = cells.filter(filled).find(|cell| !share.left.contains(cell));
                share.copies.extend(mark);
            }
        }
        for share in &mut shares {
            share.own.sort_unstable();
        }
        shares
    }

    /// The cells, or those of one of several, in a box drawn in round them.
    fn cropped(&self, share: Option<&Share>) -> Cells {
        let ground = self.source.origin[1];
        let origin = (-self.low.0, -self.low.1);
        let columns: Vec<Column> = match share {
            None => self.grid.drawn().collect(),
            Some(share) => share.own.clone(),
        };
        let own = || {
            let cells = columns
                .iter()
                .flat_map(|&(x, z)| (0..self.grid.height).map(move |y| (x, y, z)));
            cells.filter(|cell| {
                self.grid.get(*cell) != AIR && share.is_none_or(|share| !share.left.contains(cell))
            })
        };
        let copies = || share.iter().flat_map(|share| share.copies.iter().copied());
        // Alone it keeps its origin and height; one of several has its own height, not theirs.
        let (mut low, mut high) = match share {
            None => (
                (origin.0, 0, origin.1),
                (origin.0, self.grid.height - 1, origin.1),
            ),
            Some(_) => {
                let (x, _, z) = own()
                    .chain(copies())
                    .next()
                    .unwrap_or((origin.0, 0, origin.1));
                ((x, ground, z), (x, ground, z))
            }
        };
        for (x, y, z) in own().chain(copies()) {
            low = (low.0.min(x), low.1.min(y), low.2.min(z));
            high = (high.0.max(x), high.1.max(y), high.2.max(z));
        }
        let mut slots: HashMap<u16, u16> = HashMap::new();
        let mut states: Vec<String> = Vec::new();
        let mut packed = |(x, y, z): Cell| {
            let id = self.grid.get((x, y, z));
            // Two that differ only in how they were laid are one in the file.
            let slot = *slots.entry(id).or_insert_with(|| {
                let state = self.palette.state(id).to_string();
                let known = states.iter().position(|s| *s == state);
                known.unwrap_or_else(|| {
                    states.push(state);
                    states.len() - 1
                }) as u16
            });
            let at = [x - low.0, y - low.1, z - low.2].map(|v| v as i16);
            (at[0], at[1], at[2], slot)
        };
        let voxels = own().map(&mut packed).collect();
        let shared = copies().map(&mut packed).collect();
        Cells {
            size: [high.0 - low.0 + 1, high.1 - low.1 + 1, high.2 - low.2 + 1],
            origin: [origin.0 - low.0, ground - low.1, origin.1 - low.2],
            states,
            voxels,
            shared,
        }
    }
}

#[cfg(test)]
mod tests;
