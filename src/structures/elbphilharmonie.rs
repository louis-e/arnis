//! The Elbphilharmonie at one block per metre: Kaispeicher A, the Plaza and the glass hull.

use std::collections::BTreeMap;

use super::schematic::PalettizedSchematic;
use crate::block_definitions::*;
use crate::element_processing::structure_kit::with_props;

/// Layers of quay wall under the ground floor.
const FOOTING: i32 = 3;
/// Model layer at ground level, the quay at 8.3 m above sea level.
pub const GROUND: i32 = FOOTING;
/// Model block of the plan origin at 53.541417 N, 9.984194 E. Plan x runs east, z south, in metres.
pub const ORIGIN_X: i32 = 66;
pub const ORIGIN_Z: i32 = 26;
/// Plan cells the model may cover.
const MIN_X: i32 = -64;
const MAX_X: i32 = 53;
const MIN_Z: i32 = -24;
const MAX_Z: i32 = 63;

/// The Plaza walkway on the warehouse, 37 m above sea level.
const PLAZA: i32 = 29;
/// Underside of the glass superstructure.
const SOFFIT: i32 = 32;
/// Height of a row of glass panels.
const ROW: i32 = 4;
/// The hull: panes over a mid grey with a darker oval in every panel, framed lighter.
const HULL: Block = LIGHT_BLUE_STAINED_GLASS;
const FIELD: Block = LIGHT_GRAY_CONCRETE;
const OVAL: Block = CYAN_TERRACOTTA;
const FRAME: Block = SMOOTH_STONE;
/// Pale concrete under the brick in the harbour basin.
const CONCRETE: Block = MUSHROOM_STEM;
/// Ring of the Plaza's inner glazing, counted in from the facade.
const LOBBY: i32 = 4;

/// Corners of the outline: NW, NE, SE, SW. Facade `i` runs from corner `i` to the next. The mapped
/// one with its west side squared and its south side laid at exactly one in two, 1.3 degrees off,
/// so its steps come evenly.
const CORNERS: [(f64, f64); 4] = [
    (-62.0, -14.40),
    (44.51, -22.58),
    (51.0, 61.25),
    (-62.0, 4.75),
];
const NORTH: usize = 0;
const EAST: usize = 1;
const SOUTH: usize = 2;
const WEST: usize = 3;

/// The roof is the lowest bowl `a x² + b z² + c xz + d x + e z + f`, fitted to Hamburg's 2022 DOM.
const BOWLS: [[f64; 6]; 7] = [
    [0.021803, 0.028093, -0.002202, 0.10427, 0.80580, 79.698],
    [0.017788, 0.009289, -0.003932, -0.75385, -0.15335, 79.747],
    [0.044401, 0.021328, -0.039176, 1.35342, -1.51366, 99.528],
    [0.017215, 0.008196, 0.000829, -1.50485, -0.82597, 122.866],
    [0.009142, 0.015563, 0.020499, 0.23841, 0.50322, 83.831],
    [0.017611, 0.018803, -0.021670, -1.66509, 1.18448, 110.702],
    [0.028150, 0.045806, 0.042111, 3.29024, 3.39178, 190.406],
];

/// Cells along each facade and between the frames of its panels; the south's pairs of steps make
/// one panel. North and south count from the west, east and west from the north.
const CELLS: [i32; 4] = [107, 84, 113, 19];
const PANEL: [i32; 4] = [5, 5, 4, 5];

/// The warehouse front of one facade.
struct Warehouse {
    /// First cells of the recessed stair slots, and how wide they are.
    slots: &'static [i32],
    wide: i32,
    /// Layers of the window rows.
    rows: &'static [i32],
}

const WAREHOUSE: [Warehouse; 4] = [
    Warehouse {
        slots: &[30, 58, 90],
        wide: 3,
        rows: &[6, 10, 14, 18, 22, 26],
    },
    Warehouse {
        slots: &[],
        wide: 0,
        rows: &[13, 17, 21],
    },
    Warehouse {
        slots: &[12, 40, 66, 94],
        wide: 4,
        rows: &[6, 10, 14, 18, 22, 26],
    },
    Warehouse {
        slots: &[],
        wide: 0,
        rows: &[6, 10, 14, 18, 22, 26],
    },
];

/// Vaulted openings over the Plaza: facade, centre and half width along it, height above the soffit.
const ARCHES: [(usize, f64, f64, f64); 2] = [(NORTH, 73.7, 5.5, 15.0), (SOUTH, 62.0, 8.0, 7.0)];

/// Foyer loggias away from the apartments: facade, cell along it, panel row.
const FOYER_LOGGIAS: [(usize, i32, i32); 4] = [
    (NORTH, 72, 6),
    (SOUTH, 62, 2),
    (SOUTH, 70, 3),
    (SOUTH, 74, 5),
];

