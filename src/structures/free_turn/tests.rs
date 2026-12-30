use super::*;
use crate::structures::schematic::{read_cells, test_schem};
use std::collections::HashSet;

/// The filled cells by place, as state strings with their states in order.
fn by_place(cells: &Cells) -> HashMap<Cell, String> {
    let states: Vec<String> = cells
        .states
        .iter()
        .map(|s| State::read(s).to_string())
        .collect();
    let voxels = cells.voxels.iter();
    voxels
        .map(|&(x, y, z, s)| {
            let [ox, oy, oz] = cells.origin;
            let at = (i32::from(x) - ox, i32::from(y) - oy, i32::from(z) - oz);
            (at, states[usize::from(s)].clone())
        })
        .collect()
}

/// Lines of `file.schem x y z degrees other.schem x y z` from the file the variable names.
fn cases() -> Vec<(Cells, f64, String, [i32; 3])> {
    let list = std::env::var("ARNIS_TURN_CASES").expect("ARNIS_TURN_CASES names the cases");
    let list = std::fs::read_to_string(list).unwrap();
    let origin = |w: &[&str]| [0, 1, 2].map(|i| w[i].parse().unwrap());
    list.lines()
        .map(|line| {
            let w: Vec<&str> = line.split_whitespace().collect();
            let cells = read_cells(&std::fs::read(w[0]).unwrap(), origin(&w[1..4]));
            let to = w.get(6..9).map_or([0; 3], origin);
            (cells, w[4].parse().unwrap(), w[5].to_string(), to)
        })
        .collect()
}

#[test]
#[ignore = "by hand: compares with drawings the reference tool turned, named in ARNIS_TURN_CASES"]
fn the_move_agrees_with_its_reference() {
    let mut differ = 0;
    for (cells, degrees, expected, origin) in cases() {
        let started = std::time::Instant::now();
        let got = moved(cells, degrees);
        let took = started.elapsed();
        let want = read_cells(&std::fs::read(&expected).unwrap(), origin);
        assert_eq!(
            (got.size, got.origin),
            (want.size, want.origin),
            "{expected}"
        );
        let (got, want) = (by_place(&got), by_place(&want));
        let mut off: Vec<_> = want
            .iter()
            .filter(|(at, s)| got.get(*at) != Some(*s))
            .map(|(at, s)| (*at, Some(s), got.get(at)))
            .chain(
                got.iter()
                    .filter(|(at, _)| !want.contains_key(*at))
                    .map(|(at, s)| (*at, None, Some(s))),
            )
            .collect();
        off.sort_unstable();
        println!(
            "{expected}: {} cells, {} differ, {took:?}",
            want.len(),
            off.len()
        );
        for (at, want, got) in off.iter().take(6) {
            println!("  {at:?}: {want:?}, here {got:?}");
        }
        // At 45 degrees either corner of a diagonal step is as near, and the reference takes
        // one by its rounding: what is missing here stands across that corner.
        let corner = |&((x, y, z), a, b): &(Cell, Option<&String>, Option<&String>)| {
            let kind = |s: Option<&String>| s.map(|s| s.split('[').next().unwrap().to_string());
            let across = |m: &&(Cell, Option<&String>, Option<&String>)| {
                let ((p, q, r), c, d) = **m;
                (p - x).abs() == 1
                    && q == y
                    && (r - z).abs() == 1
                    && kind(c) == kind(b)
                    && kind(d) == kind(a)
            };
            a.is_none() != b.is_none() && off.iter().any(|m| across(&m))
        };
        let ties: HashSet<Cell> = off.iter().filter(|m| corner(m)).map(|m| m.0).collect();
        let joined = |&((x, y, z), a, b): &(Cell, Option<&String>, Option<&String>)| {
            let beside = BESIDE
                .iter()
                .any(|(dx, dz)| ties.contains(&(x + dx, y, z + dz)));
            a.is_some() && b.is_some() && beside
        };
        let tied = |m: &&(Cell, Option<&String>, Option<&String>)| {
            degrees == 45.0 && (ties.contains(&m.0) || joined(m))
        };
        differ += off.iter().filter(|m| !tied(m)).count();
    }
    assert_eq!(differ, 0);
}

#[test]
#[ignore = "by hand: turns the drawings named in ARNIS_TURN_CASES, to look at them"]
fn write_turned_drawings() {
    for (cells, degrees, out, _) in cases() {
        let started = std::time::Instant::now();
        let got = turned(cells, degrees);
        let [ox, oy, oz] = got.origin;
        println!(
            "{out} {ox} {oy} {oz} {:?} {:?}",
            got.size,
            started.elapsed()
        );
        let filled: Vec<([i16; 3], &str)> = got
            .voxels
            .iter()
            .map(|&(x, y, z, s)| ([x, y, z], got.states[usize::from(s)].as_str()))
            .collect();
        std::fs::write(out, test_schem(got.size.map(|s| s as i16), &filled)).unwrap();
    }
}

const ANGLES: [f64; 12] = [
    -90.0, -45.1, -30.0, -3.1, 3.1, 10.0, 20.0, 33.7, 44.9, 45.0, 89.0, 135.0,
];
const BRICKS: &str = "minecraft:bricks";

