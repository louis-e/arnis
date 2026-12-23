//! The Reichstagsgebäude at one block per metre: Wallot's building with its corner towers,
//! the west portico and Foster's glass dome with its ramps and mirror cone.

use super::brandenburger_tor::{b, finish, hung, stair, Dir, Grid, Part};
use super::schematic::PalettizedSchematic;
use crate::block_definitions::*;

// Model x runs east, z south. The plan is mirrored north to south about z = 69.

/// Courses of the socle and the carved panels.
const RUSTIC: Block = QUARTZ_BRICKS;
const ASHLAR: Part = Part::Block(MUSHROOM_STEM);
/// Dressed stone: the portico's shafts, raking cornices, carving and the rooms inside.
const SMOOTH: Part = Part::Block(SMOOTH_QUARTZ);
const MOULDING: Block = QUARTZ_STAIRS;
const LIP: Block = SMOOTH_QUARTZ_SLAB;
/// Weathered figures.
const FIGURE: Block = STONE_BRICK_WALL;
const WINDOW: Part = Part::Joined(GRAY_STAINED_GLASS_PANE);
const DECK: Block = SMOOTH_STONE;
const SKYLIGHT: Block = LIGHT_GRAY_STAINED_GLASS;
const DOME_GLASS: Block = GLASS;
/// The dome's steel ribs and rings.
const DOME_FRAME: Block = GRAY_STAINED_GLASS;
const DOME_RING: Block = SMOOTH_STONE;
const MIRROR: Block = IRON_BLOCK;
const RAMP: Block = SMOOTH_STONE_SLAB;
const POLE: Part = Part::Joined(IRON_BARS);
const PAVING: Block = POLISHED_DIORITE;
const CARPET: Block = LIGHT_GRAY_WOOL;
const SEAT: Block = BLUE_TERRACOTTA;
const RAILING: Part = Part::Joined(GLASS_PANE);

/// Layers: socle top, main order, entablature, cornice, roof deck.
const SOCLE: i32 = 5;
const ARCHITRAVE: i32 = 24;
const CORNICE: i32 = 26;
const DECK_Y: i32 = 29;
/// Floors under the roof deck; the main one is level with the portico.
const FLOORS: [i32; 4] = [0, SOCLE, 15, 22];
/// The cell column the building is symmetric about east to west; x mirrors to 2 * AXIS - x.
const AXIS: i32 = 60;
/// Dome: centre, base layer, radius and height.
const DOME_X: f64 = AXIS as f64 + 0.5;
const DOME_Z: f64 = 69.0;
const DOME_BASE: i32 = 30;
const DOME_R: f64 = 19.0;
const DOME_H: f64 = 23.5;
/// The plan's mirror axis lies between cell rows 68 and 69.
const MIRROR_SUM: i32 = 137;
/// Rows the plan is moved south so its north front starts at the grid's edge.
const SHIFT_Z: i32 = 1;

/// Model point pinned to the mapped middle of the dome. The map has the dome half a metre west
/// of the outline's axis, so the point sits half a block west of the model's axis and the walls
/// stay on the outline.
pub const ANCHOR: (f64, f64) = (DOME_X - 0.5, DOME_Z + SHIFT_Z as f64);

/// One straight run of outer wall: its outward side, outline row and the cells along it.
#[derive(Clone, Copy)]
struct Run {
    out: Dir,
    row: i32,
    from: i32,
    to: i32,
}

impl Run {
    /// Cell `along` the run, `d` blocks in from the outline (negative is outside).
    fn cell(&self, along: i32, d: i32) -> (i32, i32) {
        match self.out {
            Dir::N => (along, self.row + d),
            Dir::S => (along, self.row - d),
            Dir::W => (self.row + d, along),
            Dir::E => (self.row - d, along),
        }
    }
}

struct Model {
    g: Grid,
}

impl Model {
    fn put(&mut self, r: &Run, along: i32, d: i32, y: i32, part: Part) {
        let (x, z) = r.cell(along, d);
        self.g.set(x, y, z, part);
    }

    fn clear(&mut self, r: &Run, along: i32, d: i32, y: i32) {
        let (x, z) = r.cell(along, d);
        self.g.clear(x, y, z);
    }
}

/// How the windows of a facade's bays are stacked.
#[derive(Clone, Copy, PartialEq)]
enum Storeys {
    /// Round-headed windows on the main floor, pedimented ones above (west and east).
    Arched,
    /// Three rows of square-headed windows (north and south).
    Three,
    /// Plain wall, as on the narrow returns.
    Blank,
}

pub fn build() -> PalettizedSchematic {
    let mut m = Model { g: Grid::default() };
    north_half(&mut m);
    m.g.cells.retain(|&(_, _, z), _| 2 * z < MIRROR_SUM);
    let half: Vec<_> = m.g.cells.iter().map(|(&k, &p)| (k, p)).collect();
    for ((x, y, z), part) in half {
        m.g.set(x, y, MIRROR_SUM - z, mirrored(part));
    }
    colours(&mut m);
    dome(&mut m);
    lights(&mut m);
    // Clear of the grid's edge for the north front's columns and cornice.
    let mut grid = Grid::default();
    for (&(x, y, z), &part) in &m.g.cells {
        grid.set(x, y, z + SHIFT_Z, part);
    }
    finish(&grid)
}

fn flip(d: Dir) -> Dir {
    match d {
        Dir::N => Dir::S,
        Dir::S => Dir::N,
        other => other,
    }
}

fn mirrored(part: Part) -> Part {
    match part {
        Part::Stair(block, d, top) => Part::Stair(block, flip(d), top),
        Part::Door(d, left, upper) => Part::Door(flip(d), !left, upper),
        other => other,
    }
}

/// Footprint rectangles of the north half, (x0, x1, z0, z1) inclusive.
const PLAN: [(i32, i32, i32, i32); 9] = [
    // The main block and its north front.
    (17, 103, 4, 68),
    (51, 69, 3, 3),
    // Corner pavilions.
    (19, 31, 0, 2),
    (17, 33, 3, 3),
    (14, 16, 6, 17),
    (89, 101, 0, 2),
    (87, 103, 3, 3),
    (104, 106, 6, 17),
    // East portal.
    (104, 111, 55, 68),
];
/// The north courtyard.
const COURT: (i32, i32, i32, i32) = (46, 74, 28, 43);

fn in_plan(x: i32, z: i32) -> bool {
    PLAN.iter().any(|r| within(r, x, z)) && !within(&COURT, x, z)
}

fn within(r: &(i32, i32, i32, i32), x: i32, z: i32) -> bool {
    (r.0..=r.1).contains(&x) && (r.2..=r.3).contains(&z)
}

