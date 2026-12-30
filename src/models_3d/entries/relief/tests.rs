use super::lay::{off_grid, Shown};
use super::*;
use crate::block_definitions::AIR;
use crate::coordinate_system::cartesian::XZBBox;
use crate::element_processing::building_test_support::test_editor;
use std::io::Write as _;

const PALETTE: [&str; 6] = [
    "minecraft:air",
    "minecraft:stone_bricks",
    "minecraft:glass",
    "minecraft:stone_brick_slab[type=bottom]",
    "minecraft:stone_brick_stairs[facing=south,half=bottom]",
    "minecraft:oak_door[facing=south,half=lower]",
];
const AIR_V: u32 = 1;
const WALL: u32 = 2;
const GLASS: u32 = 3;
const SLAB: u32 = 4;
const STAIRS: u32 = 5;
const DOOR: u32 = 6;
const ROWS: usize = 12;
const EAVE: usize = 9;
const D: [i32; 2] = [-2, 4];

pub(crate) fn gz(text: &str) -> Vec<u8> {
    let mut e = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    e.write_all(text.as_bytes()).unwrap();
    e.finish().unwrap()
}

/// Count, value pairs of `cells`.
fn runs_of(cells: &[u32]) -> Vec<u32> {
    let mut out: Vec<u32> = Vec::new();
    for &v in cells {
        match out.len() {
            n if n >= 2 && out[n - 1] == v => out[n - 2] += 1,
            _ => out.extend([1, v]),
        }
    }
    out
}

/// A front of `columns` metres: two-wide windows between two-wide piers, a door in the
/// middle, a slab cornice before the plane at the eave, the street before it cleared.
fn front_cells(columns: usize, margin: usize, behind: u32) -> Vec<u32> {
    let mut cells = Vec::new();
    for a in 0..columns + 2 * margin {
        let u = a as i64 - margin as i64;
        for y in 0..ROWS {
            for d in D[0]..=D[1] {
                let inside = (0..columns as i64).contains(&u);
                let v = match (inside, d) {
                    (false, 1..=3) if y < EAVE => AIR_V,
                    (false, _) => 0,
                    (true, 0) if y < EAVE => {
                        let window = u % 4 >= 2 && (2..7).contains(&y);
                        let door = u == columns as i64 / 2 && y < 2;
                        match (door, window) {
                            (true, _) => DOOR,
                            (_, true) => GLASS,
                            _ => WALL,
                        }
                    }
                    (true, 1) if y == EAVE => SLAB,
                    (true, 1) if y == 1 && u % 4 < 2 => STAIRS,
                    (true, 1..=3) if y < EAVE => AIR_V,
                    (true, -1) if y < EAVE => behind,
                    _ => 0,
                };
                cells.push(v);
            }
        }
    }
    cells
}

/// A relief file's text for a front of `columns` columns made for `front_m` metres.
pub(crate) fn relief_text(columns: usize, front_m: f64, extra: &str) -> String {
    relief_text_over(columns, columns as f64, front_m, extra)
}

/// The same front made in `columns` columns over the first `span` metres of its front.
pub(crate) fn relief_text_over(columns: usize, span: f64, front_m: f64, extra: &str) -> String {
    relief_text_behind(columns, span, front_m, extra, WALL)
}

/// The same with `behind` in the layer behind the face.
fn relief_text_behind(columns: usize, span: f64, front_m: f64, extra: &str, behind: u32) -> String {
    let cells = front_cells(columns, 1, behind);
    relief_text_cells(columns, span, front_m, extra, &cells)
}

/// A relief file's text with the strip `cells`, its margin one column.
fn relief_text_cells(
    columns: usize,
    span: f64,
    front_m: f64,
    extra: &str,
    cells: &[u32],
) -> String {
    let margin = 1;
    let along: Vec<String> = (0..columns)
        .map(|u| format!("{:.2}", (u as f64 + 0.5) * span / columns as f64))
        .collect();
    let zeros = vec!["0"; columns].join(",");
    format!(
        r#"{{"relief": 1, "columns": {columns}, "rows": {ROWS}, "layers": [{}, {}], "margin": {margin},
        "eave": {EAVE}, "top": {}, "wall": "minecraft:bricks", "band": null, "flat": true,
        "front_m": {front_m}, "along_m": [{}], "plane": [{zeros}], "jog": [{zeros}],
        "palette": {:?}, "cells": {:?}{extra}}}"#,
        D[0],
        D[1],
        EAVE + 1,
        along.join(","),
        PALETTE,
        runs_of(cells),
    )
}

fn relief(columns: usize) -> Arc<Relief> {
    let file = gz(&relief_text(columns, columns as f64, ""));
    Arc::new(Relief::read(&file, true).unwrap())
}

type Wall = ([(f64, f64); 2], [(i32, i32); 2], Vec<(i32, i32)>);

/// A front `length` m long running `angle` degrees off x from (100.3, 100.4), the building
/// behind it 12 m deep: the front's points, their blocks, the generator's ring.
fn wall(length: f64, angle: f64) -> Wall {
    let (s, c) = angle.to_radians().sin_cos();
    let l = (100.3, 100.4);
    let r = (l.0 + length * c, l.1 + length * s);
    // The street lies south of a front that runs east.
    let back = |p: (f64, f64)| (p.0 + 12.0 * s, p.1 - 12.0 * c);
    let node = |p: (f64, f64)| (p.0.round() as i32, p.1.round() as i32);
    let ring = vec![node(l), node(r), node(back(r)), node(back(l)), node(l)];
    ([l, r], [node(l), node(r)], ring)
}

fn plan(columns: usize, angle: f64) -> Plan {
    let (front, nodes, ring) = wall(columns as f64, angle);
    Plan::new(relief(columns), &front, &nodes, &ring).unwrap()
}

#[test]
fn square_on_the_grid_every_column_stands_in_its_own_place() {
    let p = plan(19, 0.0);
    let shown = p.shown();
    assert_eq!(shown.len(), 19);
    assert!(shown.iter().enumerate().all(|(i, s)| s.u == i));
    assert!(shown
        .windows(2)
        .all(|w| w[1].c == w[0].c + 1 && w[1].t == w[0].t));
    assert_eq!((p.tally.steps, p.turns()), (0, 0));
}

#[test]
fn a_turned_wall_shows_one_relief_column_per_world_column_and_keeps_its_ends() {
    for angle in [10.0, 20.0, 30.0, -25.0] {
        let p = plan(31, angle);
        let shown = p.shown();
        let cols: Vec<i32> = shown.iter().map(|s| s.c).collect();
        assert!(
            cols.windows(2).all(|w| w[1] == w[0] + 1),
            "{angle}: {cols:?}"
        );
        assert_eq!(shown[0].u, 0, "{angle}");
        assert_eq!(shown[shown.len() - 1].u, 30, "{angle}");
        assert!(shown.windows(2).all(|w| w[1].u > w[0].u), "{angle}");
        let fits = (31.0 * f64::to_radians(angle).cos()).round() as i64;
        assert!(
            (shown.len() as i64 - fits).abs() <= 1,
            "{angle}: {}",
            shown.len()
        );
        assert!(p.tally.steps > 0 && shown.windows(2).all(|w| (w[1].t - w[0].t).abs() <= 2));
    }
}

#[test]
fn steps_keep_off_the_windows_where_they_can() {
    for angle in [10.0, 20.0] {
        let p = plan(31, angle);
        assert_eq!(p.tally.torn_rows, 0, "{angle}: {:?}", p.tally);
    }
}

#[test]
fn columns_left_out_are_piers_before_windows() {
    let p = plan(31, 20.0);
    let shown: Vec<usize> = p.shown().iter().map(|s| s.u).collect();
    let out: Vec<usize> = (0..31).filter(|u| !shown.contains(u)).collect();
    assert!(!out.is_empty());
    // A window two wide keeps both its columns while a pier two wide can give one.
    assert!(out.iter().all(|u| u % 4 < 2), "{out:?}");
    assert_eq!(p.tally.left_out_open, 0);
}

#[test]
fn a_front_nearer_the_z_axis_turns_its_blocks_with_it() {
    // Runs south, so it faces west; north, east; west, north.
    assert_eq!(plan(15, 85.0).turns(), 1);
    assert_eq!(plan(15, 265.0).turns(), 3);
    assert_eq!(plan(15, 180.0).turns(), 2);
}

/// The cells of an editor over the area after `p` was laid on nothing, with their facing.
fn laid(p: &Plan) -> HashMap<(i32, i32, i32), String> {
    let xz = XZBBox::rect_from_min_max(40, 40, 180, 180).unwrap();
    let mut editor = test_editor(&xz);
    p.lay(&mut editor, 10, &[], &|_, _| false);
    let mut cells = HashMap::new();
    for x in 40..=180 {
        for z in 40..=180 {
            for y in 10..10 + ROWS as i32 + 4 {
                if let Some(b) = editor.get_block_absolute(x, y, z).filter(|b| *b != AIR) {
                    let facing = match editor.block_properties_absolute(x, y, z) {
                        Some(fastnbt::Value::Compound(c)) => match c.get("facing") {
                            Some(fastnbt::Value::String(f)) => format!("[{f}]"),
                            _ => String::new(),
                        },
                        _ => String::new(),
                    };
                    cells.insert((x, y, z), format!("{}{facing}", b.name()));
                }
            }
        }
    }
    cells
}