/// An opening cut down into the roof.
struct Well {
    /// First open layer, over the floor.
    floor: i32,
    outline: &'static [(f64, f64)],
    bottom: Block,
}

const WELLS: [Well; 3] = [
    // The apartments' roof terrace.
    Well {
        floor: 73,
        outline: &[
            (-26.5, -4.5),
            (-23.5, -4.5),
            (-20.8, 9.8),
            (-26.0, 9.8),
            (-28.2, -1.5),
        ],
        bottom: SMOOTH_STONE,
    },
    // The hotel's atrium, glazed over at two depths.
    Well {
        floor: 55,
        outline: &[(24.5, 0.5), (31.5, 0.5), (31.5, 17.0), (24.5, 17.0)],
        bottom: GRAY_STAINED_GLASS,
    },
    Well {
        floor: 64,
        outline: &[(25.0, 17.0), (32.0, 17.0), (32.0, 28.0), (25.0, 28.0)],
        bottom: GRAY_STAINED_GLASS,
    },
];

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Part {
    Block(Block),
    /// A glass pane, joined north, east, south and west by bits 1, 2, 4 and 8.
    Pane(u8),
    /// Quartz stairs with their tall back toward the side.
    Stair(&'static str),
}

fn b(block: Block) -> Part {
    Part::Block(block)
}

/// Height of the roof over a plan point, in metres above the quay.
fn roof_height(x: f64, z: f64) -> f64 {
    BOWLS
        .iter()
        .map(|[a, b, c, d, e, f]| a * x * x + b * z * z + c * x * z + d * x + e * z + f)
        .fold(f64::MAX, f64::min)
}

/// Even-odd point in polygon.
fn inside(poly: &[(f64, f64)], x: f64, z: f64) -> bool {
    let mut odd = false;
    let mut prev = poly[poly.len() - 1];
    for &(x1, z1) in poly {
        let (x2, z2) = prev;
        if (z1 > z) != (z2 > z) && x < x1 + (z - z1) * (x2 - x1) / (z2 - z1) {
            odd = !odd;
        }
        prev = (x1, z1);
    }
    odd
}

/// A cell's place along its facade.
fn along(edge: usize, x: i32, z: i32) -> i32 {
    match edge {
        NORTH | SOUTH => x + 62,
        EAST => z + 23,
        _ => z + 14,
    }
}

/// The panel at a place along a facade and how far into it, 0 on its frame. What is left over at
/// the end is frame.
fn panel(edge: usize, i: i32) -> (i32, i32) {
    let (pitch, cells) = (PANEL[edge], CELLS[edge]);
    let short = cells % pitch < pitch - 1 && i >= cells / pitch * pitch;
    (i / pitch, if short { 0 } else { i % pitch })
}

/// The facade nearest a plan point and how far along it from its first corner.
fn nearest_face(x: f64, z: f64) -> (usize, f64) {
    let mut best = (f64::MAX, 0, 0.0);
    for edge in 0..4 {
        let (a, c) = (CORNERS[edge], CORNERS[(edge + 1) % 4]);
        let (dx, dz) = (c.0 - a.0, c.1 - a.1);
        let len = dx.hypot(dz);
        let s = (((x - a.0) * dx + (z - a.1) * dz) / len).clamp(0.0, len);
        let off = (x - a.0 - dx * s / len).hypot(z - a.1 - dz * s / len);
        if off < best.0 {
            best = (off, edge, s);
        }
    }
    (best.1, best.2)
}

/// The footprint on the block grid.
struct Plan {
    /// Rings in from the outside, -1 off the footprint.
    depth: Vec<i32>,
    /// Facade and distance along it.
    face: Vec<(usize, f64)>,
    /// Roof height in half metres.
    roof: Vec<i32>,
}

impl Plan {
    fn new() -> Plan {
        let cells = ((MAX_X - MIN_X) * (MAX_Z - MIN_Z)) as usize;
        let mut plan = Plan {
            depth: vec![-1; cells],
            face: vec![(0, 0.0); cells],
            roof: vec![0; cells],
        };
        let mut ring = Vec::new();
        for z in MIN_Z..MAX_Z {
            for x in MIN_X..MAX_X {
                let (cx, cz) = (f64::from(x) + 0.5, f64::from(z) + 0.5);
                if inside(&CORNERS, cx, cz) {
                    let i = plan.slot(x, z).unwrap();
                    plan.depth[i] = i32::MAX;
                    plan.face[i] = nearest_face(cx, cz);
                    plan.roof[i] = (roof_height(cx, cz) * 2.0).round() as i32;
                }
            }
        }
        for z in MIN_Z..MAX_Z {
            for x in MIN_X..MAX_X {
                let edge = plan.depth(x, z).is_some()
                    && around(x, z).any(|(nx, nz)| plan.depth(nx, nz).is_none());
                if let Some(i) = plan.slot(x, z).filter(|_| edge) {
                    plan.depth[i] = 0;
                    ring.push((x, z));
                }
            }
        }
        let mut d = 0;
        while !ring.is_empty() {
            let mut next = Vec::new();
            for (x, z) in ring {
                for (nx, nz) in around(x, z) {
                    if plan.depth(nx, nz) == Some(i32::MAX) {
                        let i = plan.slot(nx, nz).unwrap();
                        plan.depth[i] = d + 1;
                        next.push((nx, nz));
                    }
                }
            }
            ring = next;
            d += 1;
        }
        plan
    }

    fn slot(&self, x: i32, z: i32) -> Option<usize> {
        ((MIN_X..MAX_X).contains(&x) && (MIN_Z..MAX_Z).contains(&z))
            .then(|| ((x - MIN_X) + (z - MIN_Z) * (MAX_X - MIN_X)) as usize)
    }

    fn depth(&self, x: i32, z: i32) -> Option<i32> {
        self.slot(x, z).map(|i| self.depth[i]).filter(|&d| d >= 0)
    }

    fn face(&self, x: i32, z: i32) -> (usize, f64) {
        self.face[self.slot(x, z).unwrap()]
    }

    /// Topmost full roof layer, and whether a slab lies on it.
    fn top(&self, x: i32, z: i32) -> (i32, bool) {
        let half = self.roof[self.slot(x, z).unwrap()];
        (half / 2 - 1, half % 2 == 1)
    }

    /// Lowest layer of the roof cover, low enough to close the step to every lower neighbour.
    fn cover(&self, x: i32, z: i32) -> i32 {
        let top = self.top(x, z).0;
        around(x, z)
            .filter(|&(nx, nz)| self.depth(nx, nz).is_some())
            .map(|(nx, nz)| self.top(nx, nz).0 + 1)
            .fold(top, i32::min)
    }

    /// Whether a cell touches the outside, corners included, so a ring of them closes.
    fn rim(&self, x: i32, z: i32) -> bool {
        (-1..=1).any(|dx| (-1..=1).any(|dz| self.depth(x + dx, z + dz).is_none()))
    }

    /// Footprint cells with their depth.
    fn cells(&self) -> impl Iterator<Item = (i32, i32, i32)> + '_ {
        (MIN_Z..MAX_Z).flat_map(move |z| {
            (MIN_X..MAX_X).filter_map(move |x| self.depth(x, z).map(|d| (x, z, d)))
        })
    }
}