fn north_half(m: &mut Model) {
    // The roof deck first, so the facades overwrite its edge.
    for x in 0..=115 {
        for z in 0..=68 {
            if in_plan(x, z) {
                m.g.set(x, DECK_Y, z, b(DECK));
            }
        }
    }
    skylights(m);
    // West front: pavilion, wing and the portico's flank.
    wing(
        m,
        Run {
            out: Dir::W,
            row: 17,
            from: 21,
            to: 52,
        },
        &[21, 27, 33, 39, 45, 52],
        Storeys::Arched,
    );
    wing(
        m,
        Run {
            out: Dir::W,
            row: 17,
            from: 18,
            to: 20,
        },
        &[18, 20],
        Storeys::Blank,
    );
    // East front.
    wing(
        m,
        Run {
            out: Dir::E,
            row: 103,
            from: 21,
            to: 54,
        },
        &[21, 27, 33, 39, 45, 51, 54],
        Storeys::Arched,
    );
    wing(
        m,
        Run {
            out: Dir::E,
            row: 103,
            from: 18,
            to: 20,
        },
        &[18, 20],
        Storeys::Blank,
    );
    // North front: the wings either side of the middle projection.
    wing(
        m,
        Run {
            out: Dir::N,
            row: 4,
            from: 34,
            to: 50,
        },
        &[34, 39, 45, 50],
        Storeys::Three,
    );
    wing(
        m,
        Run {
            out: Dir::N,
            row: 4,
            from: 70,
            to: 86,
        },
        &[70, 75, 81, 86],
        Storeys::Three,
    );
    north_portal(m);
    for east in [false, true] {
        pavilion(m, east);
    }
    courtyard(m);
    west_portico(m);
    east_portal(m);
    restaurant(m);
    interior(m);
    stairs(m);
}

/// One run of facade: rusticated socle, giant pilasters with windows between, entablature,
/// cornice and parapet, and the wall the windows sit in one block back.
fn wing(m: &mut Model, r: Run, pilasters: &[i32], storeys: Storeys) {
    for along in r.from..=r.to {
        let pil = pilasters.contains(&along);
        // Rusticated socle with its band, the wall behind it for the windows' reveals.
        for y in 0..SOCLE {
            let part = if y % 2 == 0 { b(RUSTIC) } else { ASHLAR };
            m.put(&r, along, 0, y, part);
            m.put(&r, along, 1, y, ASHLAR);
        }
        m.put(&r, along, 0, SOCLE, ASHLAR);
        m.put(&r, along, -1, SOCLE, stair(MOULDING, r.out.back()));
        // The wall and its parapet in one, the pilasters and the entablature a block before it.
        for y in SOCLE..=CORNICE + 4 {
            m.put(&r, along, 1, y, ASHLAR);
        }
        for y in SOCLE + 1..=CORNICE + 4 {
            if pil || (ARCHITRAVE..=CORNICE + 1).contains(&y) {
                m.put(&r, along, 0, y, ASHLAR);
            } else if y > CORNICE {
                m.clear(&r, along, 0, y);
            }
        }
        if pil {
            m.put(&r, along, -1, ARCHITRAVE - 1, hung(MOULDING, r.out.back()));
        }
        m.put(&r, along, -1, CORNICE, hung(MOULDING, r.out.back()));
        m.put(&r, along, -1, CORNICE + 1, Part::Slab(LIP, false));
    }
    // Windows, centred in each bay.
    for pair in pilasters.windows(2) {
        let (a, z) = (pair[0] + 1, pair[1] - 1);
        let width = z - a + 1;
        if width < 1 {
            continue;
        }
        let w = match width {
            1 | 2 => width,
            3 | 4 => 2 + width % 2,
            _ => 4 - width % 2,
        };
        let lo = a + (width - w) / 2;
        let hi = lo + w - 1;
        // Socle windows, set in a reveal.
        if storeys != Storeys::Blank {
            for along in lo..=hi {
                for y in 1..=3 {
                    m.clear(&r, along, 0, y);
                    m.put(&r, along, 1, y, WINDOW);
                }
            }
        }
        match storeys {
            Storeys::Arched => {
                arched_window(m, &r, lo, hi, 7, 14);
                square_window(m, &r, lo, hi, 17, 20, true);
            }
            Storeys::Three => {
                for (y0, y1) in [(7, 9), (11, 14), (18, 20)] {
                    square_window(m, &r, lo, hi, y0, y1, y0 == 18);
                }
            }
            Storeys::Blank => {}
        }
    }
}

/// An opening in the wall plane with its dressed frame, glazed a block behind it.
fn opening(m: &mut Model, r: &Run, lo: i32, hi: i32, y0: i32, y1: i32) {
    for along in lo - 1..=hi + 1 {
        let within = (lo..=hi).contains(&along);
        for y in y0..=y1 + 1 {
            let hole = within && y <= y1;
            m.put(r, along, 1, y, ASHLAR);
            m.put(r, along, 2, y, if hole { WINDOW } else { ASHLAR });
            if hole {
                m.clear(r, along, 1, y);
            }
        }
        if within {
            m.put(r, along, 0, y0 - 1, Part::Slab(LIP, true));
        }
    }
}

/// A round-headed window between `y0` and `y1`, its shoulders rounded with hung stairs.
fn arched_window(m: &mut Model, r: &Run, lo: i32, hi: i32, y0: i32, y1: i32) {
    opening(m, r, lo, hi, y0, y1);
    let (left, right) = along_dirs(r);
    let steps = if hi - lo >= 5 { 2 } else { 1 };
    for k in 0..steps {
        let (a, z, y) = (lo + k, hi - k, y1 + 1 - steps + k);
        m.put(r, a, 1, y, hung(MOULDING, left));
        m.put(r, z, 1, y, hung(MOULDING, right));
        for yy in y + 1..=y1 {
            m.put(r, a, 1, yy, ASHLAR);
            m.put(r, z, 1, yy, ASHLAR);
        }
    }
    // The keystone over the arch.
    for along in (lo + hi) / 2..=(lo + hi + 1) / 2 {
        m.put(r, along, 0, y1 + 1, hung(MOULDING, r.out.back()));
    }
}

/// A square-headed window with a sill and a hood, pedimented if `pediment`.
fn square_window(m: &mut Model, r: &Run, lo: i32, hi: i32, y0: i32, y1: i32, pediment: bool) {
    opening(m, r, lo, hi, y0, y1);
    for along in lo..=hi {
        m.put(r, along, 0, y1 + 1, Part::Slab(LIP, false));
    }
    if pediment && hi > lo {
        gable(m, r, lo, hi, y1 + 1);
    }
}

/// A small gable of stairs over an opening.
fn gable(m: &mut Model, r: &Run, lo: i32, hi: i32, y: i32) {
    let (left, right) = along_dirs(r);
    for along in lo + 1..hi {
        m.put(r, along, 0, y, ASHLAR);
    }
    m.put(r, lo, 0, y, stair(MOULDING, right));
    m.put(r, hi, 0, y, stair(MOULDING, left));
}

/// A door in the glass, entered into the building.
fn door(m: &mut Model, r: &Run, along: i32, d: i32, y: i32, left: bool) {
    for upper in [false, true] {
        let part = Part::Door(r.out.back(), left, upper);
        m.put(r, along, d, y + i32::from(upper), part);
    }
}