#[test]
fn laid_square_on_it_is_the_relief_cell_for_cell() {
    let p = plan(10, 0.0);
    let w = laid(&p);
    let s: Vec<Shown> = p.shown().to_vec();
    let face = s[0].t;
    // Column 1 is a pier: its face is wall, its stair before it faces the street.
    assert_eq!(w[&(s[1].c, 10 + 4, face)], "stone_bricks");
    assert_eq!(w[&(s[1].c, 11, face + 1)], "stone_brick_stairs[south]");
    assert_eq!(w[&(s[3].c, 10 + 4, face)], "glass");
    assert_eq!(w[&(s[3].c, 10 + EAVE as i32, face + 1)], "stone_brick_slab");
    assert!(!w.contains_key(&(s[3].c, 10 + 4, face + 1)));
}

#[test]
fn a_turned_front_turns_its_blocks() {
    // Facing west: the stair before a pier faces west, the column runs north to south.
    let p = plan(10, 90.0);
    let w = laid(&p);
    let s = p.shown()[1];
    assert_eq!(w[&(-(s.t + 1), 11, s.c)], "stone_brick_stairs[west]");
}

#[test]
fn at_a_step_the_cornice_is_carried_round() {
    let (front, nodes, ring) = wall(31.0, 30.0);
    let text = relief_text_behind(31, 31.0, 31.0, "", AIR_V);
    let open = Arc::new(Relief::read(&gz(&text), true).unwrap());
    let p = Plan::new(open, &front, &nodes, &ring).unwrap();
    let w = laid(&p);
    let mut checked = 0;
    for pair in p.shown().windows(2) {
        let (a, b) = (pair[0], pair[1]);
        if a.t == b.t {
            continue;
        }
        let (hi, lo) = if a.t > b.t { (a, b) } else { (b, a) };
        // The cornice before both runs on through the further-back column's line.
        for t in lo.t + 2..=hi.t + 1 {
            let cell = (lo.c, 10 + EAVE as i32, t);
            assert_eq!(w.get(&cell).map(String::as_str), Some("stone_brick_slab"));
        }
        checked += 1;
    }
    assert!(checked > 3);
}

#[test]
fn a_raised_part_stands_whole_on_the_grid_over_its_column() {
    let part = r#", "parts": [{"kind": "tower", "u0": 4, "y0": 9, "d_front": 0, "size": [3, 2, 2],
        "cells": [12, 2]}]"#;
    let file = gz(&relief_text(15, 15.0, part));
    let r = Arc::new(Relief::read(&file, true).unwrap());
    let (front, nodes, ring) = wall(15.0, 30.0);
    let p = Plan::new(r, &front, &nodes, &ring).unwrap();
    let w = laid(&p);
    let under = p
        .shown()
        .iter()
        .min_by_key(|s| (s.u as i32 - 5).abs())
        .copied()
        .unwrap();
    for (dc, dt) in [(-1, 0), (0, 0), (1, 0), (-1, -1), (0, -1), (1, -1)] {
        for y in 19..21 {
            let cell = (under.c + dc, y, under.t + dt);
            assert_eq!(
                w.get(&cell).map(String::as_str),
                Some("stone_bricks"),
                "{cell:?}"
            );
        }
    }
}

#[test]
fn another_buildings_cells_are_left_to_it() {
    let p = plan(10, 20.0);
    let xz = XZBBox::rect_from_min_max(40, 40, 180, 180).unwrap();
    let mut editor = test_editor(&xz);
    let c0 = p.shown()[0].c;
    p.lay(&mut editor, 10, &[], &|x, _| x == c0);
    let mut own = 0;
    for z in 40..=180 {
        for y in 10..30 {
            assert!(editor.get_block_absolute(c0, y, z).is_none_or(|b| b == AIR));
            own += usize::from(
                editor
                    .get_block_absolute(c0 + 1, y, z)
                    .is_some_and(|b| b != AIR),
            );
        }
    }
    assert!(own > 0);
}

#[test]
fn the_angle_off_the_grid_is_measured_to_the_nearer_axis() {
    let at = |deg: f64| {
        let (s, c) = deg.to_radians().sin_cos();
        off_grid((0.0, 0.0), (10.0 * c, 10.0 * s))
    };
    for (deg, off) in [
        (0.0, 0.0),
        (10.0, 10.0),
        (30.0, 30.0),
        (60.0, 30.0),
        (135.0, 45.0),
        (-170.0, 10.0),
    ] {
        assert!((at(deg) - off).abs() < 1e-9, "{deg}");
    }
}

#[test]
fn a_front_that_does_not_match_its_wall_is_refused() {
    let r = relief(20);
    // More than a tenth longer than the relief was made for.
    let (front, nodes, ring) = wall(22.5, 10.0);
    let e = Plan::new(r.clone(), &front, &nodes, &ring).err().unwrap();
    assert!(e.contains("m long here"), "{e}");
    // A node the outline does not hold.
    let (front, mut nodes, ring) = wall(20.0, 10.0);
    nodes[1].0 += 3;
    assert!(!lay::on_ring(&ring, &nodes));
    assert!(Plan::new(r.clone(), &front, &nodes, &ring).is_err());
    // Its ends the other way round: the street would be inside.
    let (front, nodes, ring) = wall(20.0, 10.0);
    let e = Plan::new(r, &[front[1], front[0]], &[nodes[1], nodes[0]], &ring)
        .err()
        .unwrap();
    assert!(e.contains("not in order"), "{e}");
}

#[test]
fn uneven_ground_under_the_front_keeps_the_relief_out() {
    let p = plan(20, 10.0);
    assert!(p.ground_holds(&|_, _| 64, 1.0).is_ok());
    let c0 = p.shown()[0].c;
    // A step of three blocks is taken as under a drawing, one of four is not.
    let step = |blocks: i32| move |x: i32, _: i32| if x < c0 + 10 { 64 + blocks } else { 64 };
    assert!(p.ground_holds(&step(3), 1.0).is_ok());
    assert!(p.ground_holds(&step(4), 1.0).is_err());
    // One column of twenty off is the tenth left out; a quarter of them is not.
    assert!(p
        .ground_holds(&|x, _| if x == c0 { 70 } else { 64 }, 1.0)
        .is_ok());
    assert!(p
        .ground_holds(&|x, _| if x < c0 + 5 { 70 } else { 64 }, 1.0)
        .is_err());
}

fn read(text: &str) -> Result<Relief, String> {
    Relief::read(&gz(text), false)
}