fn around(x: i32, z: i32) -> impl Iterator<Item = (i32, i32)> {
    [(0, -1), (1, 0), (0, 1), (-1, 0)]
        .into_iter()
        .map(move |(dx, dz)| (x + dx, z + dz))
}

#[derive(Default)]
struct Model {
    /// Plan x, layer above the ground, plan z.
    cells: BTreeMap<(i32, i32, i32), Part>,
}

impl Model {
    fn set(&mut self, x: i32, y: i32, z: i32, part: Part) {
        self.cells.insert((x, y, z), part);
    }

    fn clear(&mut self, x: i32, y: i32, z: i32) {
        self.cells.remove(&(x, y, z));
    }
}

pub fn build() -> PalettizedSchematic {
    let plan = Plan::new();
    let mut m = Model::default();
    warehouse(&mut m, &plan);
    plaza(&mut m, &plan);
    tube(&mut m);
    stairwell(&mut m);
    superstructure(&mut m, &plan);
    loggias(&mut m, &plan);
    arches(&mut m, &plan);
    wells(&mut m, &plan);
    lamps(&mut m, &plan);
    finish(m)
}

/// Window columns of a facade, centred in the brick between corners and slots.
fn window_columns(edge: usize) -> Vec<i32> {
    let front = &WAREHOUSE[edge];
    let mut bounds = vec![0];
    for &c in front.slots {
        bounds.extend([c, c + front.wide]);
    }
    bounds.push(CELLS[edge]);
    let every = PANEL[edge];
    let mut out = Vec::new();
    for pair in bounds.chunks(2) {
        let (a, c) = (pair[0] + 2, pair[1] - 3);
        if c < a {
            continue;
        }
        let n = (c - a) / every;
        let mut start = (a + c - n * every) / 2;
        // On the south side always the same half of a step.
        if edge == SOUTH {
            start -= start % 2;
        }
        out.extend((0..=n).map(|i| start + i * every));
    }
    out
}

