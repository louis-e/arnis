//! A pool of the National September 11 Memorial at one block per metre: the bronze parapet, the
//! weir behind it, falls of 30 feet into the pool and 20 more into the central void. The plan is
//! the mapped outlines, both pools alike; the drops are the memorial's own figures.

use std::collections::BTreeMap;
use std::f64::consts::SQRT_2;

use super::schematic::PalettizedSchematic;
use crate::block_definitions::*;
use crate::element_processing::structure_kit::with_props;

/// Bearing of the pools' sides in degrees east of north.
const BEARING_DEG: f64 = 29.12;

/// Half sides in metres: the brink the falls drop from, the void's lip and the void.
const BRINK: f64 = 27.1;
const LIP: f64 = 7.45;
const VOID: f64 = 6.3;
/// Width of a curtain of falling water.
const FALLS: f64 = 1.0;
/// The parapet's centre line, its width and how far the cut across each corner reaches in.
const PARAPET: f64 = 29.33;
const PARAPET_WIDTH: f64 = 1.0;
const CHAMFER: f64 = 1.73;

/// Blocks from the weir down to the pool and from the pool down to the water in the void.
const FALL: i32 = 9;
const VOID_FALL: i32 = 6;

/// Model layer of the plaza; the void's floor is layer 0.
const PLAZA: i32 = FALL + VOID_FALL + 1;
/// Model layer just above the plaza.
pub const GROUND: i32 = PLAZA + 1;

/// Grid side and centre of the drawing square to the pool, and of the one square to north.
pub const SQUARE_SIDE: i32 = 62;
pub const NORTH_SIDE: i32 = 84;

/// Dark granite of the walls, the black floors seen through the water, the void's stone lip.
const WALL: Block = POLISHED_BLACKSTONE;
const FLOOR: Block = BLACK_CONCRETE;
const LIP_STONE: Block = POLISHED_DEEPSLATE;
/// The bronze name panels, sloping up toward the water, on their plinth.
const PANEL: Block = POLISHED_BLACKSTONE_BRICK_STAIRS;
const PLINTH: Block = POLISHED_BLACKSTONE;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Part {
    Parapet,
    /// The channel behind the parapet the water leaves over the brink.
    Weir,
    Falls,
    Pool,
    Lip,
    VoidFalls,
    Void,
}

/// The part at `u`, `v` metres from the pool's centre along its sides, if the pool reaches it.
/// A drawing turned against the grid widens its thin rings `k` times so each stays unbroken.
fn part(u: f64, v: f64, k: f64) -> Option<Part> {
    let (a, s) = (u.abs().max(v.abs()), u.abs() + v.abs());
    let half = PARAPET_WIDTH * k / 2.0;
    let cut = 2.0 * PARAPET - CHAMFER;
    if a >= PARAPET + half || s > cut + half * SQRT_2 {
        return None;
    }
    Some(if a >= PARAPET - half || s >= cut - half * SQRT_2 {
        Part::Parapet
    } else if a >= BRINK {
        Part::Weir
    } else if a >= BRINK - FALLS * k {
        Part::Falls
    } else if a >= VOID + (LIP - VOID).max(k) {
        Part::Pool
    } else if a >= VOID {
        Part::Lip
    } else if a >= VOID - FALLS * k {
        Part::VoidFalls
    } else {
        Part::Void
    })
}

/// The pool drawn square to its own sides, for a world turned to the street grid.
pub fn build_square() -> PalettizedSchematic {
    draw(SQUARE_SIDE, 0.0)
}

/// The pool drawn square to north.
pub fn build() -> PalettizedSchematic {
    draw(NORTH_SIDE, BEARING_DEG)
}