/// Cells of `size` about `origin` from places and states.
fn drawn(size: [i32; 3], origin: [i32; 3], filled: &[(Cell, &str)]) -> Cells {
    let mut states: Vec<String> = Vec::new();
    let voxels = filled
        .iter()
        .map(|&((x, y, z), state)| {
            let slot = states.iter().position(|s| s == state).unwrap_or_else(|| {
                states.push(state.to_string());
                states.len() - 1
            });
            (x as i16, y as i16, z as i16, slot as u16)
        })
        .collect();
    Cells {
        size,
        origin,
        states,
        voxels,
        shared: Vec::new(),
    }
}

/// The walls of a house of `w` by `l`, `h` high.
fn ring(w: i32, h: i32, l: i32) -> Vec<(Cell, &'static str)> {
    let all = (0..h).flat_map(|y| (0..w).flat_map(move |x| (0..l).map(move |z| (x, y, z))));
    all.filter(|&(x, _, z)| x == 0 || z == 0 || x == w - 1 || z == l - 1)
        .map(|at| (at, BRICKS))
        .collect()
}

/// Per layer how many columns of air the open air round the box does not reach.
fn shut_in(cells: &Cells) -> Vec<usize> {
    let [w, h, l] = cells.size;
    let mut grid = Grid::new(w, h, l);
    for &(x, y, z, s) in &cells.voxels {
        grid.set((x.into(), y.into(), z.into()), s + 1);
    }
    let (mut open, mut todo) = (Vec::new(), Vec::new());
    (0..h)
        .map(|y| {
            grid.open_air(y, &mut open, &mut todo);
            let all = (0..w).flat_map(|x| (0..l).map(move |z| (x, z)));
            all.filter(|&(x, z)| {
                grid.get((x, y, z)) == AIR && grid.at(x, z).is_some_and(|at| !open[at])
            })
            .count()
        })
        .collect()
}

fn named<'a>(cells: &'a Cells, part: &'a str) -> impl Iterator<Item = (Cell, State)> + 'a {
    let voxels = cells.voxels.iter();
    voxels
        .map(|&(x, y, z, s)| {
            let state = State::read(&cells.states[usize::from(s)]);
            ((x.into(), y.into(), z.into()), state)
        })
        .filter(move |(_, state)| state.name.contains(part))
}

#[test]
fn every_column_gets_one_cell_of_its_own() {
    for degrees in ANGLES {
        let (_, rest) = split(degrees);
        assert!(rest.abs() <= 45.0, "{degrees}");
        let shear = Shear::new(rest);
        let mut taken = HashSet::new();
        for a in -90..=90 {
            for b in -90..=90 {
                assert!(taken.insert(shear.cell((a, b))), "{degrees}: {a} {b}");
            }
        }
    }
}

// The planned steps move whole rows, so they keep every column as well.
#[test]
fn planned_steps_lose_no_column_and_stay_near_the_true_line() {
    let mut filled = ring(41, 6, 23);
    filled.retain(|&((x, y, z), _)| !(z == 22 && (2..4).contains(&y) && x % 5 > 2));
    for x in (0..41).filter(|x| x % 5 > 2) {
        filled.extend([
            ((x, 2, 22), "minecraft:glass"),
            ((x, 3, 22), "minecraft:glass"),
        ]);
    }
    for degrees in ANGLES {
        let cells = drawn([41, 6, 23], [7, 0, 11], &filled);
        let (source, palette, shear) = quartered_and_rest(&cells, degrees);
        let image = steps::plan(&source, split(degrees).1, &palette);
        let taken: HashSet<Column> = image.iter().copied().collect();
        assert_eq!(taken.len(), image.len(), "{degrees}");
        let (w, [ox, _, oz]) = (source.grid.width, source.origin);
        for (i, to) in image.iter().enumerate() {
            let (x, z) = (i as i32 % w, i as i32 / w);
            let (a, b) = shear.exact(f64::from(x - ox), f64::from(z - oz));
            let off = (f64::from(to.0) - a).hypot(f64::from(to.1) - b);
            assert!(off < 3.0, "{degrees}: {off}");
        }
    }
}

#[test]
fn planned_steps_go_beside_the_windows() {
    let mut filled = ring(61, 6, 31);
    filled.retain(|&((x, y, z), _)| !(z == 30 && (1..5).contains(&y) && x % 6 > 3));
    for x in (0..61).filter(|x| x % 6 > 3) {
        filled.extend((1..5).map(|y| ((x, y, 30), "minecraft:glass")));
    }
    let cut = |degrees: f64, planned: bool| {
        let cells = drawn([61, 6, 31], [0, 0, 0], &filled);
        let (source, palette, shear) = quartered_and_rest(&cells, degrees);
        let bare = (0..31).flat_map(|z| (0..61).map(move |x| (x, z)));
        let image = match planned {
            true => steps::plan(&source, split(degrees).1, &palette),
            false => bare.map(|c| shear.cell(c)).collect(),
        };
        Moving::new(source, image, Vec::new(), palette).cut_openings()
    };
    for degrees in [8.0, 14.0, 20.0] {
        let (bare, planned) = (cut(degrees, false), cut(degrees, true));
        assert!(planned * 3 <= bare, "{degrees}: {planned} of {bare}");
    }
}

#[test]
fn a_closed_ring_and_a_floor_stay_closed() {
    for degrees in ANGLES {
        for turn in [moved, turned] {
            let cells = drawn([31, 3, 17], [3, 0, 2], &ring(31, 3, 17));
            let got = turn(cells, degrees);
            for (y, shut) in shut_in(&got).into_iter().enumerate() {
                assert!(shut > 350, "{degrees}, layer {y}: {shut}");
            }
            let mut floor = ring(25, 2, 19);
            floor.extend((1..24).flat_map(|x| (1..18).map(move |z| ((x, 0, z), BRICKS))));
            let got = turn(drawn([25, 2, 19], [0, 0, 0], &floor), degrees);
            assert_eq!(shut_in(&got)[0], 0, "{degrees}: a hole in the floor");
        }
    }
}