/// The warehouse wall `d` in from the facade, `i` cells along it: brick, or the openings in it.
fn brick_wall(edge: usize, i: i32, y: i32, d: i32, windows: &[i32]) -> Option<Part> {
    let front = &WAREHOUSE[edge];
    let outer = d == 0;
    if front
        .slots
        .iter()
        .any(|&c| (c..c + front.wide).contains(&i))
    {
        // Recessed stair slots over flush doors, a ledge across them every other storey.
        return if y < 3 {
            Some(b(if outer {
                BLACK_STAINED_GLASS
            } else {
                GRAY_CONCRETE
            }))
        } else if outer {
            (y % 8 == 0).then(|| b(GRAY_CONCRETE))
        } else if y % 4 == 0 {
            Some(b(GRAY_CONCRETE))
        } else {
            Some(b(BLACK_STAINED_GLASS))
        };
    }
    if edge == EAST && (4..50).contains(&i) && y <= CANOPY {
        // The entrance glazed between brick piers under a dark canopy, open before the tube, the
        // lobby behind.
        return match (y, outer) {
            _ if y < CANOPY && TUBE_Z.contains(&(i - 23)) => None,
            (CANOPY, true) => Some(b(GRAY_CONCRETE)),
            (CANOPY, false) => Some(b(BRICK)),
            (_, true) if i % 5 == 0 => Some(b(BRICK)),
            (_, true) => Some(b(GRAY_STAINED_GLASS)),
            (4, false) => Some(b(SMOOTH_STONE)),
            _ => None,
        };
    }
    if edge == NORTH && y <= 3 {
        // The concrete the warehouse stands on in the harbour basin.
        return Some(b(CONCRETE));
    }
    let big = edge == WEST && (6..13).contains(&i) && (18..=23).contains(&y);
    let strip =
        edge == EAST && (8..=9).contains(&y) && (22..66).contains(&i) && (i - 22) % 5 % 3 == 0;
    // A frieze of slit windows under the Plaza on the east front.
    let frieze = edge == EAST && y == 25 && (2..CELLS[EAST] - 2).contains(&i);
    let window = (frieze && i % 2 == 0) || (front.rows.contains(&y) && windows.contains(&i));
    if big || strip || window {
        return if outer {
            None
        } else if big && (i == 9 || y == 21) {
            Some(b(GRAY_CONCRETE))
        } else if strip {
            Some(b(GRAY_STAINED_GLASS))
        } else {
            Some(b(BLACK_STAINED_GLASS))
        };
    }
    Some(b(BRICK))
}

/// Floors of the warehouse under the Plaza.
const STOREYS: [i32; 7] = [-1, 4, 8, 12, 16, 20, 24];

/// Kaispeicher A: a brick shell two blocks thick round its floors, on a footing.
fn warehouse(m: &mut Model, p: &Plan) {
    let windows: Vec<Vec<i32>> = (0..4).map(window_columns).collect();
    for (x, z, d) in p.cells() {
        let edge = p.face(x, z).0;
        let i = along(edge, x, z);
        if d <= 1 {
            for y in -FOOTING..0 {
                m.set(
                    x,
                    y,
                    z,
                    b(if edge == NORTH {
                        CONCRETE
                    } else {
                        POLISHED_ANDESITE
                    }),
                );
            }
            // Piles driven before the north wall.
            if d == 0 && edge == NORTH && i % 5 == 2 {
                for y in -FOOTING..=2 {
                    m.set(x, y, z - 1, b(POLISHED_DEEPSLATE));
                }
            }
            for y in 0..PLAZA - 1 {
                if let Some(part) = brick_wall(edge, i, y, d, &windows[edge]) {
                    m.set(x, y, z, part);
                }
            }
        } else {
            for y in STOREYS {
                m.set(x, y, z, b(SMOOTH_STONE));
            }
        }
        m.set(x, PLAZA - 1, z, b(BRICK));
    }
}

/// The Plaza: a railing on the brick edge, the walkway, and glazing round the lobby inside.
fn plaza(m: &mut Model, p: &Plan) {
    for (x, z, d) in p.cells() {
        if p.rim(x, z) {
            m.set(x, PLAZA, z, Part::Pane(0));
        }
        // Ways out on every side.
        let (edge, _) = p.face(x, z);
        let way = (along(edge, x, z) - CELLS[edge] / 2).abs() <= 1;
        if d == LOBBY && !way {
            for y in PLAZA..SOFFIT {
                m.set(x, y, z, b(GRAY_STAINED_GLASS));
            }
        }
    }
}