/// Directions of decreasing and increasing `along` on a run.
fn along_dirs(r: &Run) -> (Dir, Dir) {
    match r.out {
        Dir::N | Dir::S => (Dir::W, Dir::E),
        Dir::W | Dir::E => (Dir::N, Dir::S),
    }
}

/// The north front's middle: giant columns either side of a tall arched door, a pediment over.
fn north_portal(m: &mut Model) {
    let r = Run {
        out: Dir::N,
        row: 3,
        from: 51,
        to: 69,
    };
    let pilasters = [51, 52, 55, 56, 64, 65, 68, 69];
    wing(m, r, &pilasters, Storeys::Three);
    arched_window(m, &r, 58, 62, 1, 15);
    for along in 58..=62 {
        m.put(&r, along, -1, 0, stair(MOULDING, r.out.back()));
        m.clear(&r, along, -1, SOCLE);
        for y in 1..=15 {
            m.clear(&r, along, 0, y);
        }
        for d in 0..=2 {
            m.put(&r, along, d, 0, ASHLAR);
        }
        for y in 1..=3 {
            m.put(&r, along, 2, y, ASHLAR);
        }
    }
    door(m, &r, 59, 2, 1, true);
    door(m, &r, 61, 2, 1, false);
    // Engaged columns stand a block proud of the pilasters.
    for along in pilasters {
        engaged(m, &r, along);
    }
    pediment(m, &r, 50, 70, -1, 2);
}

/// A pediment on the cornice along `r`, its field sunk two blocks, and the roof back to `back`.
fn pediment(m: &mut Model, r: &Run, lo: i32, hi: i32, d: i32, back: i32) {
    let (left, right) = along_dirs(r);
    for k in 0..=(hi - lo) / 4 {
        let (a, z) = (lo + 2 * k, hi - 2 * k);
        for dd in d..=back {
            for along in a..=z {
                let i = (along - a).min(z - along);
                let part = if i == 0 {
                    Part::Slab(LIP, false)
                } else if i == 1 && z - a > 2 {
                    stair(MOULDING, if along == a + 1 { right } else { left })
                } else if i > 3 && dd < d + 2 {
                    continue;
                } else if i == 3 && dd < d + 2 {
                    hung(MOULDING, if along == a + 3 { left } else { right })
                } else if i == 2 && dd < d + 2 {
                    SMOOTH
                } else {
                    ASHLAR
                };
                m.put(r, along, dd, CORNICE + 1 + k, part);
            }
        }
    }
}

/// A corner pavilion with its tower, stepped twice at the corner; the east ones mirror the
/// west about the axis.
fn pavilion(m: &mut Model, east: bool) {
    let x = |x: i32| if east { 2 * AXIS - x } else { x };
    let span = |a: i32, b: i32| (x(a).min(x(b)), x(a).max(x(b)));
    let (out, back) = if east {
        (Dir::E, Dir::W)
    } else {
        (Dir::W, Dir::E)
    };
    let blank = |m: &mut Model, r: Run| wing(m, r, &[r.from, r.to], Storeys::Blank);
    // The face to the side street and the one to the north, each a big window between
    // paired columns.
    let side = Run {
        out,
        row: x(14),
        from: 6,
        to: 17,
    };
    wing(m, side, &[6, 7, 16, 17], Storeys::Blank);
    big_window(m, &side, 9, 14);
    let (n0, n1) = span(19, 31);
    let front = Run {
        out: Dir::N,
        row: 0,
        from: n0,
        to: n1,
    };
    let pil = [n0, n0 + 1, n1 - 1, n1];
    wing(m, front, &pil, Storeys::Blank);
    big_window(m, &front, n0 + 3, n1 - 3);
    for along in [6, 7, 16, 17] {
        engaged(m, &side, along);
    }
    for along in pil {
        engaged(m, &front, along);
    }
    // The steps of the corner and the returns to the wings.
    let (a, b) = span(17, 18);
    blank(
        m,
        Run {
            out: Dir::N,
            row: 3,
            from: a,
            to: b,
        },
    );
    blank(
        m,
        Run {
            out,
            row: x(17),
            from: 3,
            to: 5,
        },
    );
    blank(
        m,
        Run {
            out,
            row: x(19),
            from: 0,
            to: 2,
        },
    );
    blank(
        m,
        Run {
            out: Dir::N,
            row: 6,
            from: span(14, 16).0,
            to: span(14, 16).1,
        },
    );
    blank(
        m,
        Run {
            out: Dir::S,
            row: 17,
            from: span(14, 16).0,
            to: span(14, 16).1,
        },
    );
    blank(
        m,
        Run {
            out: back,
            row: x(31),
            from: 0,
            to: 2,
        },
    );
    let (a, b) = span(32, 33);
    blank(
        m,
        Run {
            out: Dir::N,
            row: 3,
            from: a,
            to: b,
        },
    );
    tower(m, span(18, 32), (4, 18));
}

/// A giant column a block proud of the face, the entablature breaking forward over it.
fn engaged(m: &mut Model, r: &Run, along: i32) {
    for y in 0..CORNICE {
        m.put(r, along, -1, y, ASHLAR);
    }
}

/// The pavilions' wide round-headed window over a small one framed as a temple front.
fn big_window(m: &mut Model, r: &Run, lo: i32, hi: i32) {
    arched_window(m, r, lo, hi, 16, 21);
    let (a, z) = (lo + 2, hi - 2);
    square_window(m, r, a, z, 7, 10, false);
    for along in a - 1..=z + 1 {
        if along < a || along > z {
            for y in SOCLE + 1..=10 {
                m.put(r, along, 0, y, ASHLAR);
            }
        }
        m.put(r, along, 0, 11, ASHLAR);
    }
    gable(m, r, a - 1, z + 1, 12);
    gable(m, r, a, z, 13);
}