fn draw(side: i32, bearing_deg: f64) -> PalettizedSchematic {
    let (sin, cos) = bearing_deg.to_radians().sin_cos();
    // A band of cells crossing the grid at a slant stays joined by faces this many times wider.
    let k = sin.abs() + cos.abs();
    let centre = f64::from(side) / 2.0;
    let mut slots: BTreeMap<String, u8> = BTreeMap::new();
    let mut palette: Vec<BlockWithProperties> = Vec::new();
    let mut voxels: Vec<(i16, i16, i16, u8)> = Vec::new();
    let mut put = |x: i32, y: i32, z: i32, block: BlockWithProperties| {
        let key = format!("{}{:?}", block.block.id(), block.properties);
        let slot = *slots.entry(key).or_insert_with(|| {
            palette.push(block);
            u8::try_from(palette.len() - 1).expect("the pool uses few blocks")
        });
        voxels.push((x as i16, y as i16, z as i16, slot));
    };
    let simple = BlockWithProperties::simple;
    let water = |level: &str| with_props(WATER, &[("level", level)]);
    for z in 0..side {
        for x in 0..side {
            let (dx, dz) = (f64::from(x) + 0.5 - centre, f64::from(z) + 0.5 - centre);
            // Along the sides: the bearing east of north, and a quarter turn on.
            let (u, v) = (dx * sin - dz * cos, dx * cos + dz * sin);
            let Some(part) = part(u, v, k) else {
                continue;
            };
            match part {
                Part::Parapet => {
                    put(x, PLAZA, z, simple(PLINTH));
                    put(x, PLAZA + 1, z, panel(dx, dz, u, v, sin, cos));
                }
                Part::Weir => {
                    put(x, PLAZA, z, simple(WATER));
                    for y in PLAZA - FALL - 1..PLAZA {
                        put(x, y, z, simple(WALL));
                    }
                }
                Part::Falls => {
                    put(x, PLAZA, z, water("1"));
                    for y in PLAZA - FALL + 1..PLAZA {
                        put(x, y, z, water("8"));
                    }
                    put(x, PLAZA - FALL, z, simple(WATER));
                    put(x, PLAZA - FALL - 1, z, simple(FLOOR));
                }
                Part::Pool => {
                    put(x, PLAZA - FALL, z, simple(WATER));
                    put(x, PLAZA - FALL - 1, z, simple(FLOOR));
                }
                Part::Lip => {
                    put(x, PLAZA - FALL, z, simple(WATER));
                    put(x, PLAZA - FALL - 1, z, simple(LIP_STONE));
                    for y in 0..PLAZA - FALL - 1 {
                        put(x, y, z, simple(WALL));
                    }
                }
                Part::VoidFalls => {
                    put(x, PLAZA - FALL, z, water("1"));
                    for y in 2..PLAZA - FALL {
                        put(x, y, z, water("8"));
                    }
                    put(x, 1, z, simple(WATER));
                    put(x, 0, z, simple(FLOOR));
                }
                Part::Void => {
                    put(x, 1, z, simple(WATER));
                    put(x, 0, z, simple(FLOOR));
                }
            }
        }
    }
    PalettizedSchematic {
        width: side,
        length: side,
        palette,
        voxels,
    }
}