/// The canopy over the east entrance, high enough for a street above the quay.
const CANOPY: i32 = 6;
/// Rows of the escalator tube, which climbs west from the entrance, and the column at its foot.
const TUBE_Z: std::ops::RangeInclusive<i32> = 3..=6;
const TUBE_FOOT: i32 = 38;

/// The tube: half a block up a cell through every storey, plastered white, open into the Plaza.
fn tube(m: &mut Model) {
    let (z0, z1) = (*TUBE_Z.start(), *TUBE_Z.end());
    for k in 1..=2 * PLAZA {
        let x = TUBE_FOOT - k;
        // The layer the tread lies in, a slab then a block.
        let tread = (k - 1) / 2;
        for z in z0 - 1..=z1 + 1 {
            let wall = z < z0 || z > z1;
            for y in tread - 1..=tread + 5 {
                if y >= PLAZA {
                    if wall && y == PLAZA {
                        m.set(x, y, z, Part::Pane(0));
                    }
                    continue;
                }
                if wall || y == tread - 1 || y == tread + 5 && y < PLAZA - 1 {
                    m.set(
                        x,
                        y,
                        z,
                        b(if y < tread && !wall {
                            SMOOTH_STONE
                        } else {
                            SMOOTH_QUARTZ
                        }),
                    );
                } else {
                    m.clear(x, y, z);
                }
            }
            if !wall {
                m.set(
                    x,
                    tread,
                    z,
                    b(if k % 2 == 1 {
                        SMOOTH_STONE_SLAB
                    } else {
                        SMOOTH_STONE
                    }),
                );
            }
        }
        if k % 6 == 3 {
            m.set(x, tread + 3, z0 + 1, b(LIGHT));
        }
    }
    // The rail where the tube breaks through the Plaza's floor.
    let mouth = TUBE_FOOT - 2 * (PLAZA - 6);
    for z in z0 - 1..=z1 + 1 {
        m.set(mouth, PLAZA, z, Part::Pane(0));
    }
    // The hall before it, two storeys high.
    for x in TUBE_FOOT..=44 {
        for z in z0 - 1..=z1 + 1 {
            m.clear(x, 4, z);
        }
        for z in [z0 - 2, z1 + 2] {
            m.set(x, 5, z, Part::Pane(0));
        }
    }
    // Half the entrance steps up to the street, which lies higher than the quay.
    for z in z0..=z0 + 1 {
        for (x, y) in [(46, 3), (45, 2), (44, 1), (43, 0)] {
            for yy in 0..y {
                m.set(x, yy, z, b(SMOOTH_STONE));
            }
            if x < 46 {
                m.set(x, y, z, Part::Stair("east"));
            }
        }
    }
}

/// A stairwell through every storey up to the Plaza, two lanes in turn.
fn stairwell(m: &mut Model) {
    let (x0, z0) = (18, -9);
    for (n, floors) in STOREYS
        .into_iter()
        .chain([PLAZA - 1])
        .collect::<Vec<_>>()
        .windows(2)
        .enumerate()
    {
        let (floor, next) = (floors[0], floors[1]);
        let south = n % 2 == 0;
        let lane = if south { x0..x0 + 2 } else { x0 + 3..x0 + 5 };
        for k in 1..=next - floor {
            let z = if south { z0 + k } else { z0 + 6 - k };
            for x in lane.clone() {
                m.set(x, floor + k - 1, z, b(SMOOTH_STONE));
                m.clear(x, next, z);
                m.set(
                    x,
                    floor + k,
                    z,
                    Part::Stair(if south { "south" } else { "north" }),
                );
            }
        }
        // Rails beside both lanes and over the foot of the flight.
        for z in z0..=z0 + 6 {
            for x in [x0 - 1, x0 + 2, x0 + 5] {
                m.set(x, next + 1, z, Part::Pane(0));
            }
        }
        let foot = if south { z0 } else { z0 + 6 };
        for x in lane {
            m.set(x, next + 1, foot, Part::Pane(0));
        }
    }
}

/// Hidden lamps on the warehouse floors and round the Plaza.
fn lamps(m: &mut Model, p: &Plan) {
    for (x, z, d) in p.cells() {
        if d < 2 || x % 6 != 0 || z % 6 != 0 {
            continue;
        }
        for y in STOREYS.map(|f| f + 3).into_iter().chain([SOFFIT - 1]) {
            if !m.cells.contains_key(&(x, y, z)) {
                m.set(x, y, z, b(LIGHT));
            }
        }
    }
}

/// What shows through the glass at a panel's cell: its frame, the oval, or the field round it.
fn backing(edge: usize, u: i32, y: i32) -> Block {
    let r = (y - SOFFIT) % ROW;
    if r == 0 || u == 0 {
        return FRAME;
    }
    let middle = (2..PANEL[edge] - 1).contains(&u);
    if r == 2 || middle {
        OVAL
    } else {
        FIELD
    }
}