/// A corner tower: three round-headed windows a side, cornice, parapet and a glass lantern.
fn tower(m: &mut Model, xs: (i32, i32), zs: (i32, i32)) {
    let top = 37;
    for x in xs.0..=xs.1 {
        for z in zs.0..=zs.1 {
            let edge = x == xs.0 || x == xs.1 || z == zs.0 || z == zs.1;
            if edge {
                for y in CORNICE + 2..=top {
                    m.g.set(x, y, z, ASHLAR);
                }
            } else {
                m.g.set(x, top, z, b(DECK));
            }
        }
    }
    let runs = [
        Run {
            out: Dir::N,
            row: zs.0,
            from: xs.0,
            to: xs.1,
        },
        Run {
            out: Dir::S,
            row: zs.1,
            from: xs.0,
            to: xs.1,
        },
        Run {
            out: Dir::W,
            row: xs.0,
            from: zs.0,
            to: zs.1,
        },
        Run {
            out: Dir::E,
            row: xs.1,
            from: zs.0,
            to: zs.1,
        },
    ];
    for r in &runs {
        let n = r.to - r.from;
        let (left, right) = along_dirs(r);
        for along in r.from..=r.to {
            let i = along - r.from;
            m.put(r, along, -1, top, hung(MOULDING, r.out.back()));
            m.put(r, along, -1, top + 1, Part::Slab(LIP, false));
            m.put(r, along, 0, top + 1, ASHLAR);
            m.put(r, along, 0, top + 2, ASHLAR);
            if i == 0 || i == n || i == n / 2 {
                m.put(r, along, 0, top + 3, Part::Slab(LIP, false));
            }
            if (2..n - 1).contains(&i) && i % 4 != 1 {
                for y in 31..=35 {
                    m.clear(r, along, 0, y);
                    m.put(r, along, 1, y, WINDOW);
                }
                match i % 4 {
                    2 => m.put(r, along, 0, 35, hung(MOULDING, left)),
                    0 => m.put(r, along, 0, 35, hung(MOULDING, right)),
                    _ => {}
                }
                m.put(r, along, -1, 30, Part::Slab(LIP, true));
            } else if i > 0 && i < n {
                for y in 30..=36 {
                    m.put(r, along, 1, y, ASHLAR);
                }
            }
        }
    }
    // The round glass roof light inside the parapet.
    let (cx, cz) = (
        f64::from(xs.0 + xs.1 + 1) / 2.0,
        f64::from(zs.0 + zs.1 + 1) / 2.0,
    );
    for x in xs.0 + 1..xs.1 {
        for z in zs.0 + 1..zs.1 {
            let d = (f64::from(x) + 0.5 - cx).hypot(f64::from(z) + 0.5 - cz);
            if d < 5.0 {
                m.g.set(x, top + 1, z, b(SKYLIGHT));
            }
            if d < 2.5 {
                m.g.set(x, top + 2, z, b(SKYLIGHT));
            }
        }
    }
    // The flagpole; a flag would need finer blocks.
    for y in top + 3..=top + 11 {
        m.g.set((xs.0 + xs.1) / 2, y, (zs.0 + zs.1) / 2, POLE);
    }
    for x in (xs.0 + xs.1) / 2 - 1..=(xs.0 + xs.1) / 2 + 1 {
        for z in zs.1 - 1..=zs.1 + 1 {
            for y in 30..=32 {
                m.g.clear(x, y, z);
            }
        }
        m.g.set(x, 33, zs.1, ASHLAR);
        m.g.set(x, 33, zs.1 - 1, ASHLAR);
    }
    // Statues on the pavilion's corners at the foot of the tower.
    for (x, z) in [(xs.0 - 1, zs.0 - 1), (xs.1 + 1, zs.0 - 1)] {
        statue(m, x, z);
    }
}

/// A figure on a pedestal: base, robed body and head.
fn statue(m: &mut Model, x: i32, z: i32) {
    m.g.set(x, CORNICE + 2, z, ASHLAR);
    m.g.set(x, CORNICE + 3, z, ASHLAR);
    m.g.set(x, CORNICE + 4, z, b(STONE_BRICKS));
    m.g.set(x, CORNICE + 5, z, Part::Joined(FIGURE));
}

/// The north courtyard's four walls, windowed in rows.
fn courtyard(m: &mut Model) {
    let (x0, x1, z0, z1) = COURT;
    let runs = [
        Run {
            out: Dir::S,
            row: z0 - 1,
            from: x0,
            to: x1,
        },
        Run {
            out: Dir::N,
            row: z1 + 1,
            from: x0,
            to: x1,
        },
        Run {
            out: Dir::E,
            row: x0 - 1,
            from: z0,
            to: z1,
        },
        Run {
            out: Dir::W,
            row: x1 + 1,
            from: z0,
            to: z1,
        },
    ];
    for r in &runs {
        for along in r.from..=r.to {
            let bay = (along - r.from) % 4;
            for y in 0..DECK_Y {
                let window = bay != 0 && y % 4 != 0 && y > 0 && y < 24;
                m.put(r, along, 0, y, if window { WINDOW } else { ASHLAR });
            }
            m.put(r, along, 0, DECK_Y, ASHLAR);
            m.put(r, along, 0, DECK_Y + 1, RAILING);
        }
    }
    for x in x0..=x1 {
        for z in z0..=z1 {
            m.g.set(x, 0, z, b(DECK));
        }
    }
    door(m, &runs[2], 34, 0, 1, true);
    m.put(&runs[2], 34, 0, 3, ASHLAR);
}

/// Glazed roof lights over the wings, framed by the deck.
fn skylights(m: &mut Model) {
    let lights: [(i32, i32, i32, i32); 4] = [
        (35, 56, 7, 16),
        (64, 85, 7, 16),
        (20, 32, 22, 48),
        (88, 100, 22, 48),
    ];
    // Raised a storey over the deck, so they show above the parapet as they do.
    for (x0, x1, z0, z1) in lights {
        for x in x0..=x1 {
            for z in z0..=z1 {
                // Ribs every four from both ends, so each light is symmetric in itself.
                let rib = (x - x0).min(x1 - x) % 4 == 0 || (z - z0).min(z1 - z) % 4 == 0;
                m.g.set(x, DECK_Y + 1, z, b(if rib { DECK } else { SKYLIGHT }));
                if x0 < x && x < x1 && z0 < z && z < z1 {
                    m.g.clear(x, DECK_Y, z);
                }
            }
        }
    }
}