// Glass that meets the wall only across a corner, and a wall a layer over the edge of a ledge.
#[test]
fn walls_that_meet_only_along_an_edge_stay_closed() {
    for degrees in ANGLES {
        let mut filled = ring(21, 3, 15);
        filled.retain(|&((x, _, z), _)| !(z == 14 && (6..=14).contains(&x)));
        filled.extend((0..3).flat_map(|y| (6..=14).map(move |x| ((x, y, 13), "minecraft:glass"))));
        let got = turned(drawn([21, 3, 15], [0, 0, 0], &filled), degrees);
        assert!(shut_in(&got).into_iter().all(|n| n > 150), "{degrees}");
    }
}

#[test]
fn a_double_door_stays_a_pair_one_can_walk_through() {
    let leaf = |half: &str, hinge: &str| {
        format!("minecraft:oak_door[facing=south,half={half},hinge={hinge},open=false]")
    };
    let leaves = [
        ((7, 0, 8), leaf("lower", "left")),
        ((7, 1, 8), leaf("upper", "left")),
        ((8, 0, 8), leaf("lower", "right")),
        ((8, 1, 8), leaf("upper", "right")),
    ];
    let mut filled = ring(15, 4, 9);
    filled.retain(|(at, _)| leaves.iter().all(|l| l.0 != *at));
    filled.extend(leaves.iter().map(|(at, s)| (*at, s.as_str())));
    for degrees in ANGLES {
        for (turn, both_sides) in [(moved as fn(Cells, f64) -> Cells, false), (turned, true)] {
            let got = turn(drawn([15, 4, 9], [7, 0, 8], &filled), degrees);
            let doors: Vec<(Cell, State)> = named(&got, "_door").collect();
            assert_eq!(doors.len(), 4, "{degrees}");
            let lower: Vec<&(Cell, State)> = doors.iter().filter(|d| d.1.is_lower_door()).collect();
            let ((x, _, z), (a, _, b)) = (lower[0].0, lower[1].0);
            assert_eq!(
                (x - a).abs() + (z - b).abs(),
                1,
                "{degrees}: the leaves came apart"
            );
            let solid: HashSet<Cell> = named(&got, "bricks").map(|b| b.0).collect();
            for ((x, y, z), state) in &doors {
                let (dx, dz) = SIDES[state.faces().unwrap()].1;
                assert!(!solid.contains(&(x + dx, *y, z + dz)), "{degrees}: barred");
                let behind = solid.contains(&(x - dx, *y, z - dz));
                assert!(!(both_sides && behind), "{degrees}: barred behind");
            }
        }
    }
}

const DOUBLE_DOOR: [(&str, &str); 2] = [
    (
        "oak_door[facing=north,half=lower,hinge=left]",
        "oak_door[facing=north,half=upper,hinge=left]",
    ),
    (
        "oak_door[facing=north,half=lower,hinge=right]",
        "oak_door[facing=north,half=upper,hinge=right]",
    ),
];

#[test]
fn a_moved_leaf_keeps_its_threshold_and_is_not_copied_back_with_the_roof() {
    let mut filled = Vec::new();
    for x in 0..4 {
        for y in 0..=3 + x {
            let id = match (x, y) {
                (1..=2, 1) => DOUBLE_DOOR[x as usize - 1].0,
                (1..=2, 2) => DOUBLE_DOOR[x as usize - 1].1,
                _ => BRICKS,
            };
            filled.push(((x, y, 0), id));
        }
    }
    let cells = drawn([4, 8, 1], [0; 3], &filled);
    let (source, palette, shear) = quartered_and_rest(&cells, 27.0);
    // A diagonal step between the leaves, with no paving beyond the wall.
    let image = vec![(0, 0), (1, 0), (2, 1), (3, 1)];
    let mut moving = Moving::new(source, image, Vec::new(), palette);
    moving.pair_doors();
    moving.lay_slopes(&shear);
    let got = moving.cropped(None);
    let at = by_place(&got);
    assert_eq!(named(&got, "_door").count(), 4);
    assert_eq!(at[&(2, 0, 0)], BRICKS);
    assert_eq!(at[&(2, 1, 0)], format!("minecraft:{}", DOUBLE_DOOR[1].0));
    assert_eq!(at[&(2, 2, 0)], format!("minecraft:{}", DOUBLE_DOOR[1].1));
}