#[test]
fn a_relief_file_that_does_not_hold_is_refused() {
    let good = relief_text(6, 6.0, "");
    assert!(read(&good).is_ok());
    let cases = [
        good.replace(r#""relief": 1"#, r#""relief": 2"#),
        good.replace(r#""columns": 6"#, r#""columns": 257"#),
        good.replace(r#""rows": 12"#, r#""rows": 385"#),
        good.replace(r#""layers": [-2, 4]"#, r#""layers": [-9, 4]"#),
        good.replace(r#""layers": [-2, 4]"#, r#""layers": [1, 4]"#),
        good.replace(r#""eave": 9"#, r#""eave": 13"#),
        good.replace(r#""front_m": 6"#, r#""front_m": 1e9"#),
        good.replace("[0.50,1.50", "[1.50,0.50"),
        good.replacen("[0,0,0,0,0,0]", "[0,0,0,0,0,9]", 1),
        good.replace(r#""band": null"#, r#""band": ["minecraft:bricks", 1]"#),
        good.replace(
            r#""wall": "minecraft:bricks""#,
            r#""wall": "minecraft:sand""#,
        ),
        good.replace("minecraft:glass", "minecraft:command_block"),
        good.replace("minecraft:glass", "minecraft:not_a_block"),
        good.replace("minecraft:glass", "minecraft:glass[facing=nowhere]"),
        good.replace("minecraft:stone_brick_slab[type=bottom]", "minecraft:sand"),
        good.replace(r#""cells": ["#, r#""cells": [1, 7, "#),
        good.replace(r#""cells": ["#, r#""cells": [1, 1, "#),
        good.replace(r#""cells": ["#, r#""cells": [0, 1, "#),
        good.replace(r#""cells": ["#, r#""cells": [1, "#),
        good.replace(r#""palette": ["#, r#""palette": [1, "#),
        "not json at all".to_string(),
    ];
    for (i, text) in cases.iter().enumerate() {
        assert!(read(text).is_err(), "case {i} was taken");
    }
    // Neither bytes that are no gzip nor a file that unpacks past its bound.
    assert!(Relief::read(b"\x1f\x8bnot gzip at all", false).is_err());
    let bomb = gz(&format!("{}{}", good, " ".repeat(MAX_UNPACKED as usize)));
    assert!(Relief::read(&bomb, false).is_err());
}

#[test]
fn a_relief_holds_only_so_much() {
    let good = relief_text(6, 6.0, "");
    let part = |text: &str, size: &str, cells: &str| {
        text.replace(
            r#""cells": ["#,
            &format!(r#""parts": [{{"u0": 0, "y0": 0, "d_front": 0, "size": {size}, "cells": {cells}}}], "cells": ["#),
        )
    };
    assert!(read(&part(&good, "[2, 2, 2]", "[8, 2]")).is_ok());
    assert!(read(&part(&good, "[65, 1, 1]", "[65, 2]")).is_err());
    assert!(read(&part(&good, "[2, 2, 2]", "[7, 2]")).is_err());
    // A block that falls with nothing under it.
    let gravel = good.replace("minecraft:stone_bricks\"", "minecraft:gravel\"");
    assert!(read(&part(&gravel, "[1, 2, 1]", "[1, 3, 1, 2]")).is_ok());
    assert!(read(&part(&gravel, "[1, 2, 1]", "[1, 0, 1, 2]")).is_err());
    let one = r#"{"u0": 0, "y0": 0, "d_front": 0, "size": [1, 1, 1], "cells": [1, 2]}"#;
    let many = vec![one; 17].join(",");
    let text = good.replace(
        r#""cells": ["#,
        &format!(r#""parts": [{many}], "cells": ["#),
    );
    assert!(read(&text).is_err());
    // A part beyond the margins or deeper than the halo allows; empty boxes count whole.
    assert!(read(&part(&good, "[2, 2, 2]", "[8, 2]").replace(r#""u0": 0"#, r#""u0": 6"#)).is_err());
    assert!(
        read(&part(&good, "[2, 2, 2]", "[8, 2]").replace(r#""u0": 0"#, r#""u0": -2"#)).is_err()
    );
    assert!(read(&part(&good, "[1, 1, 17]", "[17, 2]")).is_ok());
    assert!(read(&part(&good, "[1, 1, 18]", "[18, 2]")).is_err());
    let wide = relief_text(64, 64.0, "");
    let empty = r#"{"u0": 0, "y0": 0, "d_front": 0, "size": [64, 256, 16], "cells": [262144, 0]}"#;
    let eight = wide.replace(
        r#""cells": ["#,
        &format!(r#""parts": [{}], "cells": ["#, [empty; 8].join(",")),
    );
    assert!(read(&eight).is_err());
    // More owned cells than a relief may hold, without spending the memory to show it.
    assert!(runs(&[2_000_001, 1], 2_000_001, 1, &mut 0).is_err());
    assert!(runs(&[u32::MAX, 1], 4, 1, &mut 0).is_err());
}

#[test]
fn a_block_beyond_the_table_waits_for_a_world_that_takes_it() {
    let text = relief_text(6, 6.0, "").replace("minecraft:glass", "minecraft:verdant_froglight");
    let e = read(&text).err().unwrap();
    assert_eq!(e, crate::landmarks::BEYOND_TABLE);
    assert!(Relief::read(&gz(&text), true).is_ok_and(|r| r.beyond_table));
}

#[test]
fn a_plan_is_kept_for_its_ring_in_this_run_only() {
    keep(990_001, plan(8, 0.0));
    assert!(plan_for(990_001).is_some());
    assert!(plan_for(990_002).is_none());
    next_run();
    assert!(plan_for(990_001).is_none());
    keep(990_002, plan(8, 0.0));
    forget();
    assert!(plan_for(990_002).is_none());
}

// Trees keep off what a kept relief lays, its raised parts too, and the block round it.
#[test]
fn a_kept_relief_holds_the_columns_it_lays_and_the_block_round_them() {
    let part = r#", "parts": [{"kind": "tower", "u0": 4, "y0": 9, "d_front": 8, "size": [3, 2, 2],
        "cells": [12, 2]}]"#;
    let r = Arc::new(Relief::read(&gz(&relief_text(15, 15.0, part)), true).unwrap());
    let d_max = r.d_max;
    let (front, nodes, ring) = wall(15.0, 0.0);
    let p = Plan::new(r, &front, &nodes, &ring).unwrap();
    let w = laid(&p);
    let (face, c) = (p.shown()[0].t, p.shown()[0].c);
    assert!(
        w.keys().any(|&(_, _, z)| z > face + d_max + 1),
        "the part stands out"
    );
    keep(990_003, p);
    let masks = held_masks();
    assert_eq!(masks.len(), 1);
    let held = |x: i32, z: i32| masks[0].contains(x, z);
    for &(x, _, z) in w.keys() {
        let round = (-1..=1).flat_map(|dx| (-1..=1).map(move |dz| (x + dx, z + dz)));
        assert!(round.into_iter().all(|(x, z)| held(x, z)), "{x} {z}");
    }
    assert!(held(c, face + d_max + 1) && !held(c, face + d_max + 2));
    next_run();
    assert!(held_masks().is_empty());
}

/// Every cell a building with a relief lays into an editor over `area`, with its states.
fn building_cells(
    area: (i32, i32, i32, i32),
    way: &crate::osm_parser::ProcessedWay,
) -> HashMap<(i32, i32, i32), String> {
    building_cells_in(area, way, false)
}

/// As `building_cells`, furnished inside where `interior`.
fn building_cells_in(
    area: (i32, i32, i32, i32),
    way: &crate::osm_parser::ProcessedWay,
    interior: bool,
) -> HashMap<(i32, i32, i32), String> {
    use crate::element_processing::building_facade::BuildingContext;
    use crate::element_processing::buildings;
    use crate::floodfill_cache::{CoordinateBitmap, FloodFillCache};
    let xz = XZBBox::rect_from_min_max(area.0, area.1, area.2, area.3).unwrap();
    let mut editor = test_editor(&xz);
    let mut args = crate::element_processing::building_test_support::flat_ground_args();
    args.interior = interior;
    let cache = FloodFillCache::new();
    let empty = CoordinateBitmap::new_empty();
    let groups = fnv::FnvHashMap::default();
    let ctx = BuildingContext {
        flood_fill_cache: &cache,
        building_passages: &empty,
        rail_passages: crate::element_processing::railways::RailPassages::none(),
        road_mask: &empty,
        building_footprints: &empty,
        group_members: &groups,
        relation_part_groups: &Default::default(),
        neighbour_heights: buildings::no_neighbour_heights(),
        party_tops: buildings::no_party_tops(),
        inset_plan: buildings::no_inset_plan(),
        row_runs: buildings::no_row_runs(),
        interior_uses: crate::element_processing::subprocessor::interior::InteriorUseIndex::empty(),
        streets: None,
        eras: None,
        bridge_decks: None,
    };
    buildings::generate_buildings(&mut editor, way, &args, None, None, &ctx, way.id);
    let mut cells = HashMap::new();
    for x in area.0..=area.2 {
        for z in area.1..=area.3 {
            for y in -4..48 {
                if let Some(b) = editor.get_block_absolute(x, y, z).filter(|b| *b != AIR) {
                    let props = editor.block_properties_absolute(x, y, z);
                    cells.insert((x, y, z), format!("{} {props:?}", b.name()));
                }
            }
        }
    }
    cells
}

#[test]
fn a_building_cut_by_a_tile_line_lays_the_same_cells_on_either_side() {
    use crate::osm_parser::{ProcessedNode, ProcessedWay};
    let (front, nodes, ring) = wall(24.0, 20.0);
    let id = 990_200;
    let way = ProcessedWay {
        id,
        nodes: ring
            .iter()
            .enumerate()
            .map(|(i, &(x, z))| ProcessedNode {
                id: id * 10 + (i % 4) as u64,
                tags: Default::default(),
                x,
                z,
            })
            .collect(),
        tags: crate::element_processing::building_test_support::tag_map(&[
            ("building", "yes"),
            ("building:levels", "3"),
        ]),
    };
    keep(id, Plan::new(relief(24), &front, &nodes, &ring).unwrap());
    let whole = building_cells((60, 60, 170, 170), &way);
    // The front is laid: its cornice slab stands over the eave.
    assert!(whole.values().any(|s| s.starts_with("stone_brick_slab")));
    let cut = 112;
    let west = building_cells((60, 60, cut - 1, 170), &way);
    let east = building_cells((cut, 60, 170, 170), &way);
    let mut halves = west;
    halves.extend(east);
    assert_eq!(whole.len(), halves.len());
    for (cell, block) in &whole {
        assert_eq!(halves.get(cell), Some(block), "{cell:?}");
    }
}

/// A relief made in as many columns as the wall at `angle` has over its 31 metres.
fn exact(angle: f64) -> Plan {
    let (front, nodes, ring) = wall(31.0, angle);
    let columns = lay::wall_columns(&front, (0.0, 31.0));
    let file = gz(&relief_text_over(columns, 31.0, 31.0, ""));
    let mut r = Relief::read(&file, true).unwrap();
    r.span = (0.0, 31.0);
    Plan::new(Arc::new(r), &front, &nodes, &ring).unwrap()
}

#[test]
fn a_relief_as_wide_as_its_wall_is_laid_one_to_one_at_any_angle() {
    for angle in [0.0, 10.0, 20.0, 30.0, 40.0, 44.5, -44.5] {
        let p = exact(angle);
        let us: Vec<usize> = p.shown().iter().map(|s| s.u).collect();
        assert!(p.tally.exact, "{angle}");
        assert_eq!(us, (0..p.tally.columns).collect::<Vec<_>>(), "{angle}");
        let cols: Vec<i32> = p.shown().iter().map(|s| s.c).collect();
        assert!(cols.windows(2).all(|w| w[1] == w[0] + 1), "{angle}");
    }
}

#[test]
fn a_wall_wider_than_its_relief_is_not_stretched() {
    let (front, nodes, ring) = wall(31.0, 10.0);
    let columns = lay::wall_columns(&front, (0.0, 31.0));
    let mut r = Relief::read(&gz(&relief_text_over(columns - 1, 31.0, 31.0, "")), true).unwrap();
    r.span = (0.0, 31.0);
    let err = Plan::new(Arc::new(r), &front, &nodes, &ring).err().unwrap();
    assert!(err.contains("fewer than its wall's"), "{err}");
}

#[test]
fn where_every_column_is_a_step_courses_and_glass_follow_the_stairs() {
    let p = exact(44.5);
    let w = laid(&p);
    let shown = p.shown();
    assert!(shown.windows(2).all(|w| (w[1].t - w[0].t).abs() <= 2));
    let mut across = 0;
    for pair in shown.windows(2) {
        let (a, b) = (pair[0], pair[1]);
        if a.t == b.t {
            continue;
        }
        let (hi, lo) = if a.t > b.t { (a, b) } else { (b, a) };
        // The cornice runs on round the step, no deeper than the prouder face's.
        let cornice = |t: i32| w.get(&(lo.c, 10 + EAVE as i32, t)).map(String::as_str);
        assert_eq!(cornice(hi.t + 1), Some("stone_brick_slab"), "{lo:?}");
        assert_eq!(cornice(hi.t + 2), None, "{lo:?}");
    }
    // A front all glass cannot keep its steps off it: the glass follows the stairs.
    let (front, nodes, ring) = wall(31.0, 44.5);
    let columns = lay::wall_columns(&front, (0.0, 31.0));
    let text = relief_text_behind(columns, 31.0, 31.0, "", AIR_V)
        .replace("minecraft:stone_bricks", "minecraft:white_stained_glass");
    let mut r = Relief::read(&gz(&text), true).unwrap();
    r.span = (0.0, 31.0);
    let p = Plan::new(Arc::new(r), &front, &nodes, &ring).unwrap();
    let w = laid(&p);
    for pair in p.shown().windows(2) {
        let (a, b) = (pair[0], pair[1]);
        let (hi, lo) = if a.t > b.t { (a, b) } else { (b, a) };
        if hi.t - lo.t == 1 {
            assert!(w[&(hi.c, 14, hi.t - 1)].contains("glass"), "{hi:?}");
            across += 1;
        }
    }
    assert!(across > 0);
}

#[test]
fn the_wall_counts_its_columns_as_the_relief_is_laid() {
    let (front, _, _) = wall(31.0, 0.0);
    assert_eq!(lay::wall_columns(&front, (0.0, 31.0)), 31);
    for angle in [10.0, 30.0, 44.5] {
        let (front, _, _) = wall(31.0, angle);
        let n = lay::wall_columns(&front, (0.0, 31.0));
        assert!(
            (n as f64 - 31.0 * f64::to_radians(angle).cos()).abs() <= 1.0,
            "{angle}: {n}"
        );
        assert_eq!(exact(angle).shown().len(), n);
    }
}

#[test]
fn a_front_beyond_the_world_or_far_from_its_anchor_is_refused_before_anything_is_counted() {
    let r = relief(10);
    let far = [(0.0, 0.0), (f64::MAX, 3.0)];
    let infinite = [(0.0, 0.0), (f64::INFINITY, f64::NEG_INFINITY)];
    let zigzag: Vec<(f64, f64)> = (0..30)
        .map(|i| (100.0 + 300.0 * f64::from(i % 2), 100.0))
        .collect();
    for front in [&far[..], &infinite[..], &zigzag[..]] {
        assert_eq!(lay::wall_columns(front, (0.0, 10.0)), 0);
        let nodes: Vec<(i32, i32)> = front.iter().map(|p| (p.0 as i32, p.1 as i32)).collect();
        assert!(Plan::new(r.clone(), front, &nodes, &[(0, 0), (i32::MAX, 0), (0, 0)]).is_err());
    }
    // Nodes at the ends of the integers are compared without overflow.
    let ring = [(i32::MIN, 0), (i32::MAX, 0), (i32::MIN, 0)];
    assert!(!lay::on_ring(&ring, &[(i32::MAX, i32::MIN), (0, 0)]));
    let (front, _, _) = wall(10.0, 20.0);
    assert!(lay::front_holds(&front, (105.0, 105.0)).is_ok());
    assert!(lay::front_holds(&front, (105.0, 900.0)).is_err());
}

#[test]
fn a_relief_as_wide_as_a_jogged_wall_lays_each_column_on_its_own_line() {
    // Twelve metres on z 100, a setback of three, nineteen more on z 97.
    let front = [(100.3, 100.4), (112.3, 100.4), (112.3, 97.4), (131.3, 97.4)];
    let nodes = [(100, 100), (112, 100), (112, 97), (131, 97)];
    let ring = [
        nodes[0],
        nodes[1],
        nodes[2],
        nodes[3],
        (131, 85),
        (100, 85),
        nodes[0],
    ];
    let p = Plan::new(relief(31), &front, &nodes, &ring).unwrap();
    assert!(p.tally.exact);
    let shown = p.shown();
    assert_eq!(
        shown.iter().map(|s| s.u).collect::<Vec<_>>(),
        (0..31).collect::<Vec<_>>()
    );
    for s in shown {
        assert_eq!(s.t, if s.c < 112 { 100 } else { 97 }, "{s:?}");
    }
}

#[test]
fn a_step_of_any_depth_is_closed_and_glass_across_it_follows() {
    let text = relief_text_behind(10, 10.0, 10.0, "", AIR_V);
    let open = Arc::new(Relief::read(&gz(&text), true).unwrap());
    let (front, nodes, ring) = wall(10.0, 0.0);
    let p = Plan::new(open, &front, &nodes, &ring).unwrap();
    let (c0, t0) = (p.shown()[0].c, p.shown()[0].t);
    // Two deep across a window (2, 3), one between piers (4, 5), two from a window to a pier (7, 8).
    let ts = [0, 0, 0, -2, -2, -3, -3, -3, -5, -5];
    let shown = (0..10)
        .map(|u| Shown {
            c: c0 + u as i32,
            u,
            t: t0 + ts[u],
        })
        .collect();
    let w = laid(&p.with_shown(shown));
    for u in [2, 4, 7] {
        let (k, c, t) = (ts[u] - ts[u + 1], c0 + u as i32, t0 + ts[u]);
        for d in 1..=k {
            for y in 0..EAVE as i32 {
                let cell = w.get(&(c, 10 + y, t - d)).map(String::as_str);
                // Glass where the window meets the street or another window across the step;
                // behind it, beside the further face, the way inside stays open.
                let glazed = u % 4 >= 2 && (2..7).contains(&y);
                let window = glazed && (d < k || (u + 1) % 4 >= 2);
                if glazed && !window {
                    continue;
                }
                match window {
                    true => assert_eq!(cell, Some("glass"), "{u} {d} {y}"),
                    false => assert!(cell.is_some(), "open behind {u} at {d} {y}"),
                }
            }
        }
    }
}

#[test]
fn a_margin_lays_only_what_stands_before_the_plane() {
    let mut cells = front_cells(10, 1, WALL);
    let layers = (D[1] - D[0] + 1) as usize;
    for a in [0, 11] {
        for y in 0..EAVE {
            cells[(a * ROWS + y) * layers + (0 - D[0]) as usize] = WALL;
        }
    }
    let r = Relief::read(&gz(&relief_text_cells(10, 10.0, 10.0, "", &cells)), true).unwrap();
    let (front, nodes, ring) = wall(10.0, 0.0);
    let p = Plan::new(Arc::new(r), &front, &nodes, &ring).unwrap();
    let w = laid(&p);
    let (first, last) = (p.shown()[0], p.shown()[9]);
    for y in 0..EAVE as i32 {
        assert!(!w.contains_key(&(first.c - 1, 10 + y, first.t)));
        assert!(!w.contains_key(&(last.c + 1, 10 + y, last.t)));
    }
}

#[test]
fn before_a_laid_relief_no_door_footing_awning_or_sign_of_the_generator_stays() {
    use crate::osm_parser::{ProcessedNode, ProcessedWay};
    let (front, nodes, ring) = wall(24.0, 0.0);
    let id = 990_300;
    let way = ProcessedWay {
        id,
        nodes: ring
            .iter()
            .enumerate()
            .map(|(i, &(x, z))| ProcessedNode {
                id: id * 10 + (i % 4) as u64,
                tags: Default::default(),
                x,
                z,
            })
            .collect(),
        tags: crate::element_processing::building_test_support::tag_map(&[
            ("building", "retail"),
            ("shop", "bakery"),
            ("name", "Bakery"),
            ("building:levels", "3"),
        ]),
    };
    let p = Plan::new(relief(24), &front, &nodes, &ring).unwrap();
    let shown = p.shown().to_vec();
    keep(id, p);
    let cells = building_cells((60, 60, 170, 170), &way);
    let t = shown[0].t;
    let slab = cells
        .iter()
        .find(|((x, _, z), s)| *x == shown[3].c && *z == t + 1 && s.starts_with("stone_brick_slab"))
        .map(|((_, y, _), _)| *y)
        .unwrap();
    let base = slab - EAVE as i32;
    let own = [
        "stone_bricks",
        "glass",
        "stone_brick_slab",
        "stone_brick_stairs",
        "oak_door",
        "bricks",
    ];
    let mut foreign = Vec::new();
    for s in &shown {
        for z in t..=t + 3 {
            for y in base - 3..base + EAVE as i32 {
                if let Some(state) = cells.get(&(s.c, y, z)) {
                    let name = state.split(' ').next().unwrap();
                    if !own.contains(&name) && (z > t || y >= base) {
                        foreign.push(((s.c, y - base, z - t), name.to_string()));
                    }
                }
            }
        }
    }
    assert!(foreign.is_empty(), "{foreign:?}");
}

#[test]
fn north_and_east_facing_fronts_lay_their_cornice_before_their_face() {
    // Running west the front faces north (-z); running north it faces east (+x).
    for (angle, out) in [(180.0, (0, -1)), (-90.0, (1, 0)), (0.0, (0, 1))] {
        let w = laid(&plan(12, angle));
        let face = |s: Option<&String>| {
            s.is_some_and(|s| {
                ["stone_bricks", "glass", "oak_door"]
                    .iter()
                    .any(|f| s.starts_with(f))
            })
        };
        let slabs: Vec<_> = w
            .iter()
            .filter(|(_, s)| s.starts_with("stone_brick_slab"))
            .map(|(p, _)| *p)
            .collect();
        assert!(slabs.len() >= 10, "{angle}");
        for (x, y, z) in slabs {
            assert!(
                face(w.get(&(x - out.0, y - 1, z - out.1))),
                "{angle}: {x} {z}"
            );
            assert!(!face(w.get(&(x, y - 1, z))), "{angle}: {x} {z}");
        }
    }
}

#[test]
fn a_ring_wound_the_other_way_from_another_node_lays_the_same_front() {
    let (front, nodes, ring) = wall(20.0, 15.0);
    let other = [ring[2], ring[1], ring[0], ring[3], ring[2]];
    let a = Plan::new(relief(20), &front, &nodes, &ring).unwrap();
    let b = Plan::new(relief(20), &front, &nodes, &other).unwrap();
    let cells = |p: &Plan| {
        p.shown()
            .iter()
            .map(|s| (s.c, s.u, s.t))
            .collect::<Vec<_>>()
    };
    assert_eq!(cells(&a), cells(&b));
    assert_eq!(laid(&a), laid(&b));
}

#[test]
fn a_relief_as_wide_as_a_front_of_several_nodes_lays_each_wall_column_once() {
    let fronts: [&[(f64, f64)]; 3] = [
        &[(100.6, 100.4), (112.4, 100.4), (131.6, 100.4)],
        &[
            (100.6, 100.4),
            (107.3, 100.4),
            (112.4, 100.4),
            (119.85, 100.4),
            (131.6, 100.4),
        ],
        &[
            (100.6, 100.4),
            (109.7, 100.4),
            (109.7, 98.2),
            (124.15, 98.2),
            (131.6, 98.2),
        ],
    ];
    for front in fronts {
        let nodes: Vec<(i32, i32)> = front.iter().map(|p| (p.0 as i32, p.1 as i32)).collect();
        let mut ring = nodes.clone();
        ring.extend([(131, 85), (100, 85), nodes[0]]);
        let wall = lay::wall_columns(front, (0.0, 31.0));
        let r = Relief::read(&gz(&relief_text_over(wall, 31.0, 31.0, "")), true).unwrap();
        let p = Plan::new(Arc::new(r), front, &nodes, &ring).unwrap();
        let cols: Vec<i32> = p.shown().iter().map(|s| s.c).collect();
        let us: Vec<usize> = p.shown().iter().map(|s| s.u).collect();
        assert_eq!(
            cols,
            (101..101 + wall as i32).collect::<Vec<_>>(),
            "{front:?}"
        );
        assert_eq!(us, (0..wall).collect::<Vec<_>>(), "{front:?}");
        assert!(p.tally.exact, "{front:?}");
    }
}

#[test]
fn a_deep_step_leaves_a_door_open_and_closes_nothing_past_the_reliefs_depth() {
    let text = relief_text_behind(10, 10.0, 10.0, "", AIR_V);
    let open = Arc::new(Relief::read(&gz(&text), true).unwrap());
    let (front, nodes, ring) = wall(10.0, 0.0);
    let p = Plan::new(open, &front, &nodes, &ring).unwrap();
    let (c0, t0) = (p.shown()[0].c, p.shown()[0].t);
    // The door stands in column 5, two before column 6; column 2 four before column 3.
    let ts = [0, 0, 0, -4, -4, -4, -6, -6, -6, -6];
    let shown = (0..10)
        .map(|u| Shown {
            c: c0 + u as i32,
            u,
            t: t0 + ts[u],
        })
        .collect();
    let w = laid(&p.with_shown(shown));
    let door = (c0 + 5, t0 - 4);
    for y in 0..2 {
        assert!(
            !w.contains_key(&(door.0, 10 + y, door.1 - 1)),
            "door row {y}"
        );
    }
    assert!(w.contains_key(&(door.0, 12, door.1 - 1)));
    // The relief reaches two layers behind its face; nothing deeper.
    for y in 0..EAVE as i32 {
        for d in 3..=4 {
            assert!(!w.contains_key(&(c0 + 2, 10 + y, t0 - d)), "{y} {d}");
        }
    }
}

#[test]
fn the_relief_repaints_the_wall_ring_and_leaves_floors_and_furniture_inside() {
    use crate::osm_parser::{ProcessedNode, ProcessedWay};
    let (front, nodes, ring) = wall(24.0, 0.0);
    let id = 990_400;
    let way = ProcessedWay {
        id,
        nodes: ring
            .iter()
            .enumerate()
            .map(|(i, &(x, z))| ProcessedNode {
                id: id * 10 + (i % 4) as u64,
                tags: Default::default(),
                x,
                z,
            })
            .collect(),
        tags: crate::element_processing::building_test_support::tag_map(&[
            ("building", "yes"),
            ("building:levels", "3"),
        ]),
    };
    keep(id, Plan::new(relief(24), &front, &nodes, &ring).unwrap());
    let cells = building_cells((60, 60, 170, 170), &way);
    let painted = |x: i32, z: i32| {
        (-4..48).any(|y| {
            cells
                .get(&(x, y, z))
                .is_some_and(|s| s.starts_with("bricks "))
        })
    };
    // The back wall takes the relief's wall block; the cells just inside it keep the interior's.
    assert!((102..122).any(|x| painted(x, 88)));
    let inside: Vec<i32> = (102..122).filter(|&x| painted(x, 89)).collect();
    assert!(inside.is_empty(), "{inside:?}");
}

#[test]
fn an_interior_keeps_out_of_the_cells_the_relief_writes_and_no_more() {
    use crate::osm_parser::{ProcessedNode, ProcessedWay};
    use std::collections::HashSet;
    let air_behind = gz(&relief_text_behind(24, 24.0, 24.0, "", AIR_V));
    let air_behind = Arc::new(Relief::read(&air_behind, true).unwrap());
    for (id, angle, r) in [
        (990_500, 0.0, relief(24)),
        (990_501, 20.0, relief(24)),
        (990_502, 0.0, air_behind),
    ] {
        let (front, nodes, ring) = wall(24.0, angle);
        let way = ProcessedWay {
            id,
            nodes: ring
                .iter()
                .enumerate()
                .map(|(i, &(x, z))| ProcessedNode {
                    id: id * 10 + (i % 4) as u64,
                    tags: Default::default(),
                    x,
                    z,
                })
                .collect(),
            tags: crate::element_processing::building_test_support::tag_map(&[
                ("building", "yes"),
                ("building:levels", "3"),
            ]),
        };
        let plan = Plan::new(r, &front, &nodes, &ring).unwrap();
        let written = plan.written();
        let us = plan.shown().iter().map(|s| s.u);
        let faces: Vec<((i32, i32), usize)> = plan.face_cells().zip(us).collect();
        keep(id, plan);
        let area = (60, 60, 170, 170);
        let bare = building_cells_in(area, &way, false);
        let furnished = building_cells_in(area, &way, true);
        // The relief's door stands on its row 0.
        let door = faces.iter().find(|f| f.1 == 12).unwrap().0;
        let base = (-4..48)
            .find(|&y| {
                bare.get(&(door.0, y, door.1))
                    .is_some_and(|s| s.starts_with("oak_door"))
            })
            .unwrap();
        let laid: HashSet<(i32, i32, i32)> = written
            .iter()
            .map(|&((x, z), y, _)| (x, base + y, z))
            .collect();
        let differs = |c: &(i32, i32, i32)| bare.get(c) != furnished.get(c);
        let mut cut: Vec<_> = laid
            .iter()
            .filter(|c| differs(c))
            .map(|c| (*c, bare.get(c), furnished.get(c)))
            .collect();
        cut.sort();
        assert!(cut.is_empty(), "{id}: {cut:?}");
        let cells: HashSet<(i32, i32, i32)> =
            bare.keys().chain(furnished.keys()).copied().collect();
        assert!(
            cells.iter().any(|c| !laid.contains(c) && differs(c)),
            "{id}"
        );
        // The interior's ladder neither stands in nor hangs on a cell the relief writes.
        let columns: HashSet<(i32, i32)> = written.iter().map(|w| w.0).collect();
        let near = |x: i32, z: i32| {
            [(0, 0), (1, 0), (-1, 0), (0, 1), (0, -1)]
                .iter()
                .any(|d| columns.contains(&(x + d.0, z + d.1)))
        };
        for (c, s) in &furnished {
            let ladder = s.starts_with("ladder") && differs(c);
            assert!(!(ladder && near(c.0, c.2)), "{id}: ladder at {c:?}");
        }
        // Where the relief writes nothing behind its inner wall, partitions run on to that wall.
        if id == 990_500 {
            let inner = faces[0].0 .1 - 1;
            let walled = |x: i32, z: i32| {
                (-4..46).any(|y| {
                    let b = furnished.get(&(x, y, z));
                    let run =
                        |k| furnished.get(&(x, y + k, z)) == b && bare.get(&(x, y + k, z)) != b;
                    b.is_some() && (0..3).all(run)
                })
            };
            assert!(
                (95..130).any(|x| (1..4).all(|k| walled(x, inner - k))),
                "no partition reaches the inner wall"
            );
        }
    }
}

#[test]
fn a_window_recess_at_a_step_is_closed_and_an_arch_from_the_ground_stays_open() {
    let mut cells = front_cells(10, 1, AIR_V);
    let layers = (D[1] - D[0] + 1) as usize;
    let at = |u: usize, y: usize, d: i32| ((u + 1) * ROWS + y) * layers + (d - D[0]) as usize;
    // Windows set back two layers behind an open recess; an arch three rows high in column 1.
    for u in (0..10).filter(|u| u % 4 >= 2) {
        for y in 2..7 {
            cells[at(u, y, 0)] = AIR_V;
            cells[at(u, y, -1)] = AIR_V;
            cells[at(u, y, -2)] = GLASS;
        }
    }
    for y in 0..3 {
        cells[at(1, y, 0)] = AIR_V;
    }
    let r = Relief::read(&gz(&relief_text_cells(10, 10.0, 10.0, "", &cells)), true).unwrap();
    let (front, nodes, ring) = wall(10.0, 0.0);
    let p = Plan::new(Arc::new(r), &front, &nodes, &ring).unwrap();
    let (c0, t0) = (p.shown()[0].c, p.shown()[0].t);
    let ts = [0, 0, -1, -2, -2, -2, -2, -2, -2, -2];
    let shown = (0..10)
        .map(|u| Shown {
            c: c0 + u as i32,
            u,
            t: t0 + ts[u],
        })
        .collect();
    let w = laid(&p.with_shown(shown));
    for y in 0..3 {
        for d in 1..=2 {
            assert!(!w.contains_key(&(c0 + 1, 10 + y, t0 - d)), "arch {y} {d}");
        }
    }
    // The pier's side beside the recess next to it is closed as deep as the recess goes.
    for y in 3..7 {
        assert!(w.contains_key(&(c0 + 1, 10 + y, t0 - 2)), "pier {y}");
    }
    // A window's own recess keeps its depth; its glass stays where it was drawn.
    for y in 2..7 {
        assert!(!w.contains_key(&(c0 + 2, 10 + y, t0 - 2)), "{y}");
        assert_eq!(
            w.get(&(c0 + 2, 10 + y, t0 - 3)).map(String::as_str),
            Some("glass")
        );
    }
}

#[test]
fn a_wider_relief_on_a_front_of_several_nodes_still_lays_every_wall_column() {
    let fronts: [&[(f64, f64)]; 3] = [
        &[(100.6, 100.4), (112.4, 100.4), (131.6, 100.4)],
        &[
            (100.6, 100.4),
            (107.3, 100.4),
            (112.4, 100.4),
            (119.85, 100.4),
            (131.6, 100.4),
        ],
        &[
            (100.6, 100.4),
            (109.7, 100.4),
            (109.7, 98.2),
            (124.15, 98.2),
            (131.6, 98.2),
        ],
    ];
    for front in fronts {
        let nodes: Vec<(i32, i32)> = front.iter().map(|p| (p.0 as i32, p.1 as i32)).collect();
        let mut ring = nodes.clone();
        ring.extend([(131, 85), (100, 85), nodes[0]]);
        let wall = lay::wall_columns(front, (0.0, 31.0));
        let r = Relief::read(&gz(&relief_text_over(wall + 4, 31.0, 31.0, "")), true).unwrap();
        let p = Plan::new(Arc::new(r), front, &nodes, &ring).unwrap();
        let cols: Vec<i32> = p.shown().iter().map(|s| s.c).collect();
        assert_eq!(
            cols,
            (101..101 + wall as i32).collect::<Vec<_>>(),
            "{front:?}"
        );
        assert!(p.shown().windows(2).all(|w| w[1].u >= w[0].u), "{front:?}");
        assert!(!p.tally.exact);
    }
}

#[test]
fn a_window_set_behind_a_sill_beside_a_step_shows_no_inside() {
    let mut cells = front_cells(10, 1, AIR_V);
    let layers = (D[1] - D[0] + 1) as usize;
    let at = |u: usize, y: usize, d: i32| ((u + 1) * ROWS + y) * layers + (d - D[0]) as usize;
    // A slab before the glass, the glass a layer back, nothing of the relief's behind it.
    for u in (0..10).filter(|u| u % 4 >= 2) {
        for y in 2..7 {
            cells[at(u, y, 0)] = SLAB;
            cells[at(u, y, -1)] = GLASS;
        }
    }
    let r = Relief::read(&gz(&relief_text_cells(10, 10.0, 10.0, "", &cells)), true).unwrap();
    let (front, nodes, ring) = wall(10.0, 0.0);
    let p = Plan::new(Arc::new(r), &front, &nodes, &ring).unwrap();
    let (c0, t0) = (p.shown()[0].c, p.shown()[0].t);
    let ts = [0, 0, -1, -1, -1, -1, -1, -1, -1, -1];
    let shown = (0..10)
        .map(|u| Shown {
            c: c0 + u as i32,
            u,
            t: t0 + ts[u],
        })
        .collect();
    let w = laid(&p.with_shown(shown));
    // Seen through the window's glass, the pier's side is closed as deep as the glass stands.
    for y in 2..7 {
        assert!(w.contains_key(&(c0 + 1, 10 + y, t0 - 2)), "{y}");
    }
}

#[test]
fn a_steps_side_behind_a_windows_glass_is_wall_not_glass() {
    let mut cells = front_cells(10, 1, AIR_V);
    let layers = (D[1] - D[0] + 1) as usize;
    let at = |u: usize, y: usize, d: i32| ((u + 1) * ROWS + y) * layers + (d - D[0]) as usize;
    // A window a layer back, nothing of the relief's behind its glass.
    for u in (0..10).filter(|u| u % 4 >= 2) {
        for y in 2..7 {
            cells[at(u, y, 0)] = AIR_V;
            cells[at(u, y, -1)] = GLASS;
            cells[at(u, y, -2)] = 0;
        }
    }
    let r = Relief::read(&gz(&relief_text_cells(10, 10.0, 10.0, "", &cells)), true).unwrap();
    let (front, nodes, ring) = wall(10.0, 0.0);
    let p = Plan::new(Arc::new(r), &front, &nodes, &ring).unwrap();
    let (c0, t0) = (p.shown()[0].c, p.shown()[0].t);
    let ts = [0, 0, 0, -1, -1, -1, -1, -1, -1, -1];
    let shown = (0..10)
        .map(|u| Shown {
            c: c0 + u as i32,
            u,
            t: t0 + ts[u],
        })
        .collect();
    let w = laid(&p.with_shown(shown));
    // Seen through the further window, the cell behind the nearer one's glass is wall.
    for y in 2..7 {
        let cell = w.get(&(c0 + 2, 10 + y, t0 - 2)).map(String::as_str);
        assert_eq!(cell, Some("bricks"), "{y}");
    }
}

#[test]
fn a_door_set_back_and_an_arch_over_a_threshold_stay_open_at_a_deep_step() {
    let mut cells = front_cells(10, 1, AIR_V);
    let layers = (D[1] - D[0] + 1) as usize;
    let at = |u: usize, y: usize, d: i32| ((u + 1) * ROWS + y) * layers + (d - D[0]) as usize;
    // Column 1 a door a layer back; column 4 an arch three rows high over a slab threshold.
    for y in 0..2 {
        cells[at(1, y, 0)] = AIR_V;
        cells[at(1, y, -1)] = DOOR;
    }
    cells[at(4, 0, 0)] = SLAB;
    for y in 1..3 {
        cells[at(4, y, 0)] = AIR_V;
    }
    let r = Relief::read(&gz(&relief_text_cells(10, 10.0, 10.0, "", &cells)), true).unwrap();
    let (front, nodes, ring) = wall(10.0, 0.0);
    let p = Plan::new(Arc::new(r), &front, &nodes, &ring).unwrap();
    let (c0, t0) = (p.shown()[0].c, p.shown()[0].t);
    let ts = [0, 0, -2, -2, 0, -2, -2, -2, -2, -2];
    let shown = (0..10)
        .map(|u| Shown {
            c: c0 + u as i32,
            u,
            t: t0 + ts[u],
        })
        .collect();
    let w = laid(&p.with_shown(shown));
    for y in 0..2 {
        assert!(!w.contains_key(&(c0 + 1, 10 + y, t0 - 2)), "door {y}");
    }
    for y in 1..3 {
        assert!(!w.contains_key(&(c0 + 4, 10 + y, t0 - 2)), "arch {y}");
    }
}

#[test]
fn an_undercut_piece_shows_no_relief_column_twice_and_a_lone_column_takes_its_nearest() {
    // The chain runs back on itself between its second and third nodes.
    let front = [(100.6, 100.4), (116.4, 100.4), (112.4, 97.4), (131.6, 97.4)];
    let nodes: Vec<(i32, i32)> = front.iter().map(|p| (p.0 as i32, p.1 as i32)).collect();
    let mut ring = nodes.clone();
    ring.extend([(131, 85), (100, 85), nodes[0]]);
    let wall = lay::wall_columns(&front, (0.0, 31.0));
    let r = Relief::read(&gz(&relief_text_over(wall + 3, 31.0, 31.0, "")), true).unwrap();
    let p = Plan::new(Arc::new(r), &front, &nodes, &ring).unwrap();
    let mut us: Vec<usize> = p.shown().iter().map(|s| s.u).collect();
    let n = us.len();
    us.dedup();
    assert_eq!(us.len(), n, "{us:?}");
    // Relief columns all at one end: a piece at the other takes the nearest, shown twice.
    let front = [(100.6, 100.4), (127.8, 100.4), (131.6, 100.4)];
    let nodes: Vec<(i32, i32)> = front.iter().map(|p| (p.0 as i32, p.1 as i32)).collect();
    let mut ring = nodes.clone();
    ring.extend([(131, 85), (100, 85), nodes[0]]);
    let wall = lay::wall_columns(&front, (0.0, 31.0));
    let along: Vec<String> = (0..wall + 2)
        .map(|u| format!("{:.2}", 0.5 + u as f64 * 0.8))
        .collect();
    let text = relief_text_over(wall + 2, 31.0, 31.0, "");
    let i = text.find("\"along_m\": [").unwrap();
    let j = i + text[i..].find(']').unwrap();
    let text = format!(
        "{}\"along_m\": [{}{}",
        &text[..i],
        along.join(","),
        &text[j..]
    );
    let mut r = Relief::read(&gz(&text), true).unwrap();
    r.span = (0.0, 31.0);
    let p = Plan::new(Arc::new(r), &front, &nodes, &ring).unwrap();
    let cols: Vec<i32> = p.shown().iter().map(|s| s.c).collect();
    assert_eq!(cols, (101..101 + wall as i32).collect::<Vec<_>>());
    let late: Vec<usize> = p
        .shown()
        .iter()
        .filter(|s| s.c >= 128)
        .map(|s| s.u)
        .collect();
    assert!(late.windows(2).all(|w| w[0] == w[1]), "{late:?}");
}

#[test]
fn a_wall_column_two_pieces_cover_is_laid_at_the_street_most_face() {
    // The chain steps out past itself: x 112 to 116 lie under both the inner and the outer piece.
    let front = [(100.6, 97.4), (116.4, 97.4), (112.4, 100.4), (131.6, 100.4)];
    let nodes: Vec<(i32, i32)> = front.iter().map(|p| (p.0 as i32, p.1 as i32)).collect();
    let mut ring = nodes.clone();
    ring.extend([(131, 85), (100, 85), nodes[0]]);
    let wall = lay::wall_columns(&front, (0.0, 31.0));
    let r = Relief::read(&gz(&relief_text_over(wall + 3, 31.0, 31.0, "")), true).unwrap();
    let p = Plan::new(Arc::new(r), &front, &nodes, &ring).unwrap();
    for s in p.shown().iter().filter(|s| (113..=115).contains(&s.c)) {
        assert_eq!(s.t, 100, "{s:?}");
    }
}

#[test]
fn a_piece_running_back_past_the_one_before_shows_no_relief_column_twice() {
    // The second piece runs back past the first one's start, where the relief still runs.
    let front = [(100.6, 100.4), (104.4, 100.4), (96.6, 98.4), (131.6, 98.4)];
    let nodes: Vec<(i32, i32)> = front.iter().map(|p| (p.0 as i32, p.1 as i32)).collect();
    let mut ring = nodes.clone();
    ring.extend([(131, 85), (96, 85), nodes[0]]);
    let columns = lay::wall_columns(&front, (-1.5, 30.5)) + 3;
    let along: Vec<String> = (0..columns)
        .map(|u| format!("{:.2}", u as f64 * 31.0 / (columns - 1) as f64 - 1.0))
        .collect();
    let text = relief_text_over(columns, 31.0, 31.0, "");
    let i = text.find("\"along_m\": [").unwrap();
    let j = i + text[i..].find(']').unwrap();
    let text = format!(
        "{}\"along_m\": [{}{}",
        &text[..i],
        along.join(","),
        &text[j..]
    );
    let r = Relief::read(&gz(&text), true).unwrap();
    let p = Plan::new(Arc::new(r), &front, &nodes, &ring).unwrap();
    assert!(p.shown().iter().any(|s| s.c < 100), "{:?}", p.shown());
    let mut us: Vec<usize> = p.shown().iter().map(|s| s.u).collect();
    let n = us.len();
    us.sort();
    us.dedup();
    assert_eq!(us.len(), n, "{:?}", p.shown());
}

#[test]
fn a_window_pair_across_a_two_deep_join_shows_no_backing_and_both_panes() {
    // The front steps two back between x 109 and 110, inside a pair of windows.
    let front = [(100.6, 100.4), (110.5, 100.4), (110.5, 98.4), (131.6, 98.4)];
    let nodes: Vec<(i32, i32)> = front.iter().map(|p| (p.0 as i32, p.1 as i32)).collect();
    let mut ring = nodes.clone();
    ring.extend([(131, 85), (100, 85), nodes[0]]);
    let columns = lay::wall_columns(&front, (0.0, 31.0));
    let mut cells = front_cells(columns, 1, WALL);
    let layers = (D[1] - D[0] + 1) as usize;
    let at = |u: usize, y: usize, d: i32| ((u + 1) * ROWS + y) * layers + (d - D[0]) as usize;
    for u in [8, 9] {
        for y in 2..7 {
            cells[at(u, y, 0)] = AIR_V;
            cells[at(u, y, -1)] = GLASS;
            cells[at(u, y, -2)] = WALL;
        }
    }
    let text = relief_text_cells(columns, 31.0, 31.0, "", &cells);
    let r = Relief::read(&gz(&text), true).unwrap();
    let p = Plan::new(Arc::new(r), &front, &nodes, &ring).unwrap();
    let t = |c: i32| p.shown().iter().find(|s| s.c == c).unwrap().t;
    assert!((t(109) - t(110)).abs() <= 1, "{:?}", p.shown());
    let w = laid(&p);
    for y in 2..7 {
        // Beside the further window's recess stands the nearer one's glass, not its backing.
        let (near, far) = if t(109) > t(110) {
            (109, 110)
        } else {
            (110, 109)
        };
        let side = w.get(&(near, 10 + y, t(far))).map(String::as_str);
        assert_eq!(side, Some("glass"), "{y}");
        for c in [109, 110] {
            assert_eq!(
                w.get(&(c, 10 + y, t(c) - 1)).map(String::as_str),
                Some("glass")
            );
        }
    }
    // Where the drawing's own raster stepped one there, the join's step still spreads.
    let planes: Vec<&str> = (0..columns)
        .map(|u| if u < 9 { "0" } else { "1" })
        .collect();
    let zeros = format!("\"plane\": [{}]", vec!["0"; columns].join(","));
    let text = text.replacen(&zeros, &format!("\"plane\": [{}]", planes.join(",")), 1);
    let r = Relief::read(&gz(&text), true).unwrap();
    let p = Plan::new(Arc::new(r), &front, &nodes, &ring).unwrap();
    let t = |c: i32| p.shown().iter().find(|s| s.c == c).unwrap().t;
    assert!((t(109) - t(110)).abs() <= 1, "{:?}", p.shown());
}

#[test]
fn a_setback_three_deep_stays_where_it_is() {
    let front = [(100.3, 100.4), (111.3, 100.4), (111.3, 97.4), (131.3, 97.4)];
    let nodes: Vec<(i32, i32)> = front.iter().map(|p| (p.0 as i32, p.1 as i32)).collect();
    let mut ring = nodes.clone();
    ring.extend([(131, 85), (100, 85), nodes[0]]);
    let t = |p: &Plan, c: i32| p.shown().iter().find(|s| s.c == c).unwrap().t;
    let r = Relief::read(&gz(&relief_text_over(31, 31.0, 31.0, "")), true).unwrap();
    let p = Plan::new(Arc::new(r), &front, &nodes, &ring).unwrap();
    assert_eq!((t(&p, 110), t(&p, 111)), (100, 97), "{:?}", p.shown());
    // The same across a pair of windows.
    let mut cells = front_cells(31, 1, WALL);
    let layers = (D[1] - D[0] + 1) as usize;
    let at = |u: usize, y: usize, d: i32| ((u + 1) * ROWS + y) * layers + (d - D[0]) as usize;
    for u in [9, 10] {
        for y in 2..7 {
            cells[at(u, y, 0)] = AIR_V;
            cells[at(u, y, -1)] = GLASS;
        }
    }
    let r = Relief::read(&gz(&relief_text_cells(31, 31.0, 31.0, "", &cells)), true).unwrap();
    let p = Plan::new(Arc::new(r), &front, &nodes, &ring).unwrap();
    assert_eq!((t(&p, 110), t(&p, 111)), (100, 97), "{:?}", p.shown());
}

/// A relief of ten columns, column 4 standing two before the rest from column 5 on.
fn laid_at_a_step(cells: &[u32]) -> (HashMap<(i32, i32, i32), String>, i32, i32) {
    let r = Relief::read(&gz(&relief_text_cells(10, 10.0, 10.0, "", cells)), true).unwrap();
    let (front, nodes, ring) = wall(10.0, 0.0);
    let p = Plan::new(Arc::new(r), &front, &nodes, &ring).unwrap();
    let (c0, t0) = (p.shown()[0].c, p.shown()[0].t);
    let shown = (0..10)
        .map(|u| Shown {
            c: c0 + u as i32,
            u,
            t: t0 - 2 * i32::from(u >= 5),
        })
        .collect();
    (laid(&p.with_shown(shown)), c0 + 4, t0)
}

#[test]
fn a_window_behind_a_railing_is_no_way_through_and_a_door_up_a_step_is() {
    let layers = (D[1] - D[0] + 1) as usize;
    let at = |u: usize, y: usize, d: i32| ((u + 1) * ROWS + y) * layers + (d - D[0]) as usize;
    // A ground-floor window behind a railing: thin face, glass a layer back.
    let mut cells = front_cells(10, 1, AIR_V);
    for y in 0..4 {
        cells[at(4, y, 0)] = SLAB;
        cells[at(4, y, -1)] = GLASS;
        cells[at(4, y, -2)] = 0;
    }
    let (w, c, t) = laid_at_a_step(&cells);
    for y in 0..4 {
        assert_eq!(
            w.get(&(c, 10 + y, t - 2)).map(String::as_str),
            Some("bricks")
        );
    }
    // A door a layer back, up a full step from the ground.
    let mut cells = front_cells(10, 1, AIR_V);
    for y in 1..3 {
        cells[at(4, y, 0)] = AIR_V;
        cells[at(4, y, -1)] = DOOR;
        cells[at(4, y, -2)] = 0;
    }
    let (w, c, t) = laid_at_a_step(&cells);
    for y in 1..3 {
        assert!(!w.contains_key(&(c, 10 + y, t - 2)), "{y}");
    }
}

#[test]
fn a_recess_behind_a_thin_face_stays_and_rows_left_to_the_generator_are_closed() {
    let layers = (D[1] - D[0] + 1) as usize;
    let at = |u: usize, y: usize, d: i32| ((u + 1) * ROWS + y) * layers + (d - D[0]) as usize;
    // A slab face, the recess behind it, glass at its back.
    let mut cells = front_cells(10, 1, AIR_V);
    for y in 2..6 {
        cells[at(4, y, 0)] = SLAB;
        cells[at(4, y, -1)] = AIR_V;
        cells[at(4, y, -2)] = GLASS;
    }
    let (w, c, t) = laid_at_a_step(&cells);
    for y in 2..6 {
        assert!(!w.contains_key(&(c, 10 + y, t - 1)), "{y}");
    }
    // Rows the relief leaves to the generator, over a full ground row.
    let mut cells = front_cells(10, 1, AIR_V);
    for y in 0..6 {
        for d in D[0]..=0 {
            cells[at(4, y, d)] = if y < 2 { WALL } else { 0 };
        }
    }
    let (w, c, t) = laid_at_a_step(&cells);
    for y in 2..6 {
        assert!(w.contains_key(&(c, 10 + y, t - 1)), "{y}");
        assert!(w.contains_key(&(c, 10 + y, t - 2)), "{y}");
    }
}

#[test]
fn one_to_one_relief_columns_follow_their_place_along_the_front() {
    // The second piece runs back past the first one's start.
    let front = [(100.6, 100.4), (104.4, 100.4), (96.6, 98.4), (131.6, 98.4)];
    let nodes: Vec<(i32, i32)> = front.iter().map(|p| (p.0 as i32, p.1 as i32)).collect();
    let mut ring = nodes.clone();
    ring.extend([(131, 85), (96, 85), nodes[0]]);
    let columns = lay::wall_columns(&front, (-1.5, 30.5));
    let along: Vec<String> = (0..columns)
        .map(|u| format!("{:.2}", u as f64 * 31.0 / (columns - 1) as f64 - 1.0))
        .collect();
    let text = relief_text_over(columns, 31.0, 31.0, "");
    let i = text.find("\"along_m\": [").unwrap();
    let j = i + text[i..].find(']').unwrap();
    let text = format!(
        "{}\"along_m\": [{}{}",
        &text[..i],
        along.join(","),
        &text[j..]
    );
    let p = Plan::new(
        Arc::new(Relief::read(&gz(&text), true).unwrap()),
        &front,
        &nodes,
        &ring,
    );
    let us: Vec<usize> = p.unwrap().shown().iter().map(|s| s.u).collect();
    assert_eq!(us, (0..columns).collect::<Vec<_>>());
}

#[test]
fn a_join_is_spread_only_where_fewer_rows_then_show_a_backing() {
    // The front steps two back between x 109 and 110; black is what stands behind glass.
    let front = [(100.6, 100.4), (110.5, 100.4), (110.5, 98.4), (131.6, 98.4)];
    let nodes: Vec<(i32, i32)> = front.iter().map(|p| (p.0 as i32, p.1 as i32)).collect();
    let mut ring = nodes.clone();
    ring.extend([(131, 85), (100, 85), nodes[0]]);
    let columns = lay::wall_columns(&front, (0.0, 31.0));
    let layers = (D[1] - D[0] + 1) as usize;
    let at = |u: usize, y: usize, d: i32| ((u + 1) * ROWS + y) * layers + (d - D[0]) as usize;
    const BLACK: u32 = 7;
    let plan = |cells: &[u32]| {
        let text = relief_text_cells(columns, 31.0, 31.0, "", cells);
        let mut palette = PALETTE.to_vec();
        palette.push("minecraft:black_concrete");
        let text = text.replace(&format!("{PALETTE:?}"), &format!("{palette:?}"));
        let r = Relief::read(&gz(&text), true).unwrap();
        let p = Plan::new(Arc::new(r), &front, &nodes, &ring).unwrap();
        let t = |c: i32| p.shown().iter().find(|s| s.c == c).unwrap().t;
        (t(108), t(109), t(110))
    };
    let window = |cells: &mut Vec<u32>, u: usize, face: u32, back: [u32; 2]| {
        for y in 2..7 {
            cells[at(u, y, 0)] = face;
            cells[at(u, y, -1)] = back[0];
            cells[at(u, y, -2)] = back[1];
        }
    };
    // A window pair across the join, black behind its glass: the step shows it on every row.
    let mut cells = front_cells(columns, 1, AIR_V);
    window(&mut cells, 8, AIR_V, [GLASS, BLACK]);
    window(&mut cells, 9, AIR_V, [GLASS, BLACK]);
    assert_eq!(plan(&cells), (100, 99, 98));
    // The outer window's side shows nothing, but moved it would bare its neighbour's black.
    let mut cells = front_cells(columns, 1, AIR_V);
    window(&mut cells, 7, GLASS, [BLACK, AIR_V]);
    window(&mut cells, 8, AIR_V, [GLASS, 0]);
    window(&mut cells, 9, AIR_V, [GLASS, BLACK]);
    assert_eq!(plan(&cells), (100, 100, 98));
}