/// Six Corinthian columns on a podium up the steps, the pediment over them and the west hall
/// behind rising above the roof between its two corner turrets.
fn west_portico(m: &mut Model) {
    // Podium and the flight of steps down to the forecourt, between cheek walls.
    for x in 8..=16 {
        for z in 53..=68 {
            for y in 0..=SOCLE {
                m.g.set(x, y, z, if y % 2 == 0 { b(RUSTIC) } else { ASHLAR });
            }
        }
    }
    for (i, x) in (2..=7).enumerate() {
        let y = i as i32;
        for z in 55..=68 {
            for yy in 0..y {
                m.g.set(x, yy, z, ASHLAR);
            }
            m.g.set(x, y, z, stair(MOULDING, Dir::E));
        }
    }
    for x in 4..=7 {
        for z in 53..=54 {
            for y in 0..=SOCLE {
                m.g.set(x, y, z, ASHLAR);
            }
            m.g.set(x, SOCLE + 1, z, Part::Slab(LIP, false));
        }
    }
    // Free columns in front, engaged ones against the back wall.
    for z in [53, 59, 65] {
        for x in [8, 15] {
            let back = if x == 15 { 0 } else { 1 };
            for cx in x - 1..=x + 1 + back {
                for cz in z - 1..=z + 2 {
                    let shaft = (x..=x + 1).contains(&cx) && (z..=z + 1).contains(&cz);
                    if shaft {
                        for y in SOCLE + 1..ARCHITRAVE {
                            m.g.set(cx, y, cz, SMOOTH);
                        }
                    } else {
                        // Base and abacus, the bell of the capital between them and the shaft.
                        m.g.set(cx, SOCLE + 1, cz, Part::Slab(LIP, false));
                        m.g.set(cx, ARCHITRAVE - 1, cz, SMOOTH);
                        let d = if cz < z {
                            Dir::S
                        } else if cz > z + 1 {
                            Dir::N
                        } else if cx < x {
                            Dir::E
                        } else {
                            Dir::W
                        };
                        m.g.set(cx, ARCHITRAVE - 2, cz, hung(MOULDING, d));
                    }
                }
            }
        }
    }
    for z in 53..=68 {
        for y in SOCLE + 1..ARCHITRAVE {
            let bay = (61..=64).contains(&z) || z >= 67;
            let lintel = y == SOCLE + 4 || y == ARCHITRAVE - 2;
            let part = if bay && y < ARCHITRAVE - 1 && !lintel {
                WINDOW
            } else if (56..=58).contains(&z) && (8..=20).contains(&y) {
                b(RUSTIC)
            } else {
                ASHLAR
            };
            m.g.set(17, y, z, part);
        }
    }
    let glass = Run {
        out: Dir::W,
        row: 17,
        from: 61,
        to: 68,
    };
    door(m, &glass, 62, 0, SOCLE + 1, true);
    door(m, &glass, 63, 0, SOCLE + 1, false);
    door(m, &glass, 68, 0, SOCLE + 1, true);
    // The portico's ceiling.
    for x in 9..=16 {
        for z in 53..=68 {
            m.g.set(x, ARCHITRAVE - 1, z, ASHLAR);
        }
    }
    for x in 8..=17 {
        for z in 53..=68 {
            m.g.set(x, ARCHITRAVE, z, ASHLAR);
            m.g.set(x, ARCHITRAVE + 1, z, ASHLAR);
            m.g.set(x, CORNICE, z, ASHLAR);
        }
        m.g.set(x, CORNICE, 52, hung(MOULDING, Dir::S));
        m.g.set(x, CORNICE + 1, 52, Part::Slab(LIP, false));
    }
    for z in 52..=68 {
        m.g.set(7, CORNICE, z, hung(MOULDING, Dir::E));
        m.g.set(7, CORNICE + 1, z, Part::Slab(LIP, false));
    }
    // "DEM DEUTSCHEN VOLKE" is too fine for blocks; its shadow line stands for it.
    for z in 60..=68 {
        m.g.clear(8, ARCHITRAVE + 1, z);
    }
    let front = Run {
        out: Dir::W,
        row: 8,
        from: 52,
        to: 85,
    };
    pediment(m, &front, 52, 85, -1, 8);
    // The carved group in the field: a crowned shield between standing and seated figures.
    for (z, tall) in [
        (60, 1),
        (61, 1),
        (62, 2),
        (63, 1),
        (64, 3),
        (65, 2),
        (66, 4),
        (67, 1),
        (68, 5),
    ] {
        for y in 0..tall {
            m.g.set(8, CORNICE + 2 + y, z, SMOOTH);
        }
    }
    for y in 1..=3 {
        m.g.set(7, CORNICE + 2 + y, 68, SMOOTH);
    }
    // The raised west hall under one glass roof, open from the main floor up.
    for x in 17..=35 {
        for z in 50..=68 {
            let edge = x == 17 || x == 35 || z == 50;
            if edge {
                for y in SOCLE + 1..=34 {
                    // The last windows of the front end on this wall's line and stay whole.
                    let window = z == 50 && x < 20 && matches!(y, 7..=14 | 17..=20);
                    if x > 17 && !window || y > CORNICE {
                        let bay = x == 35 && HALL_BAYS.iter().any(|&(a, c)| a <= z && z <= c);
                        let part = match y {
                            6..=10 if bay && z > 60 => continue,
                            16..=20 | 23..=27 if bay => WINDOW,
                            _ if bay && y < 28 => SMOOTH,
                            _ => ASHLAR,
                        };
                        m.g.set(x, y, z, part);
                    }
                }
                m.g.set(x, 35, z, ASHLAR);
            } else {
                m.g.clear(x, DECK_Y, z);
                let beam = x % 4 == 2 || (68 - z) % 5 == 2;
                m.g.set(x, 35, z, b(if beam { DECK } else { SKYLIGHT }));
            }
        }
    }
    let hall = [
        Run {
            out: Dir::W,
            row: 17,
            from: 50,
            to: 68,
        },
        Run {
            out: Dir::N,
            row: 50,
            from: 17,
            to: 35,
        },
        Run {
            out: Dir::E,
            row: 35,
            from: 50,
            to: 68,
        },
    ];
    for r in &hall {
        for along in r.from..=r.to {
            m.put(r, along, -1, 34, hung(MOULDING, r.out.back()));
        }
    }
    turret(m, 17, 49, 2, 43);
}

/// A corner turret round (`cx`, `cz`): a square shaft, a pillared lantern and a finial at `top`.
fn turret(m: &mut Model, cx: i32, cz: i32, half: i32, top: i32) {
    let cap = top - 4 - half;
    for x in cx - half..=cx + half {
        for z in cz - half..=cz + half {
            for y in CORNICE + 1..=cap {
                m.g.set(x, y, z, ASHLAR);
            }
            m.g.set(x, cap + 1, z, Part::Slab(LIP, false));
        }
    }
    for i in -half..=half {
        for (x, z, d) in [
            (cx - half - 1, cz + i, Dir::E),
            (cx + half + 1, cz + i, Dir::W),
            (cx + i, cz - half - 1, Dir::S),
            (cx + i, cz + half + 1, Dir::N),
        ] {
            m.g.set(x, cap, z, hung(MOULDING, d));
        }
    }
    // The lantern: a core with a pillar on each side under its own small roof.
    for y in cap + 1..top {
        m.g.set(cx, y, cz, ASHLAR);
    }
    m.g.set(cx, top, cz, Part::Joined(FIGURE));
    for d in Dir::ALL {
        let (dx, dz) = d.step();
        for y in cap + 1..top - 1 {
            let part = if half < 2 {
                continue;
            } else if y == cap + 1 {
                ASHLAR
            } else if y == top - 2 {
                hung(MOULDING, d.back())
            } else {
                Part::Joined(FIGURE)
            };
            m.g.set(cx + dx, y, cz + dz, part);
        }
    }
}

/// The east entrance: giant columns round a high arched portal, an attic over, turrets behind.
fn east_portal(m: &mut Model) {
    let r = Run {
        out: Dir::E,
        row: 111,
        from: 55,
        to: 68,
    };
    wing(m, r, &[55, 56, 60, 61], Storeys::Arched);
    for along in [55, 56, 60, 61] {
        engaged(m, &r, along);
    }
    for along in 65..=68 {
        for y in 0..=17 {
            let part = match (along, y) {
                (65, _) | (_, 0 | 3 | 17) => ASHLAR,
                _ => WINDOW,
            };
            m.put(&r, along, 1, y, part);
            if along > 65 && y > 0 {
                m.clear(&r, along, 0, y);
            }
        }
        m.put(&r, along, 0, 17, ASHLAR);
        if along > 65 {
            m.put(&r, along, -1, 0, stair(MOULDING, Dir::W));
            m.clear(&r, along, -1, SOCLE);
        }
    }
    m.put(&r, 66, 0, 16, hung(MOULDING, Dir::N));
    door(m, &r, 68, 1, 1, false);
    for along in 55..=68 {
        for y in CORNICE + 2..=30 {
            m.put(&r, along, 0, y, ASHLAR);
        }
        m.put(&r, along, -1, 30, hung(MOULDING, Dir::W));
    }
    let side = Run {
        out: Dir::N,
        row: 55,
        from: 104,
        to: 111,
    };
    wing(m, side, &[104, 111], Storeys::Blank);
    turret(m, 98, 52, 1, 40);
}