#[test]
fn pairing_a_door_leaves_unrelated_doors_on_other_floors_alone() {
    let [left, right] = DOUBLE_DOOR;
    for occupied in [false, true] {
        let mut filled = Vec::new();
        let mut leaf = |x, y, z, (bottom, top)| {
            filled.extend([((x, y, z), bottom), ((x, y + 1, z), top)]);
        };
        leaf(0, 0, 1, left);
        leaf(1, 0, 1, right);
        if occupied {
            leaf(1, 0, 0, left); // Already standing where the second leaf would go.
        }
        leaf(1, 3, 1, right); // Single.
        leaf(0, 6, 1, left);
        leaf(
            1,
            6,
            1,
            (
                "oak_door[facing=east,half=lower]",
                "oak_door[facing=east,half=upper]",
            ),
        );
        leaf(0, 9, 1, left);
        filled.push(((1, 9, 1), right.0)); // Missing upper half.
        let cells = drawn([2, 11, 2], [0; 3], &filled);
        let (source, palette, _) = quartered_and_rest(&cells, 0.0);
        let image = vec![(0, 0), (1, 1), (0, 1), (1, 2)];
        let mut moving = Moving::new(source, image, Vec::new(), palette);
        let mut expected = by_place(&moving.cropped(None));
        if !occupied {
            for y in 0..2 {
                let half = expected.remove(&(1, y, 2)).unwrap();
                expected.insert((1, y, 1), half);
            }
        }
        moving.pair_doors();
        assert_eq!(by_place(&moving.cropped(None)), expected);
    }
}

#[test]
fn glazing_beside_a_door_does_not_turn_its_lower_half_into_wall() {
    let mut filled = Vec::new();
    for x in 0..4 {
        filled.extend([
            ((x, 0, 1), BRICKS),
            ((x, 1, 0), "glass"),
            ((x, 1, 2), BRICKS),
        ]);
        let (lower, upper) = match x {
            1 | 2 => DOUBLE_DOOR[x as usize - 1],
            _ => (BRICKS, BRICKS),
        };
        filled.extend([((x, 1, 1), lower), ((x, 2, 1), upper)]);
    }
    let got = turned(drawn([4, 3, 3], [0, 0, 1], &filled), 45.0);
    assert_eq!(named(&got, "_door").count(), 4);
}

#[test]
fn the_jamb_closes_a_bend_without_blocking_the_door() {
    let mut filled = Vec::new();
    for y in 0..2 {
        for (x, z) in [(0, 0), (2, 1), (2, 2), (3, 2), (4, 2)] {
            filled.push(((x, y, z), BRICKS));
        }
    }
    for (x, (lower, upper)) in (1..).zip(DOUBLE_DOOR) {
        filled.extend([((x, 0, 0), lower), ((x, 1, 0), upper)]);
    }
    let cells = drawn([5, 2, 3], [0; 3], &filled);
    let (source, palette, _) = quartered_and_rest(&cells, 0.0);
    let image = (0..3).flat_map(|z| (0..5).map(move |x| (x, z))).collect();
    let mut moving = Moving::new(source, image, Vec::new(), palette);
    moving.open_doors(true);
    moving.open_doors(false);
    let at = by_place(&moving.cropped(None));
    for y in 0..2 {
        assert!(!at.contains_key(&(2, y, 1)));
        assert_eq!(at[&(3, y, 0)], BRICKS);
        assert_eq!(at[&(3, y, 1)], BRICKS);
    }
}

#[test]
fn a_wall_bending_across_a_double_door_closes_at_a_new_or_matching_jamb() {
    let glass = "minecraft:cyan_stained_glass";
    let plate = "minecraft:stone_pressure_plate";
    for jamb in [None, Some(glass), Some(BRICKS)] {
        let mut filled = vec![((1, 0, 2), plate)];
        for (x, (lower, upper)) in (1..).zip(DOUBLE_DOOR) {
            filled.extend([((x, 0, 0), lower), ((x, 1, 0), upper)]);
        }
        for y in 0..2 {
            filled.extend([((0, y, 0), glass), ((2, y, 1), glass), ((2, y, 2), glass)]);
            if let Some(wall) = jamb {
                filled.push(((3, y, 0), wall));
            }
        }
        let cells = drawn([4, 2, 3], [0; 3], &filled);
        let (source, palette, _) = quartered_and_rest(&cells, 0.0);
        let image = (0..3).flat_map(|z| (0..4).map(move |x| (x, z))).collect();
        let mut moving = Moving::new(source, image, Vec::new(), palette);
        moving.open_doors(true);
        moving.open_doors(false);
        let at = by_place(&moving.cropped(None));
        assert_eq!(at[&(1, 0, 2)], plate);
        for y in 0..2 {
            assert!(!at.contains_key(&(1, y, 1)));
            assert!(!at.contains_key(&(2, y, 1)));
            assert_eq!(
                at.get(&(3, y, 1)).map(String::as_str),
                (jamb != Some(BRICKS)).then_some(glass)
            );
        }
    }
}

#[test]
fn closing_a_bend_does_not_suspend_a_falling_block() {
    let mut filled = vec![((2, 0, 1), BRICKS), ((3, 0, 0), BRICKS)];
    for (x, z) in [(0, 0), (2, 2), (3, 2), (4, 2)] {
        filled.push(((x, 1, z), BRICKS));
    }
    filled.push(((2, 1, 1), "sand"));
    for (x, (lower, upper)) in (1..).zip(DOUBLE_DOOR) {
        filled.extend([((x, 1, 0), lower), ((x, 2, 0), upper)]);
    }
    let cells = drawn([5, 3, 3], [0; 3], &filled);
    let (source, palette, _) = quartered_and_rest(&cells, 0.0);
    let image = (0..3).flat_map(|z| (0..5).map(move |x| (x, z))).collect();
    let mut moving = Moving::new(source, image, Vec::new(), palette);
    moving.open_doors(true);
    let at = by_place(&moving.cropped(None));
    assert_eq!(at[&(3, 1, 0)], "minecraft:sand");
    assert!(!at.contains_key(&(3, 1, 1)));
}