/// A name panel, its high side toward the water: the side of the pool the cell is on, turned to
/// the nearest compass point.
fn panel(dx: f64, dz: f64, u: f64, v: f64, sin: f64, cos: f64) -> BlockWithProperties {
    // Toward the centre along the pool's axis the cell lies farthest out on.
    let (tx, tz) = if u.abs() >= v.abs() {
        (-u.signum() * sin, u.signum() * cos)
    } else {
        (-v.signum() * cos, -v.signum() * sin)
    };
    debug_assert!(tx * dx + tz * dz <= 0.0);
    let facing = if tx.abs() >= tz.abs() {
        if tx > 0.0 {
            "east"
        } else {
            "west"
        }
    } else if tz > 0.0 {
        "south"
    } else {
        "north"
    };
    with_props(PANEL, &[("facing", facing), ("half", "bottom")])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn layers_at(model: &PalettizedSchematic, x: i32, z: i32) -> Vec<(i32, &BlockWithProperties)> {
        let mut out: Vec<(i32, &BlockWithProperties)> = model
            .voxels
            .iter()
            .filter(|v| i32::from(v.0) == x && i32::from(v.2) == z)
            .map(|v| (i32::from(v.1), &model.palette[v.3 as usize]))
            .collect();
        out.sort_by_key(|l| l.0);
        out
    }

    fn prop(b: &BlockWithProperties, key: &str) -> Option<String> {
        match b.properties.as_deref() {
            Some(fastnbt::Value::Compound(map)) => match map.get(key) {
                Some(fastnbt::Value::String(s)) => Some(s.clone()),
                _ => None,
            },
            _ => None,
        }
    }

    fn level(b: &BlockWithProperties) -> Option<String> {
        prop(b, "level")
    }

    #[test]
    fn the_square_drawing_has_the_mapped_sides() {
        let model = build_square();
        let c = SQUARE_SIDE / 2;
        let row: Vec<Option<Part>> = (0..SQUARE_SIDE)
            .map(|x| part(f64::from(x) + 0.5 - f64::from(c), 0.5, 1.0))
            .collect();
        let count = |p: Part| row.iter().filter(|&&q| q == Some(p)).count();
        // 54 m from brink to brink, a 12 m void in a 14 m lip, a block of weir on each side.
        assert_eq!(count(Part::Parapet), 2);
        assert_eq!(count(Part::Weir), 4);
        assert_eq!(count(Part::Falls), 2);
        assert_eq!(count(Part::Lip), 2);
        assert_eq!(count(Part::VoidFalls), 2);
        assert_eq!(count(Part::Void), 10);
        assert_eq!(count(Part::Pool), 38);
        assert!(model
            .voxels
            .iter()
            .all(|v| (0..SQUARE_SIDE).contains(&i32::from(v.0))));
    }

    #[test]
    fn the_water_falls_nine_blocks_then_six_more() {
        let model = build_square();
        let c = SQUARE_SIDE / 2;
        // A cell of the falls on the west side and one of the falls into the void.
        let falls = layers_at(&model, c - 27, c);
        let surface = falls
            .iter()
            .find(|l| level(l.1).is_none() && l.1.block == WATER);
        assert_eq!(surface.map(|l| l.0), Some(PLAZA - FALL));
        let falling = falls
            .iter()
            .filter(|l| level(l.1).as_deref() == Some("8"))
            .count();
        assert_eq!(falling, FALL as usize - 1);
        let void = layers_at(&model, c - 6, c);
        let bottom = void
            .iter()
            .find(|l| level(l.1).is_none() && l.1.block == WATER);
        assert_eq!(bottom.map(|l| l.0), Some(PLAZA - FALL - VOID_FALL));
        assert_eq!((void[0].0, void[0].1.block), (0, FLOOR));
    }

    // Each ring closes: no weir cell opens onto the plaza, no pool cell onto the weir, no void cell
    // onto the pool, so nothing runs off between cells meeting at a corner.
    #[test]
    fn each_ring_is_unbroken_in_both_drawings() {
        for (side, bearing) in [(SQUARE_SIDE, 0.0), (NORTH_SIDE, BEARING_DEG)] {
            let (sin, cos) = f64::to_radians(bearing).sin_cos();
            let k = sin.abs() + cos.abs();
            let centre = f64::from(side) / 2.0;
            let at = |x: i32, z: i32| {
                let (dx, dz) = (f64::from(x) + 0.5 - centre, f64::from(z) + 0.5 - centre);
                part(dx * sin - dz * cos, dx * cos + dz * sin, k)
            };
            for z in 0..side {
                for x in 0..side {
                    let Some(here) = at(x, z) else {
                        continue;
                    };
                    let barred: &[Option<Part>] = match here {
                        Part::Weir => &[None],
                        Part::Pool => &[Some(Part::Weir), Some(Part::Parapet), None],
                        Part::Void => &[Some(Part::Lip), Some(Part::Pool)],
                        _ => &[],
                    };
                    for (nx, nz) in [(x + 1, z), (x - 1, z), (x, z + 1), (x, z - 1)] {
                        let next = at(nx, nz);
                        assert!(
                            !barred.contains(&next),
                            "{here:?} at {x},{z} meets {next:?}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn the_panels_slope_up_toward_the_water() {
        let model = build_square();
        let c = SQUARE_SIDE / 2;
        for (x, z, facing) in [
            (c - 30, c, "east"),
            (c + 29, c, "west"),
            (c, c - 30, "south"),
            (c, c + 29, "north"),
        ] {
            let top = layers_at(&model, x, z).last().map(|l| l.1.clone()).unwrap();
            assert_eq!(top.block, PANEL, "at {x},{z}");
            assert_eq!(prop(&top, "facing").as_deref(), Some(facing), "at {x},{z}");
        }
    }

    #[test]
    fn the_drawing_square_to_north_turns_the_same_pool() {
        let square = build_square();
        let north = build();
        let count = |m: &PalettizedSchematic, b: Block| {
            m.voxels
                .iter()
                .filter(|v| m.palette[v.3 as usize].block == b)
                .count() as f64
        };
        let columns = |m: &PalettizedSchematic| {
            let cells: std::collections::HashSet<(i16, i16)> =
                m.voxels.iter().map(|v| (v.0, v.2)).collect();
            cells.len() as f64
        };
        // Rasterised at a turn the pool keeps its footprint and floor within a few percent.
        for (what, a, b) in [
            ("footprint", columns(&square), columns(&north)),
            ("floor", count(&square, FLOOR), count(&north, FLOOR)),
        ] {
            assert!((a - b).abs() / a < 0.06, "{what}: {a} against {b}");
        }
        let reach = north
            .voxels
            .iter()
            .map(|v| (i32::from(v.0), i32::from(v.2)))
            .flat_map(|(x, z)| [x, z, NORTH_SIDE - 1 - x, NORTH_SIDE - 1 - z])
            .min()
            .unwrap();
        assert!(reach > 0, "the turned pool touches the edge of its grid");
    }
}