/// The roof restaurant: a glass pavilion east of the dome.
fn restaurant(m: &mut Model) {
    for x in 81..=101 {
        for z in 60..=68 {
            let edge = x == 81 || x == 101 || z == 60;
            for y in DECK_Y + 1..=34 {
                if edge {
                    let post = (x - 81) % 4 == 0 && z == 60 || (z - 60) % 4 == 0;
                    m.g.set(x, y, z, b(if post { DECK } else { DOME_GLASS }));
                }
            }
            m.g.set(x, 35, z, Part::Slab(SMOOTH_STONE_SLAB, false));
        }
    }
    for y in DECK_Y + 1..=DECK_Y + 2 {
        m.g.clear(81, y, 68);
    }
}

/// Cells inside the outer walls, two blocks thick, and the courtyard's, one block.
fn indoors(x: i32, z: i32) -> bool {
    let fold = |z: i32| z.min(MIRROR_SUM - z);
    let round =
        |r: i32| (-r..=r).flat_map(move |dx| (-r..=r).map(move |dz| (x + dx, fold(z + dz))));
    round(2).all(|(x, z)| in_plan(x, z) || within(&COURT, x, z))
        && round(1).all(|(x, z)| in_plan(x, z))
}

/// Bays of the hall's inner wall: passages below, windows on the upper floors.
const HALL_BAYS: [(i32, i32); 4] = [(52, 54), (57, 59), (62, 64), (67, 68)];

/// The west hall, open from the main floor to its glass roof.
fn in_hall(x: i32, z: i32) -> bool {
    (18..=34).contains(&x) && z > 50
}

/// The plenary chamber, open from the main floor to the dome's floor.
fn in_chamber(x: i32, z: i32) -> bool {
    (41..=79).contains(&x) && z > 47
}

/// Storey floors, the hall, the plenary chamber under the dome and the rooms along the fronts.
fn interior(m: &mut Model) {
    for x in 0..=115 {
        for z in 0..=68 {
            // The outer walls all stand on the ground layer already.
            if !in_plan(x, z) || m.g.get(x, 0, z).is_some() {
                continue;
            }
            let vestibule = x > 99 && z > 63;
            for y in 1..DECK_Y {
                if let Some(part) = partition(x, y, z) {
                    m.g.cells.entry((x, y, z)).or_insert(part);
                }
            }
            for y in FLOORS {
                let part = match y {
                    15 if in_chamber(x, z) && x < 45 => b(PAVING),
                    15 | 22 if in_hall(x, z) || in_chamber(x, z) => continue,
                    5 | 15 if vestibule => continue,
                    5 if in_chamber(x, z) => b(CARPET),
                    5 => b(PAVING),
                    _ => b(DECK),
                };
                m.g.cells.entry((x, y, z)).or_insert(part);
            }
        }
    }
    chamber(m);
    // The members' stair up from the east portal.
    for k in 1..=SOCLE {
        for z in 66..=68 {
            for y in 1..k {
                m.g.set(104 - k, y, z, SMOOTH);
            }
            m.g.set(104 - k, k, z, stair(MOULDING, Dir::W));
        }
    }
}

/// Inner walls: rooms along the fronts with their doorways, and the plenary chamber's own.
fn partition(x: i32, y: i32, z: i32) -> Option<Part> {
    let floor = *FLOORS.iter().rev().find(|&&f| f <= y)?;
    let west = x.min(2 * AXIS - x);
    let near = |v: i32, at: i32| (v - at).abs() <= 1;
    if z >= 47 && west >= 40 {
        if z > 47 && west > 40 {
            return None;
        }
        let bay = if z == 47 {
            [44, 50, 55, 60].iter().any(|&at| near(west, at))
        } else {
            near(z, 56) || x == 40 && (near(z, 62) || z >= 67)
        };
        let gallery = x == 40 && floor == 15;
        return match y - floor {
            1..=4 if bay && (floor <= SOCLE || gallery) => None,
            1..=4 if bay && floor > SOCLE => Some(WINDOW),
            _ => Some(SMOOTH),
        };
    }
    let (wall, doorway) = if west == 34 && (19..50).contains(&z) {
        (true, near(z, 27) || near(z, 40))
    } else if z == 19 && west > 17 {
        (true, [26, 42, 60].iter().any(|&at| near(west, at)))
    } else if z < 19 && (west == 34 || west == 51) {
        (true, near(z, 12))
    } else {
        (west < 34 && z == 33, near(west, 26))
    };
    (wall && y > floor && !(doorway && y <= floor + 3)).then_some(SMOOTH)
}

/// Seats in arcs round the lectern, the presidium and the federal eagle over it.
fn chamber(m: &mut Model) {
    let floor = SOCLE + 1;
    for x in 42..=76 {
        for z in 49..=68 {
            let (dx, dz) = (73.5 - f64::from(x), 69.0 - f64::from(z) - 0.5);
            let d = dx.hypot(dz);
            let aisle = (dz.atan2(dx) / 0.5 + 0.55).rem_euclid(1.0) * 0.5 * d < 1.5;
            if (9.0..=27.0).contains(&d) && dx > 1.0 && d.rem_euclid(3.0) < 1.0 && !aisle {
                m.g.set(x, floor, z, b(SEAT));
            }
        }
    }
    for z in 65..=68 {
        m.g.set(74, floor, z, SMOOTH);
        m.g.set(76, floor, z, stair(MOULDING, Dir::E));
    }
    m.g.set(72, floor, 68, SMOOTH);
    // Half the eagle, from its middle outward.
    const EAGLE: [&str; 10] = [
        "#......", "##..##.", "#######", "#######", "#######", "####.#.", "###..#.", "##.....",
        "###....", "#.#....",
    ];
    for (row, line) in EAGLE.iter().enumerate() {
        for (i, c) in line.chars().enumerate() {
            if c == '#' {
                m.g.set(79, 21 - row as i32, 68 - i as i32, b(LIGHT_GRAY_CONCRETE));
            }
        }
    }
    for z in 48..=68 {
        m.g.set(44, 16, z, RAILING);
    }
}