// Each key the drawings hold, a clockwise quarter turn of it, and what a rest of a turn keeps.
#[test]
fn every_kind_of_state_turns_by_its_rule() {
    for (drawn_as, quarter) in [
        (
            "lever[face=floor,facing=north]",
            "lever[face=floor,facing=east]",
        ),
        ("lightning_rod[facing=up]", "lightning_rod[facing=up]"),
        (
            "quartz_stairs[facing=west,half=top,shape=outer_left]",
            "quartz_stairs[facing=north,half=top,shape=outer_left]",
        ),
        (
            "oak_trapdoor[facing=east,half=top,open=true]",
            "oak_trapdoor[facing=south,half=top,open=true]",
        ),
        (
            "oak_slab[type=top,waterlogged=false]",
            "oak_slab[type=top,waterlogged=false]",
        ),
        (
            "oak_door[facing=south,half=lower,hinge=left,open=false,powered=false]",
            "oak_door[facing=west,half=lower,hinge=left,open=false,powered=false]",
        ),
        ("quartz_pillar[axis=x]", "quartz_pillar[axis=z]"),
        ("quartz_pillar[axis=y]", "quartz_pillar[axis=y]"),
        (
            "vine[east=true,north=false,south=false,up=true,west=false]",
            "vine[east=false,north=false,south=true,up=true,west=false]",
        ),
        ("rail[shape=north_east]", "rail[shape=south_east]"),
        ("rail[shape=ascending_north]", "rail[shape=ascending_east]"),
        ("white_banner[rotation=14]", "white_banner[rotation=2]"),
        ("redstone_lamp[lit=true]", "redstone_lamp[lit=true]"),
        ("lantern[hanging=true]", "lantern[hanging=true]"),
        ("oak_leaves[persistent=true]", "oak_leaves[persistent=true]"),
    ] {
        let state = State::read(&format!("minecraft:{drawn_as}"));
        assert_eq!(state.to_string(), format!("minecraft:{drawn_as}"));
        assert_eq!(
            state.clone().turned(1).to_string(),
            format!("minecraft:{quarter}")
        );
        // Standing alone nothing beside it changes it, and under 45 degrees it keeps its quarter.
        for (degrees, want) in [
            (10.0, drawn_as),
            (-11.0, drawn_as),
            (89.0, quarter),
            (80.0, quarter),
        ] {
            let block = format!("minecraft:{drawn_as}");
            let got = turned(drawn([1, 1, 1], [0, 0, 0], &[((0, 0, 0), &block)]), degrees);
            assert_eq!(got.states, [format!("minecraft:{want}")], "{degrees}");
        }
    }
}

#[test]
fn a_lone_pane_becomes_glass_and_one_in_a_wall_joins_it() {
    let filled = [
        ((0, 0, 1), BRICKS),
        ((1, 0, 1), "minecraft:glass_pane"),
        ((2, 0, 1), BRICKS),
        ((6, 0, 1), "minecraft:glass_pane"),
    ];
    let got = turned(drawn([7, 1, 3], [0, 0, 0], &filled), 90.0);
    assert!(got.states.contains(&"minecraft:glass".to_string()));
    let panes: Vec<(Cell, State)> = named(&got, "_pane").collect();
    assert_eq!(panes.len(), 1);
    let joined = |side: &str| panes[0].1.get(side) == Some("true");
    assert_eq!(
        ["north", "east", "south", "west"].map(joined),
        [true, false, true, false]
    );
}

// A drum with a cross on it: at any angle the same cells about its axis.
#[test]
fn a_round_part_keeps_its_plan() {
    let mut filled = Vec::new();
    let disc = |r: i32| {
        let all = (-r..=r).flat_map(move |x| (-r..=r).map(move |z| (x, z)));
        all.filter(move |&(x, z)| x * x + z * z <= r * r + 1)
    };
    for (y, r) in [(1, 6), (2, 6), (3, 6), (4, 6), (5, 5), (6, 4), (7, 2)] {
        filled.extend(disc(r).map(|(x, z)| ((x + 20, y, z + 15), "minecraft:gold_block")));
    }
    let plan: HashSet<Cell> = filled.iter().map(|f| f.0).collect();
    for (x, z) in (0..41).flat_map(|x| (0..31).map(move |z| (x, z))) {
        filled.push(((x, 0, z), BRICKS));
    }
    for degrees in [-33.0, 10.0, 20.0, 45.0] {
        let got = turned(drawn([41, 8, 31], [3, 0, 4], &filled), degrees);
        let cells: Vec<Cell> = named(&got, "gold").map(|g| g.0).collect();
        let low = |cells: &[Cell]| {
            let x = cells.iter().map(|c| c.0).min().unwrap();
            (x, cells.iter().map(|c| c.2).min().unwrap())
        };
        let (from, to) = (low(&plan.iter().copied().collect::<Vec<_>>()), low(&cells));
        let back: HashSet<Cell> = cells
            .iter()
            .map(|c| (c.0 - to.0 + from.0, c.1, c.2 - to.1 + from.1))
            .collect();
        assert!(back == plan, "{degrees}");
    }
}