/// Glass over its backing up to the roof, floors inside, and the white roof with its discs.
fn superstructure(m: &mut Model, p: &Plan) {
    for (x, z, d) in p.cells() {
        let edge = p.face(x, z).0;
        let u = panel(edge, along(edge, x, z)).1;
        let cover = p.cover(x, z);
        for y in SOFFIT..cover {
            let part = match d {
                0 => HULL,
                // Closed over the corners of the steps too, so a turned world leaves no gaps.
                1 if p.rim(x, z) => HULL,
                1 | 2 => backing(edge, u, y),
                _ if (y - SOFFIT) % ROW == 0 => SMOOTH_STONE,
                _ => continue,
            };
            m.set(x, y, z, b(part));
        }
        let (top, slab) = p.top(x, z);
        for y in cover..top {
            m.set(x, y, z, b(SMOOTH_QUARTZ));
        }
        let disc = (x * 3 + z * 5).rem_euclid(11) == 0 && !slab;
        m.set(x, top, z, b(if disc { IRON_BLOCK } else { SMOOTH_QUARTZ }));
        if slab {
            m.set(x, top + 1, z, b(SMOOTH_QUARTZ_SLAB));
        }
    }
}

/// Horseshoe loggias: strewn over the apartments' west end, a few at the foyers.
fn is_loggia(edge: usize, bay: i32, row: i32) -> bool {
    let from_west = if edge == WEST { 0 } else { bay * PANEL[edge] };
    // Out of a hundred panels, how many open; fewer toward the concert hall.
    let share = match edge {
        EAST => 0,
        WEST if row >= 1 => 45,
        _ if from_west < 27 && row >= 2 => 42,
        SOUTH if from_west < 44 && row >= 6 => 30,
        _ => 0,
    };
    let chance = |bay: i32, row: i32| {
        (bay * 37 + row * 59 + (bay ^ row) * 23 + edge as i32 * 13).rem_euclid(100)
    };
    // Never two over each other.
    let open = chance(bay, row) < share && (row % 2 == 0 || chance(bay, row - 1) >= share);
    let foyer = |&(e, at, r): &(usize, i32, i32)| e == edge && r == row && at / PANEL[e] == bay;
    open || FOYER_LOGGIAS.iter().any(foyer)
}

/// Each loggia an opening two high, its foot a white U of stairs, the room glazed behind.
fn loggias(m: &mut Model, p: &Plan) {
    for (x, z, d) in p.cells() {
        let edge = p.face(x, z).0;
        let (bay, u) = panel(edge, along(edge, x, z));
        let (lo, hi) = if edge == SOUTH { (1, 3) } else { (2, 3) };
        if d > 2 || !(lo..=hi).contains(&u) {
            continue;
        }
        let cover = p.cover(x, z);
        for y in SOFFIT..cover {
            let (row, r) = ((y - SOFFIT) / ROW, (y - SOFFIT) % ROW);
            if r == 0 || r == 3 || SOFFIT + row * ROW + ROW > cover || !is_loggia(edge, bay, row) {
                continue;
            }
            let (before, after) = if edge == WEST {
                ("north", "south")
            } else {
                ("west", "east")
            };
            let foot = match u {
                _ if u == lo => Part::Stair(before),
                _ if u == hi => Part::Stair(after),
                _ => b(SMOOTH_QUARTZ_SLAB),
            };
            match (d, r) {
                (2, _) => m.set(x, y, z, b(BLACK_STAINED_GLASS)),
                (_, 1) => m.set(x, y, z, foot),
                _ => m.clear(x, y, z),
            }
        }
    }
}

/// The vaults cut up into the glass over the Plaza, lined in white.
fn arches(m: &mut Model, p: &Plan) {
    for &(edge, centre, half, height) in &ARCHES {
        let vault = |x: i32, y: i32, z: i32| {
            let Some(d) = p.depth(x, z) else {
                return false;
            };
            let (e, s) = p.face(x, z);
            let u = (s - centre) / half;
            e == edge
                && d < LOBBY
                && y >= SOFFIT
                && u.abs() < 1.0
                && f64::from(y - SOFFIT) < height * (1.0 - u * u).sqrt()
        };
        let mut cut = Vec::new();
        let mut lining = Vec::new();
        for (x, z, d) in p.cells() {
            let (e, s) = p.face(x, z);
            if e != edge || d > LOBBY || (s - centre).abs() > half + 2.0 {
                continue;
            }
            for y in SOFFIT..SOFFIT + height as i32 + 2 {
                if vault(x, y, z) {
                    cut.push((x, y, z));
                } else if d > 0
                    && [
                        (1, 0, 0),
                        (-1, 0, 0),
                        (0, 1, 0),
                        (0, -1, 0),
                        (0, 0, 1),
                        (0, 0, -1),
                    ]
                    .iter()
                    .any(|&(dx, dy, dz)| vault(x + dx, y + dy, z + dz))
                {
                    lining.push((x, y, z));
                }
            }
        }
        for (x, y, z) in cut {
            m.clear(x, y, z);
        }
        for (x, y, z) in lining {
            m.set(x, y, z, b(SMOOTH_QUARTZ));
        }
    }
}