/// Two lanes of stairs by the courtyard, from the ground floor to the roof terrace.
fn stairs(m: &mut Model) {
    // Lane, floor, rows of the first step and the climb along z.
    for (x, floor, first, south) in [
        (37, 0, 42, false),
        (40, 5, 30, true),
        (37, 15, 40, false),
        (40, 22, 31, true),
    ] {
        let next = FLOORS.into_iter().find(|&f| f > floor).unwrap_or(DECK_Y);
        let climb = next - floor;
        let row = |k: i32| if south { first + k - 1 } else { first - k + 1 };
        for k in 1..=climb {
            let open = floor + k + 3 >= next;
            for xx in x..=x + 1 {
                if open {
                    m.g.clear(xx, next, row(k));
                }
                m.g.set(xx, floor + k - 1, row(k), SMOOTH);
                let up = if south { Dir::S } else { Dir::N };
                m.g.set(xx, floor + k, row(k), stair(MOULDING, up));
            }
            if open {
                for xx in [x - 1, x + 2] {
                    m.g.set(xx, next + 1, row(k), RAILING);
                }
            }
        }
        let foot = row((climb - 4).max(1))
            + if climb > 4 {
                0
            } else if south {
                -1
            } else {
                1
            };
        for xx in x - 1..=x + 2 {
            m.g.set(xx, next + 1, foot, RAILING);
        }
    }
    for x in 39..=42 {
        for z in 30..=39 {
            for y in DECK_Y + 1..=33 {
                if x == 39 || x == 42 || z == 30 {
                    m.g.set(
                        x,
                        y,
                        z,
                        b(if z == 30 && (x == 39 || x == 42) {
                            DECK
                        } else {
                            DOME_GLASS
                        }),
                    );
                }
            }
            m.g.set(x, 34, z, Part::Slab(SMOOTH_STONE_SLAB, false));
        }
    }
}

/// Hidden lamps through every room, off the walls.
fn lights(m: &mut Model) {
    for x in (18..=102).step_by(6) {
        for z in (6..=132).step_by(6) {
            if !indoors(x, z) {
                continue;
            }
            for y in [3, 9, 18, 25, 32] {
                let free =
                    (-1..=1).all(|dx| (-1..=1).all(|dz| m.g.get(x + dx, y, z + dz).is_none()));
                let roofed = (y + 1..=36).any(|yy| m.g.get(x, yy, z).is_some());
                if free && roofed {
                    m.g.set(x, y, z, b(LIGHT));
                }
            }
        }
    }
}

/// Black, red and gold, the tall glass picture in the west hall.
fn colours(m: &mut Model) {
    for (y0, block) in [
        (8, YELLOW_CONCRETE),
        (14, RED_CONCRETE),
        (20, BLACK_CONCRETE),
    ] {
        m.g.fill((25, 27), (y0, y0 + 5), (51, 51), b(block));
    }
}

/// Height of the dome's skin at radius `d`, if it covers that ring.
fn dome_height(d: f64) -> Option<f64> {
    (d <= DOME_R).then(|| f64::from(DOME_BASE) + DOME_H * (1.0 - (d / DOME_R).powi(2)).sqrt())
}

/// Foster's dome: glass between grey ribs and rings, two ramps and the mirror cone inside.
fn dome(m: &mut Model) {
    let inside = |x: f64, y: f64, z: f64| -> bool {
        let d = (x - DOME_X).hypot(z - DOME_Z);
        dome_height(d).is_some_and(|h| y < h)
    };
    let (x0, x1) = ((DOME_X - DOME_R) as i32 - 1, (DOME_X + DOME_R) as i32 + 1);
    let (z0, z1) = ((DOME_Z - DOME_R) as i32 - 1, (DOME_Z + DOME_R) as i32 + 1);
    let top = DOME_BASE + DOME_H as i32;
    for x in x0..=x1 {
        for z in z0..=z1 {
            let (cx, cz) = (f64::from(x) + 0.5, f64::from(z) + 0.5);
            let d = (cx - DOME_X).hypot(cz - DOME_Z);
            // Floor of the dome: stone round the glass over the plenary hall.
            if d < DOME_R {
                let floor = if d < 12.0 { b(SKYLIGHT) } else { b(DECK) };
                m.g.set(x, DECK_Y, z, floor);
            }
            for y in DOME_BASE..=top {
                let cy = f64::from(y) + 0.5;
                if !inside(cx, cy, cz) || d < 4.0 {
                    continue;
                }
                // Skin where a cell beside it, or beside the cell above, is outside, so the
                // flat crown has no gaps between its layers.
                let around = [(1.0, 0.0), (-1.0, 0.0), (0.0, 1.0), (0.0, -1.0), (0.0, 0.0)];
                let rim = |up: f64| {
                    around
                        .iter()
                        .any(|&(dx, dz)| !inside(cx + dx, cy + up, cz + dz))
                };
                if !rim(0.0) && !rim(1.0) {
                    continue;
                }
                let angle = (cz - DOME_Z).atan2(cx - DOME_X);
                // Every other rib ends where they would close up.
                let step = std::f64::consts::TAU / if d > 11.0 { 24.0 } else { 12.0 };
                let off = (angle / step - (angle / step).round()).abs() * step * d;
                let ring = (y - DOME_BASE) % 4 == 0 && rim(0.0) || d < 5.0;
                let part = if ring {
                    DOME_RING
                } else if off < 0.5 {
                    DOME_FRAME
                } else {
                    DOME_GLASS
                };
                m.g.set(x, y, z, b(part));
            }
        }
    }
    ramps(m);
    cone(m);
    // The way in from the terrace, and one out to the restaurant.
    for z in 67..=70 {
        for x in [41, 42, 78, 79] {
            for y in DECK_Y + 1..=DECK_Y + 3 {
                m.g.clear(x, y, z);
            }
        }
    }
}

/// The two ramps winding up inside the skin from the floor to the platform, half a turn apart.
fn ramps(m: &mut Model) {
    use std::f64::consts::{PI, TAU};
    let (bottom, platform) = (f64::from(DOME_BASE), 46.0);
    let turns = 1.5;
    for x in 40..=80 {
        for z in 49..=89 {
            let (dx, dz) = (f64::from(x) + 0.5 - DOME_X, f64::from(z) + 0.5 - DOME_Z);
            // Both start beside the doors at either end of the axis.
            for start in [0.4, PI + 0.4] {
                let mut wound = (dz.atan2(dx) - start).rem_euclid(TAU);
                while wound <= turns * TAU {
                    let h = bottom + wound / (turns * TAU) * (platform - bottom);
                    // Headroom under the skin, which leans in over the ramp.
                    let from_skin = dome_height_inverse(h + 3.0) - dx.hypot(dz);
                    if (0.9..3.6).contains(&from_skin) {
                        let upper = h - h.floor() >= 0.5;
                        m.g.set(x, h.floor() as i32, z, Part::Slab(RAMP, upper));
                    }
                    wound += TAU;
                }
            }
        }
    }
    // The viewing platform under the open crown.
    let y = platform as i32;
    for x in 40..=80 {
        for z in 49..=89 {
            let d = (f64::from(x) + 0.5 - DOME_X).hypot(f64::from(z) + 0.5 - DOME_Z);
            // Left open where a ramp comes up.
            let ramp = (y - 3..y).any(|yy| m.g.get(x, yy, z).is_some());
            if (2.0..dome_height_inverse(platform) - 1.0).contains(&d) && !ramp {
                m.g.set(x, y, z, Part::Slab(RAMP, false));
            }
        }
    }
}