// A roof two blocks up per column: turned, its tops lie within a block of the true slope.
#[test]
fn a_slope_is_laid_on_its_true_plane() {
    let mut filled = Vec::new();
    for (x, z) in (0..40).flat_map(|x| (0..20).map(move |z| (x, z))) {
        filled.extend((0..3).map(|y| ((x, 2 * z + y, z), "minecraft:clay")));
        filled.push(((x, 0, z), BRICKS));
    }
    for degrees in [-33.0f64, 10.0, 20.0, 45.0] {
        let got = turned(drawn([40, 42, 20], [0, 0, 0], &filled), degrees);
        let mut tops: HashMap<Column, i32> = HashMap::new();
        for ((x, y, z), _) in named(&got, "clay") {
            let top = tops
                .entry((x - got.origin[0], z - got.origin[2]))
                .or_insert(y);
            *top = (*top).max(y);
        }
        let (sin, cos) = degrees.to_radians().sin_cos();
        // Past the eaves, the ridge and the sides there is no slope to go by.
        let on = |c: &Column| {
            let (a, b) = (f64::from(c.0), f64::from(c.1));
            let (x, z) = (a * cos + b * sin, b * cos - a * sin);
            (3.0..36.0).contains(&x) && (3.0..16.0).contains(&z)
        };
        let mut plane: Vec<f64> = tops
            .iter()
            .filter(|t| on(t.0))
            .map(|(&(a, b), &y)| f64::from(y) - 2.0 * (f64::from(b) * cos - f64::from(a) * sin))
            .collect();
        plane.sort_by(f64::total_cmp);
        let (low, high) = (plane[plane.len() / 20], plane[plane.len() * 19 / 20]);
        assert!(high - low <= 1.1, "{degrees}: {low} to {high}");
    }
}

#[test]
fn a_cornice_steps_evenly_and_turns_its_bared_ends() {
    let stairs = "minecraft:quartz_stairs[facing=north,half=top,shape=straight]";
    let mut filled = Vec::new();
    for x in 0..30 {
        filled.extend([
            ((x, 0, 0), BRICKS),
            ((x, 1, 0), BRICKS),
            ((x, 1, 1), stairs),
        ]);
    }
    let got = turned(drawn([30, 2, 2], [0, 0, 0], &filled), 20.0);
    let mut runs: BTreeMap<i32, Vec<(i32, String)>> = BTreeMap::new();
    for ((x, _, z), state) in named(&got, "stairs") {
        let shape = state.get("shape").unwrap_or_default().to_string();
        runs.entry(z).or_default().push((x, shape));
    }
    // One even tread after another; the end a step bares turns round, the other meets the wall.
    assert_eq!(runs.len(), 10);
    for (z, mut run) in runs {
        run.sort_unstable();
        assert_eq!(run.len(), 3, "{z}");
        assert_eq!(
            (run[1].1.as_str(), run[2].1.as_str()),
            ("straight", "straight")
        );
        assert!(z == 1 || run[0].1.starts_with("outer"), "{z}: {run:?}");
    }
}

// A house drawn at 15 degrees by the same three shears, turned by 15 back and by others.
#[test]
fn a_drawing_at_an_angle_of_its_own_is_turned_once_from_its_square_plan() {
    let own = Shear::new(15.0);
    let mut filled: Vec<(Cell, &str)> = Vec::new();
    for ((x, y, z), state) in ring(60, 8, 34) {
        let (a, b) = own.cell((x - 30, z - 17));
        filled.push(((a + 50, y, b + 45), state));
    }
    let cells = || drawn([100, 8, 90], [50, 0, 45], &filled);
    let (source, palette, _) = quartered_and_rest(&cells(), 0.0);
    // Undone, its walls are the four of a box again.
    let corners = |degrees: f64| {
        let image = steps::plan(&source, degrees, &palette);
        let walls = source
            .grid
            .drawn()
            .map(|(x, z)| image[(x + z * 100) as usize]);
        let walls: HashSet<Column> = walls.collect();
        let is = |c: Column| walls.contains(&c);
        let turns = |&(a, b): &Column| {
            let along = is((a - 1, b)) || is((a + 1, b));
            along && (is((a, b - 1)) || is((a, b + 1)))
        };
        walls.iter().filter(|c| turns(c)).count()
    };
    assert_eq!(corners(-15.0), 4);
    for degrees in [-15.0, 5.0, 20.0, 45.0] {
        // As such drawings are made: its seams closed.
        let sealed = moved(drawn([60, 8, 34], [30, 0, 17], &ring(60, 8, 34)), 15.0);
        let shut = shut_in(&turned(sealed, degrees));
        assert!(shut.iter().all(|&n| n > 1700), "{degrees}: {shut:?}");
    }
}

// Two houses wall to wall, the second set back: turned as one they stay so.
#[test]
fn drawings_that_touch_are_turned_as_one() {
    let other = |cells: Vec<(Cell, &'static str)>| -> Vec<(Cell, &'static str)> {
        let stone = cells.into_iter().map(|c| (c.0, "minecraft:stone"));
        stone.collect()
    };
    for degrees in ANGLES.into_iter().filter(|d| d % 90.0 != 0.0) {
        let first = drawn([20, 4, 12], [2, 0, 3], &ring(20, 4, 12));
        let second = drawn([14, 5, 9], [0, 1, 0], &other(ring(14, 5, 9)));
        let both = turned_together(vec![(first, (0, 0)), (second, (18, 1))], degrees);
        let [one, two] = [0, 1].map(|which| by_place(&both[which]));
        assert!(
            one.keys().all(|at| !two.contains_key(at)),
            "{degrees}: they overlap"
        );
        let count = |name: &str| {
            let all = one.values().chain(two.values());
            all.filter(|s| s.contains(name)).count()
        };
        // Where their walls meet in a column one stands for both: nine columns of four or five.
        assert!(
            count("bricks") >= ring(20, 4, 12).len() - 9 * 4,
            "{degrees}"
        );
        assert!(count("stone") >= ring(14, 5, 9).len() - 9 * 5, "{degrees}");
        // And neither room opens, to the other or to the street.
        let all: Vec<(Cell, &str)> = one
            .iter()
            .chain(&two)
            .map(|(&(x, y, z), _)| ((x + 50, y + 1, z + 50), BRICKS))
            .collect();
        let shut = shut_in(&drawn([100, 6, 100], [0, 0, 0], &all));
        let rooms = 18 * 10 + 12 * 7;
        assert!(
            shut[1..5].iter().all(|&n| n * 10 >= rooms * 9),
            "{degrees}: {shut:?} of {rooms}"
        );
    }
}