/// Openings in the roof, walled in glass over a white backing.
fn wells(m: &mut Model, p: &Plan) {
    let in_well = |w: &Well, x: i32, z: i32| {
        p.depth(x, z).is_some() && inside(w.outline, f64::from(x) + 0.5, f64::from(z) + 0.5)
    };
    let any_well = |x: i32, z: i32| WELLS.iter().any(|w| in_well(w, x, z));
    for well in &WELLS {
        let open = |x: i32, z: i32| in_well(well, x, z);
        let first = |x: i32, z: i32| !any_well(x, z) && around(x, z).any(|(nx, nz)| open(nx, nz));
        for (x, z, _) in p.cells() {
            if open(x, z) {
                let (top, _) = p.top(x, z);
                for y in well.floor..=top + 1 {
                    m.clear(x, y, z);
                }
                m.set(x, well.floor - 1, z, b(well.bottom));
                continue;
            }
            let wall = if first(x, z) {
                HULL
            } else if !any_well(x, z) && around(x, z).any(|(nx, nz)| first(nx, nz)) {
                FIELD
            } else {
                continue;
            };
            for y in well.floor..p.cover(x, z) {
                m.set(x, y, z, b(wall));
            }
        }
    }
}

fn resolve(part: Part) -> BlockWithProperties {
    match part {
        Part::Stair(back) => with_props(QUARTZ_STAIRS, &[("facing", back), ("half", "bottom")]),
        Part::Block(block) => BlockWithProperties::simple(block),
        Part::Pane(joins) => {
            let side = |bit: u8| if joins & bit != 0 { "true" } else { "false" };
            with_props(
                GLASS_PANE,
                &[
                    ("north", side(1)),
                    ("east", side(2)),
                    ("south", side(4)),
                    ("west", side(8)),
                ],
            )
        }
    }
}