/// Radius of the dome's skin at height `h`.
fn dome_height_inverse(h: f64) -> f64 {
    let t = ((h - f64::from(DOME_BASE)) / DOME_H).clamp(0.0, 1.0);
    DOME_R * (1.0 - t * t).sqrt()
}

/// The mirror cone, narrow at the plenary hall's glass ceiling and widening up to the platform.
fn cone(m: &mut Model) {
    for y in DOME_BASE..=47 {
        let t = f64::from(y - DOME_BASE) / 16.0;
        let r = if y >= 46 {
            2.0
        } else {
            1.6 + (t * 4.0).floor() * 1.2
        };
        for x in 50..=70 {
            for z in 59..=79 {
                let d = (f64::from(x) + 0.5 - DOME_X).hypot(f64::from(z) + 0.5 - DOME_Z);
                if d <= r && d > r - 1.2 {
                    m.g.set(x, y, z, b(MIRROR));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::brandenburger_tor::on_foot;
    use super::*;

    #[test]
    fn the_dome_crowns_it() {
        let model = build();
        let top = model.voxels.iter().map(|v| v.1).max();
        assert_eq!(top, Some(52));
        let (x, z) = (ANCHOR.0 as i16, ANCHOR.1 as i16);
        assert!(model
            .voxels
            .iter()
            .filter(|v| v.1 == 52)
            .all(|v| (v.0 - x).abs() < 8 && (v.2 - z).abs() < 8));
        assert!(model.voxels.iter().all(|v| v.1 >= 0));
        assert!(model.palette.iter().all(|p| p.block.id() < 256));
    }

    #[test]
    fn north_front_and_dome_mirror_about_the_axis() {
        let model = build();
        let blocks: std::collections::HashMap<(i16, i16, i16), Block> = model
            .voxels
            .iter()
            .map(|v| ((v.0, v.1, v.2), model.palette[v.3 as usize].block))
            .collect();
        // Everything up to the courtyard, and the dome's glass above the ramps, which wind one way.
        for (&(x, y, z), &block) in &blocks {
            let front = z <= 21 + SHIFT_Z as i16;
            let dome = y > 46 && (block == DOME_GLASS || block == DOME_FRAME);
            if front || dome {
                let mirrored = blocks.get(&(2 * AXIS as i16 - x, y, z));
                assert_eq!(mirrored, Some(&block), "{x},{y},{z}");
            }
        }
    }

    #[test]
    fn stone_floors_and_doors_not_grass_inside() {
        let model = build();
        let at = |v: &(i16, i16, i16, u8)| (i32::from(v.0), i32::from(v.1), i32::from(v.2));
        let cells: std::collections::HashMap<_, Block> = model
            .voxels
            .iter()
            .map(|v| (at(v), model.palette[v.3 as usize].block))
            .collect();
        for x in 0..=115 {
            for z in 0..=MIRROR_SUM {
                if in_plan(x, z.min(MIRROR_SUM - z)) || within(&COURT, x, z) {
                    assert!(
                        cells.contains_key(&(x, 0, z + SHIFT_Z)),
                        "open ground {x},{z}"
                    );
                }
            }
        }
        let doors = |x: i32, y: i32| {
            let half = |up: i32, block: Block| {
                (0..=MIRROR_SUM)
                    .filter(|&z| cells.get(&(x, y + up, z)) == Some(&block))
                    .count()
            };
            let lower = half(0, DARK_OAK_DOOR_LOWER);
            assert_eq!(lower, half(1, DARK_OAK_DOOR_UPPER));
            lower
        };
        assert_eq!(doors(17, SOCLE + 1), 6, "the portico's three double doors");
        assert_eq!(doors(110, 1), 2, "the east portal");
        let pair = |x: i32, z: i32| {
            cells.get(&(x, 1, z)) == Some(&DARK_OAK_DOOR_LOWER)
                && cells.get(&(x, 2, z)) == Some(&DARK_OAK_DOOR_UPPER)
        };
        let south = |z: i32| MIRROR_SUM - z + SHIFT_Z;
        for z in [5 + SHIFT_Z, south(5)] {
            assert!(pair(59, z) && pair(61, z), "north and south portals");
        }
        assert!(
            pair(45, 34 + SHIFT_Z) && pair(45, south(34)),
            "the courtyards"
        );
    }

    #[test]
    fn the_inscription_is_a_sunk_band() {
        let model = build();
        let has = |x: i32, y: i32, z: i32| {
            let at = (x as i16, y as i16, (z + SHIFT_Z) as i16);
            model.voxels.iter().any(|v| (v.0, v.1, v.2) == at)
        };
        let y = ARCHITRAVE + 1;
        for z in [60, 68, 69, MIRROR_SUM - 60] {
            assert!(!has(8, y, z) && has(9, y, z), "{z}");
            assert!(has(8, y - 1, z) && has(8, y + 1, z), "{z}");
        }
        assert!(has(8, y, 59) && has(8, y, MIRROR_SUM - 59));
    }

    #[test]
    fn a_pole_stands_on_every_tower() {
        let model = build();
        let mut poles = std::collections::BTreeMap::new();
        for v in &model.voxels {
            if model.palette[v.3 as usize].block == IRON_BARS {
                poles.entry((v.0, v.2)).or_insert_with(Vec::new).push(v.1);
            }
        }
        assert_eq!(poles.len(), 4);
        for (at, mut layers) in poles {
            layers.sort_unstable();
            assert_eq!(layers, (40..=48).collect::<Vec<i16>>(), "{at:?}");
        }
    }

    #[test]
    fn the_forecourt_leads_to_every_floor_and_up_the_dome() {
        let seen = on_foot(&build(), 0, (0, 0, 70));
        for (what, x, y2, z) in [
            ("hall", 26, 12, 60),
            ("chamber", 60, 12, 55),
            ("gallery", 42, 32, 60),
            ("ground floor", 26, 2, 30),
            ("upper floor", 26, 32, 28),
            ("top floor", 26, 46, 28),
            ("roof terrace", 37, 60, 60),
            ("tower", 25, 60, 10),
            ("dome", 50, 60, 60),
            ("platform", 60, 93, 62),
        ] {
            assert!(seen.contains(&(x, y2, z)), "{what}");
        }
    }

    #[test]
    fn four_towers_rise_to_41_metres() {
        let model = build();
        let top = |x0: i16, z0: i16| {
            model
                .voxels
                .iter()
                .filter(|v| (x0..x0 + 15).contains(&v.0) && (z0..z0 + 15).contains(&v.2))
                .filter(|v| model.palette[v.3 as usize].block != IRON_BARS)
                .map(|v| v.1)
                .max()
        };
        let z = 4 + SHIFT_Z as i16;
        let south = (MIRROR_SUM - 18) as i16 + SHIFT_Z as i16;
        for (x, z) in [(18, z), (88, z), (18, south), (88, south)] {
            assert_eq!(top(x, z), Some(40), "tower at {x},{z}");
        }
    }
}