#[test]
fn a_low_drawing_beside_a_tall_one_keeps_its_own_height() {
    let tower = drawn([5, 40, 5], [0, 0, 0], &ring(5, 40, 5));
    let hall = drawn([20, 6, 12], [0, 2, 0], &ring(20, 6, 12));
    let both = turned_together(vec![(tower, (0, 0)), (hall, (6, 0))], 33.0);
    // A column that closes the seam between them may bring the tower the hall's two low layers.
    assert!((40..=42).contains(&both[0].size[1]));
    assert_eq!((both[1].size[1], both[1].origin[1]), (6, 2));
}

// A file lists its states in no order; two spellings of one block must not change the result.
#[test]
fn the_order_of_the_states_does_not_matter() {
    let mut filled = Vec::new();
    let clay = ["minecraft:clay", "minecraft:clay[lit=false]"];
    let slabs = [
        "minecraft:clay_slab[type=bottom]",
        "minecraft:clay_slab[type=bottom,waterlogged=false]",
    ];
    for (x, z) in (0..30).flat_map(|x| (0..16).map(move |z| (x, z))) {
        let pick = ((x * 7 + z * 3) % 2) as usize;
        filled.push(((x, z / 2, z), clay[pick]));
        if z % 2 == 1 {
            filled.push(((x, z / 2 + 1, z), slabs[pick]));
        }
        filled.push(((x, 0, z), BRICKS));
    }
    let cells = |back: bool| {
        let mut cells = drawn([30, 10, 16], [0, 0, 0], &filled);
        if back {
            let last = cells.states.len() as u16 - 1;
            cells.states.reverse();
            cells.voxels.iter_mut().for_each(|v| v.3 = last - v.3);
        }
        by_place(&turned(cells, 20.0))
    };
    assert!(cells(false) == cells(true));
}

#[test]
fn only_what_fills_its_cell_counts_as_wall() {
    for thin in ["poppy", "red_bed", "lectern", "candle", "ladder", "chest"] {
        assert_eq!(rank_of(thin), 0, "{thin}");
    }
    for (name, rank) in [
        ("water", SHAPED),
        ("iron_bars", SHAPED),
        ("copper_bars", SHAPED),
        ("oak_stairs", SHAPED),
        ("melon", FULL),
        ("white_shulker_box", FULL),
        ("bricks", FULL),
        ("red_stained_glass", GLASS),
        ("oak_door", DOOR),
    ] {
        assert_eq!(rank_of(name), rank, "{name}");
    }
    // Beds in a row beside a wall come out as many as they were.
    let mut filled = ring(21, 3, 13);
    for x in 2..19 {
        filled.push(((x, 0, 1), "minecraft:red_bed[facing=north,part=foot]"));
        filled.push(((x, 0, 2), "minecraft:red_bed[facing=north,part=head]"));
    }
    for degrees in ANGLES {
        let got = turned(drawn([21, 3, 13], [0, 0, 0], &filled), degrees);
        assert_eq!(named(&got, "red_bed").count(), 34, "{degrees}");
    }
}

#[test]
fn what_hangs_on_a_wall_still_does() {
    let ladder = "minecraft:ladder[facing=south]";
    let mut filled = ring(31, 5, 17);
    for x in (3..28).step_by(2) {
        filled.extend((0..4).map(|y| ((x, y, 1), ladder)));
    }
    for degrees in ANGLES {
        let got = turned(drawn([31, 5, 17], [0, 0, 0], &filled), degrees);
        let walls: HashSet<Cell> = named(&got, "bricks").map(|b| b.0).collect();
        let mut left = 0;
        for ((x, y, z), state) in named(&got, "ladder") {
            let (dx, dz) = SIDES[state.faces().unwrap()].1;
            assert!(
                walls.contains(&(x - dx, y, z - dz)),
                "{degrees}: hangs in the air"
            );
            left += 1;
        }
        assert_eq!(left, 52, "{degrees}");
    }
}

#[test]
fn a_standing_sign_turns_the_rest_of_the_way_in_sixteenths() {
    let sign = "minecraft:oak_sign[rotation=14]";
    for (degrees, rotation) in [
        (10.0, "14"),
        (20.0, "15"),
        (45.0, "0"),
        (-33.0, "13"),
        (110.0, "3"),
    ] {
        let got = turned(drawn([1, 1, 1], [0, 0, 0], &[((0, 0, 0), sign)]), degrees);
        assert_eq!(
            got.states,
            [format!("minecraft:oak_sign[rotation={rotation}]")]
        );
    }
}