fn finish(mut m: Model) -> PalettizedSchematic {
    let panes: Vec<(i32, i32, i32)> = m
        .cells
        .iter()
        .filter(|(_, part)| matches!(part, Part::Pane(_)))
        .map(|(&k, _)| k)
        .collect();
    // Panes join each other and the full blocks beside them.
    for &(x, y, z) in &panes {
        let joins = around(x, z)
            .enumerate()
            .filter(|(_, (nx, nz))| match m.cells.get(&(*nx, y, *nz)) {
                Some(Part::Pane(_)) => true,
                Some(Part::Block(block)) => {
                    ![SMOOTH_QUARTZ_SLAB, SMOOTH_STONE_SLAB, LIGHT].contains(block)
                }
                _ => false,
            })
            .fold(0u8, |acc, (i, _)| acc | (1 << i));
        m.set(x, y, z, Part::Pane(joins));
    }
    let mut palette: Vec<BlockWithProperties> = Vec::new();
    let mut slots: BTreeMap<Part, u8> = BTreeMap::new();
    let mut voxels = Vec::with_capacity(m.cells.len());
    for (&(x, y, z), &part) in &m.cells {
        let slot = *slots.entry(part).or_insert_with(|| {
            palette.push(resolve(part));
            u8::try_from(palette.len() - 1).expect("the Elbphilharmonie uses few block states")
        });
        voxels.push((
            (x + ORIGIN_X) as i16,
            (y + GROUND) as i16,
            (z + ORIGIN_Z) as i16,
            slot,
        ));
    }
    // Voxels sit shifted by the origin, so the box reaches one past the farthest of them.
    let span = |axis: fn(&(i16, i16, i16, u8)) -> i16| {
        voxels
            .iter()
            .map(axis)
            .max()
            .map_or(0, |m| i32::from(m) + 1)
    };
    PalettizedSchematic {
        width: span(|v| v.0),
        length: span(|v| v.2),
        palette,
        voxels,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_roof_peaks_over_the_south_west_corner() {
        let model = build();
        let top = model.voxels.iter().max_by_key(|v| v.1).unwrap();
        let (x, z) = (i32::from(top.0) - ORIGIN_X, i32::from(top.2) - ORIGIN_Z);
        // Measured 100.5 m over the quay, 108.8 m above sea level.
        assert_eq!(i32::from(top.1) + 1 - GROUND, 100);
        let (sw_x, sw_z) = CORNERS[3];
        assert!(
            (f64::from(x) - sw_x).abs() < 6.0 && (f64::from(z) - sw_z).abs() < 6.0,
            "{x} {z}"
        );
        // The east end stays some 30 m lower.
        let (se_x, se_z) = CORNERS[2];
        assert!(roof_height(se_x - 2.0, se_z - 5.0) < 75.0);
        assert!(model
            .voxels
            .iter()
            .all(|v| v.0 >= 0 && v.1 >= 0 && v.2 >= 0));
    }

    #[test]
    fn every_voxel_lies_inside_the_schematic() {
        let model = build();
        assert!(model.voxels.iter().all(|v| i32::from(v.0) < model.width
            && i32::from(v.2) < model.length
            && v.0 >= 0
            && v.2 >= 0));
        assert!(model
            .voxels
            .iter()
            .any(|v| i32::from(v.0) == model.width - 1));
        assert!(model
            .voxels
            .iter()
            .any(|v| i32::from(v.2) == model.length - 1));
    }

    #[test]
    fn the_brick_ends_at_the_plaza_under_the_glass() {
        let model = build();
        let at = |x: i32, y: i32, z: i32| {
            model
                .voxels
                .iter()
                .find(|v| {
                    (v.0, v.1, v.2)
                        == (
                            (x + ORIGIN_X) as i16,
                            (y + GROUND) as i16,
                            (z + ORIGIN_Z) as i16,
                        )
                })
                .map(|v| model.palette[v.3 as usize].block)
        };
        // A cell on the west facade, clear of its big window.
        let (x, z) = (-62, -10);
        assert_eq!(at(x, 2, z), Some(BRICK));
        assert_eq!(at(x, PLAZA - 1, z), Some(BRICK));
        assert_eq!(at(x, PLAZA, z), Some(GLASS_PANE));
        assert_eq!(at(x, PLAZA + 1, z), None);
        assert_eq!(at(x, SOFFIT + 2, z), Some(LIGHT_BLUE_STAINED_GLASS));
    }

    #[test]
    fn the_railing_panes_join_round_the_plaza() {
        let model = build();
        let plan = Plan::new();
        let panes: Vec<_> = model
            .voxels
            .iter()
            .filter(|v| model.palette[v.3 as usize].block == GLASS_PANE)
            .filter(|v| i32::from(v.1) == PLAZA + GROUND)
            .filter(|v| plan.rim(i32::from(v.0) - ORIGIN_X, i32::from(v.2) - ORIGIN_Z))
            .collect();
        let rim = plan.cells().filter(|&(x, z, _)| plan.rim(x, z)).count();
        assert_eq!(panes.len(), rim, "a gap in the rail");
        for v in panes {
            let props = model.palette[v.3 as usize].properties.as_deref();
            let Some(fastnbt::Value::Compound(map)) = props else {
                panic!("pane without sides");
            };
            let joined = map
                .values()
                .filter(|s| matches!(s, fastnbt::Value::String(s) if s == "true"))
                .count();
            assert!(joined >= 2, "pane at {v:?} joins {joined}");
        }
    }

    #[test]
    fn the_south_wall_steps_evenly_one_in_two() {
        let plan = Plan::new();
        let last = |x: i32| (MIN_Z..MAX_Z).rev().find(|&z| plan.depth(x, z).is_some());
        let line: Vec<i32> = (-61..50).filter_map(last).collect();
        assert_eq!(line.len(), 111);
        assert!(line.windows(3).all(|w| w[2] - w[0] == 1), "{line:?}");
    }

    #[test]
    fn a_visitor_walks_up_to_the_plaza_and_all_round_it() {
        let model = build();
        let cell = |x: i32, y: i32, z: i32| (x + ORIGIN_X, 2 * (y + GROUND), z + ORIGIN_Z);
        // From the quay's height and from the street three blocks over it.
        for street in [0, 3] {
            let start = cell(48, street, 5);
            let seen = super::super::brandenburger_tor::on_foot(&model, GROUND + street, start);
            for (what, x, y, z) in [
                ("entrance hall", 41, 0, 5),
                ("third storey", 0, 9, 0),
                ("Plaza lobby", 0, PLAZA, 0),
                ("west walk", -60, PLAZA, -5),
                ("north walk", 0, PLAZA, -17),
                ("south walk", 0, PLAZA, 33),
            ] {
                assert!(
                    seen.contains(&cell(x, y, z)),
                    "{what} from a street at {street}"
                );
            }
        }
    }
}