// At 30 degrees every odd column lies on a half: the last digit of a sine must not decide it.
#[test]
fn a_half_is_no_matter_of_the_last_digit() {
    let exact = Shear::new(30.0);
    for noise in [-1e-15, 1e-15] {
        let noisy = Shear {
            sin: exact.sin + noise,
            cos: exact.cos + noise,
            slant: exact.slant + noise,
        };
        for (a, b) in (-300..=300).flat_map(|a| (-300..=300).map(move |b| (a, b))) {
            assert_eq!(exact.cell((a, b)), noisy.cell((a, b)), "{a} {b}");
        }
    }
}

#[test]
fn a_neighbour_does_not_move_the_steps_of_a_drawing() {
    let house = || drawn([40, 5, 24], [3, 0, 5], &ring(40, 5, 24));
    let mast = || drawn([3, 9, 3], [0, 0, 0], &ring(3, 9, 3));
    for degrees in ANGLES {
        let alone = by_place(&turned(house(), degrees));
        let both = turned_together(vec![(house(), (0, 0)), (mast(), (60, 40))], degrees);
        assert!(by_place(&both[0]) == alone, "{degrees}");
        // Nor does one that stands on its corner and is taller.
        let both = turned_together(vec![(house(), (0, 0)), (mast(), (35, 17))], degrees);
        let beside = by_place(&both[0]);
        let same = alone.keys().filter(|at| beside.contains_key(at)).count();
        assert!(
            same * 100 >= alone.len() * 98,
            "{degrees}: {same} of {}",
            alone.len()
        );
    }
}

// Either may be refused, or stand on another level: alone each has all its walls.
#[test]
fn each_of_two_turned_together_is_whole_without_the_other() {
    // Wall to wall, and with one wall drawn by both; the second as high as the first or higher.
    let cases = [(18, 5, 1), (17, 5, 1), (17, 9, 0), (17, 3, 0)];
    for degrees in ANGLES.into_iter().filter(|d| d % 90.0 != 0.0) {
        for (at, high, cellar) in cases {
            let first = drawn([20, 4, 12], [2, 0, 3], &ring(20, 4, 12));
            let second = drawn([14, high, 9], [0, cellar, 0], &ring(14, high, 9));
            let both = turned_together(vec![(first, (0, 0)), (second, (at, 1))], degrees);
            for (mut cells, (room, layers)) in both.into_iter().zip([(18 * 10, 4), (12 * 7, high)])
            {
                let case = format!("{degrees}, {at}, {high}");
                // A closed seam may bring it a layer of the other's cellar.
                assert!((layers..=layers + 1).contains(&cells.size[1]), "{case}");
                cells.voxels.append(&mut cells.shared);
                let shut = shut_in(&cells);
                let whole = shut.iter().filter(|&&n| n * 10 >= room * 8).count();
                assert_eq!(whole, layers as usize, "{case}: {shut:?} of {room}");
            }
        }
    }
}

// The placer clears a column to the top of the model but where it is told of a neighbour's.
#[test]
fn a_column_two_share_is_marked_in_both() {
    for degrees in ANGLES.into_iter().filter(|d| d % 90.0 != 0.0) {
        let low = drawn([20, 4, 12], [2, 0, 3], &ring(20, 4, 12));
        let tall = drawn([14, 9, 9], [0, 0, 0], &ring(14, 9, 9));
        let both = turned_together(vec![(low, (0, 0)), (tall, (18, 1))], degrees);
        let columns = |cells: &Cells, shared: bool| -> HashSet<Column> {
            let voxels = if shared { &cells.shared } else { &cells.voxels };
            let at = |v: &(i16, i16, i16, u16)| {
                (
                    i32::from(v.0) - cells.origin[0],
                    i32::from(v.2) - cells.origin[2],
                )
            };
            voxels.iter().map(at).collect()
        };
        for (one, two) in [(0, 1), (1, 0)] {
            let copied = columns(&both[one], true);
            let own = columns(&both[two], false);
            let marked = columns(&both[two], true);
            assert!(
                copied.intersection(&own).all(|c| marked.contains(c)),
                "{degrees}"
            );
        }
    }
}

#[test]
fn what_hung_on_less_than_a_wall_stays_as_it_was() {
    let fence = "minecraft:oak_fence";
    let mut filled = ring(31, 6, 17);
    for x in (4..28).step_by(4) {
        filled.extend((0..3).map(|y| ((x, y, 8), fence)));
        filled.push(((x, 2, 9), "minecraft:wall_torch[facing=south]"));
        filled.push(((x, 4, 8), "minecraft:smooth_stone_slab[type=double]"));
        filled.push(((x, 4, 9), "minecraft:oak_wall_sign[facing=south]"));
        filled.push(((x, 3, 8), "minecraft:glass"));
        filled.push(((x, 3, 9), "minecraft:white_wall_banner[facing=south]"));
        filled.push(((x, 5, 1), "minecraft:stone_button[face=wall,facing=south]"));
    }
    for degrees in ANGLES {
        let got = turned(drawn([31, 6, 17], [0, 0, 0], &filled), degrees);
        let at = by_place(&got);
        for hung in ["wall_torch", "oak_wall_sign", "white_wall_banner"] {
            let mut left = 0;
            for (&(x, y, z), state) in at.iter().filter(|c| c.1.contains(hung)) {
                let (dx, dz) = SIDES[State::read(state).faces().unwrap()].1;
                assert!(at.contains_key(&(x - dx, y, z - dz)), "{degrees}: {hung}");
                left += 1;
            }
            assert_eq!(left, 6, "{degrees}: {hung}");
        }
    }
}
