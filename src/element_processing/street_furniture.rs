//! Benches, bicycle parking, shelters and picnic tables.

use crate::block_definitions::*;
use crate::bresenham::bresenham_line;
use crate::element_processing::connected_blocks::place_connected;
use crate::element_processing::get_nearest_road_block;
use crate::floodfill_cache::{CoordinateBitmap, RoadMaskBitmap};
use crate::map_transformation::rotate::compass_bearing_degrees;
use crate::osm_parser::{ProcessedElement, ProcessedNode, ProcessedWay};
use crate::world_editor::{WorldEditor, WorldFormat};
use fastnbt::Value;
use std::collections::HashMap;

/// Radius searched for the roads a node lines up with.
const ROAD_FRAME_RADIUS: i32 = 8;

fn tag<'a>(tags: &'a HashMap<String, String>, key: &str) -> Option<&'a str> {
    tags.get(key).map(String::as_str)
}

/// Axis the roads around (x, z) run along and the unit step toward them, or a seeded guess.
fn road_frame(x: i32, z: i32, road_mask: &RoadMaskBitmap, seed: u64) -> (bool, (i32, i32)) {
    let r = ROAD_FRAME_RADIUS;
    let (mut n, mut sx, mut sz, mut sxx, mut szz) = (0.0, 0.0, 0.0, 0.0, 0.0);
    for dz in -r..=r {
        for dx in -r..=r {
            if dx * dx + dz * dz <= r * r && road_mask.contains(x + dx, z + dz) {
                let (fx, fz) = (dx as f64, dz as f64);
                n += 1.0;
                sx += fx;
                sz += fz;
                sxx += fx * fx;
                szz += fz * fz;
            }
        }
    }
    if n < 3.0 {
        let along_x = seed.is_multiple_of(2);
        let side = if seed % 4 < 2 { 1 } else { -1 };
        return (along_x, if along_x { (0, side) } else { (side, 0) });
    }
    let (mx, mz) = (sx / n, sz / n);
    let along_x = sxx / n - mx * mx >= szz / n - mz * mz;
    let sign = |v: f64| if v < 0.0 { -1 } else { 1 };
    (
        along_x,
        if along_x {
            (0, sign(mz))
        } else {
            (sign(mx), 0)
        },
    )
}

/// Blocks of benches, bins and bicycle stands, which come down again where water reaches them.
pub const PIECES: &[Block] = &[
    OAK_STAIRS,
    OAK_SLAB,
    OAK_SLAB_TOP,
    STONE_BRICK_STAIRS,
    STONE_BRICK_SLAB,
    POLISHED_ANDESITE_STAIRS,
    POLISHED_ANDESITE_SLAB,
    CAULDRON,
    IRON_TRAPDOOR,
];

/// The stairs and slab a bench is built of, by its mapped material.
fn bench_blocks(tags: &HashMap<String, String>) -> (Block, Block) {
    match tag(tags, "material") {
        Some("stone" | "concrete" | "granite" | "brick" | "sandstone") => {
            (STONE_BRICK_STAIRS, STONE_BRICK_SLAB)
        }
        Some("metal" | "steel" | "iron" | "aluminium") => {
            (POLISHED_ANDESITE_STAIRS, POLISHED_ANDESITE_SLAB)
        }
        _ => (OAK_STAIRS, OAK_SLAB),
    }
}

/// The unit step a bench looks along: its mapped `direction`, else toward the road or path
/// beside it.
fn bench_outlook(
    tags: &HashMap<String, String>,
    (x, z): (i32, i32),
    road_mask: &RoadMaskBitmap,
) -> Option<(i32, i32)> {
    let step = |dx: f64, dz: f64| {
        if dx.abs() > dz.abs() {
            (dx.signum() as i32, 0)
        } else {
            (0, dz.signum() as i32)
        }
    };
    if let Some(deg) = tag(tags, "direction").and_then(compass_bearing_degrees) {
        let (sin, cos) = deg.to_radians().sin_cos();
        return Some(step(sin, -cos));
    }
    get_nearest_road_block(x, z, 4, road_mask)
        .filter(|&r| r != (x, z))
        .map(|(rx, rz)| step(f64::from(rx - x), f64::from(rz - z)))
}

/// A bench mapped as a point: seats in a row with a back, or without one a plank on two feet.
pub fn generate_bench(
    editor: &mut WorldEditor,
    tags: &HashMap<String, String>,
    id: u64,
    (x, z): (i32, i32),
    base: i32,
    road_mask: &RoadMaskBitmap,
    stands: impl Fn(i32, i32) -> bool,
) {
    let outlook = bench_outlook(tags, (x, z), road_mask);
    let has_back = outlook.is_some() && tag(tags, "backrest").is_none_or(|v| v != "no");
    let (fx, fz) = outlook.unwrap_or(if id.is_multiple_of(2) { (0, 1) } else { (1, 0) });
    let (mut ax, mut az) = (fz.abs(), fx.abs());
    // On a narrow deck it lies along it.
    if !(stands(x - ax, z - az) && stands(x + ax, z + az))
        && stands(x - az, z - ax)
        && stands(x + az, z + ax)
    {
        (ax, az) = (az, ax);
    }
    let has_back = has_back && (ax, az) == (fz.abs(), fx.abs());
    let seats = tag(tags, "seats").and_then(|s| s.trim().parse::<i32>().ok());
    let (lo, hi) = match seats {
        Some(1) => (0, 0),
        Some(2) => (0, 1),
        Some(5..) => (-2, 2),
        _ => (-1, 1),
    };
    let ground = editor.get_absolute_y(x, 0, z);
    let fits = |&(cx, cz): &(i32, i32)| {
        (cx, cz) == (x, z)
            || stands(cx, cz)
                && !editor.block_exists_absolute(cx, base + 1, cz)
                && (base != ground || editor.get_absolute_y(cx, 0, cz) == ground)
    };
    let room = |step: i32| {
        (1..=hi - lo)
            .take_while(|a| fits(&(x + ax * a * step, z + az * a * step)))
            .count() as i32
    };
    // Shifted along itself where that keeps it whole on a slope or beside a wall.
    let (down, up) = (room(-1), room(1));
    let low = (-down).max(lo.min(up - (hi - lo)));
    let high = up.min(low + hi - lo);
    let row: Vec<(i32, i32)> = (low..=high).map(|a| (x + ax * a, z + az * a)).collect();
    let (stairs, slab) = bench_blocks(tags);
    let blacklist = [OAK_LOG, SPRUCE_LOG];
    let toward = |dx: i32, dz: i32| match (dx, dz) {
        (1, _) => StairFacing::East,
        (-1, _) => StairFacing::West,
        (_, 1) => StairFacing::South,
        _ => StairFacing::North,
    };
    for (i, &(cx, cz)) in row.iter().enumerate() {
        let block = if has_back {
            create_stair_with_properties(stairs, toward(-fx, -fz), StairShape::Straight)
        } else if row.len() > 1 && (i == 0 || i + 1 == row.len()) {
            let out = if i == 0 { -1 } else { 1 };
            top_stair(create_stair_with_properties(
                stairs,
                toward(ax * out, az * out),
                StairShape::Straight,
            ))
        } else if row.len() > 1 {
            top_slab(slab)
        } else {
            BlockWithProperties::simple(slab)
        };
        editor.set_block_with_properties_absolute(block, cx, base + 1, cz, None, Some(&blacklist));
    }
    editor.register_furniture(row.iter().map(|&(cx, cz)| (cx, base + 1, cz)).collect());
}

fn top_slab(slab: Block) -> BlockWithProperties {
    if slab == OAK_SLAB {
        return BlockWithProperties::simple(OAK_SLAB_TOP);
    }
    BlockWithProperties::new(
        slab,
        Some(Value::Compound(HashMap::from([(
            "type".to_string(),
            Value::String("top".to_string()),
        )]))),
    )
}

/// A bench mapped as a line or ring: one seat along it, on its own ground.
pub fn generate_bench_line(editor: &mut WorldEditor, way: &ProcessedWay) {
    let (_, slab) = bench_blocks(&way.tags);
    let mut cells: Vec<(i32, i32, i32)> = Vec::new();
    for pair in way.nodes.windows(2) {
        for (x, _, z) in bresenham_line(pair[0].x, 0, pair[0].z, pair[1].x, 0, pair[1].z) {
            let y = editor.get_absolute_y(x, 1, z);
            if !editor.on_carriageway(x, z) && !cells.contains(&(x, y, z)) {
                editor.set_block_absolute(slab, x, y, z, None, None);
                cells.push((x, y, z));
            }
        }
    }
    editor.register_furniture(cells);
}

/// Most stands one mapped point gets, and the blocks from one to the next.
const MAX_BICYCLE_STANDS: u32 = 6;
const STAND_SPACING: i32 = 2;

/// Bicycle stands mapped as a point: a row of upright steel frames along the street, two
/// bicycles to a frame, stepped back until it is clear of the road, or on a wide walk.
pub fn generate_bicycle_stands(
    editor: &mut WorldEditor,
    node: &ProcessedNode,
    road_mask: &RoadMaskBitmap,
) {
    let tags = &node.tags;
    if matches!(
        tag(tags, "bicycle_parking"),
        Some(
            "shed"
                | "building"
                | "lockers"
                | "informal"
                | "floor"
                | "ground_slots"
                | "tree"
                | "anchors"
                | "two-tier"
                | "upright_stands"
        )
    ) || tag(tags, "indoor") == Some("yes")
    {
        return;
    }
    // Hytale has no block for the frame.
    if editor.format() == WorldFormat::HytaleWorld {
        return;
    }
    // Upstairs, as in a station.
    if tag(tags, "level").is_some_and(|l| !matches!(l.trim(), "" | "0")) {
        return;
    }
    let capacity = tag(tags, "capacity").and_then(|c| c.trim().parse::<u32>().ok());
    let hoops = capacity
        .unwrap_or(6)
        .div_ceil(2)
        .clamp(1, MAX_BICYCLE_STANDS) as i32;
    let (along_x, toward) = road_frame(node.x, node.z, road_mask, node.id);
    let row = |d: i32| {
        (0..hoops).map(move |i| {
            let a = (i - (hoops - 1) / 2) * STAND_SPACING;
            frame_cell(node.x, node.z, along_x, toward, a, d)
        })
    };
    // On a wide walk or square there is room to pass them.
    let walk = |x: i32, z: i32| road_mask.contains(x, z) && !editor.on_carriageway(x, z);
    let wide = (-3..=3).all(|k| walk(node.x + k, node.z) && walk(node.x, node.z + k))
        && row(0).all(|(x, z)| walk(x, z));
    // The longest unbroken run at `d`, each stand on level ground with nothing beside it: no
    // step down to a street, wall, lamp or tree.
    let run_at = |d: i32| -> Vec<(i32, i32, i32)> {
        let middle = frame_cell(node.x, node.z, along_x, toward, 0, d);
        let level = editor.get_absolute_y(middle.0, 0, middle.1);
        let open = |x: i32, z: i32| {
            editor.get_absolute_y(x, 0, z) == level
                && !editor.is_mapped_water(x, z)
                && !editor.on_wall_footprint(x, z)
                && !editor.block_exists_absolute(x, level + 1, z)
        };
        let clear: Vec<Option<(i32, i32, i32)>> = row(d)
            .map(|(x, z)| {
                let room = [(0, 0), (1, 0), (-1, 0), (0, 1), (0, -1)]
                    .iter()
                    .all(|&(dx, dz)| open(x + dx, z + dz));
                room.then_some((x, level + 1, z))
            })
            .collect();
        let run = clear.split(Option::is_none).max_by_key(|r| r.len());
        run.unwrap_or_default().iter().flatten().copied().collect()
    };
    // The nearest row off the road that holds the most stands.
    let placed = (0..=4)
        .filter(|&d| row(d).all(|(x, z)| !road_mask.contains(x, z)) || d == 0 && wide)
        .map(run_at)
        .reduce(|best, run| if run.len() > best.len() { run } else { best })
        .unwrap_or_default();
    // One on its own past a lamp or a tree would look lost.
    if placed.len() < 2.min(hoops as usize) {
        return;
    }
    for &(x, y, z) in &placed {
        editor.set_block_with_properties_absolute(bicycle_stand(along_x), x, y, z, None, None);
    }
    editor.register_furniture(placed);
}

/// An open iron trapdoor: a closed frame a block wide and high, across the row.
fn bicycle_stand(along_x: bool) -> BlockWithProperties {
    let word = |s: &str| Value::String(s.to_string());
    BlockWithProperties::new(
        IRON_TRAPDOOR,
        Some(Value::Compound(HashMap::from([
            (
                "facing".to_string(),
                word(if along_x { "east" } else { "south" }),
            ),
            ("half".to_string(), word("bottom")),
            ("open".to_string(), word("true")),
            ("powered".to_string(), word("false")),
            ("waterlogged".to_string(), word("false")),
        ]))),
    )
}

/// A parking area keeps its paving, and gets a roof only when it is covered.
pub fn generate_bicycle_parking_area(
    editor: &mut WorldEditor,
    element: &ProcessedElement,
    area: &[(i32, i32)],
) {
    let tags = element.tags();
    if let Some(floor) = tag(tags, "surface")
        .and_then(crate::element_processing::surfaces::get_blocks_for_surface)
        .map(|blocks| blocks[0])
    {
        for &(x, z) in area {
            editor.set_block(floor, x, 0, z, None, None);
        }
    }

    let covered = tag(tags, "covered") == Some("yes")
        || matches!(tag(tags, "bicycle_parking"), Some("shed" | "building"));
    if covered {
        for node in element.nodes() {
            for y in 1..=3 {
                editor.set_block(SPRUCE_FENCE, node.x, y, node.z, None, None);
            }
        }
        for &(x, z) in area {
            editor.set_block(SMOOTH_STONE_SLAB, x, 4, z, None, None);
        }
    }
}

/// The kinds of point shelters drawn differently.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ShelterKind {
    /// Glass bus shelter with a bench.
    Transit,
    /// Open pavilion on four posts under a hipped roof.
    Pavilion { table: bool },
    /// Hut open at the front.
    LeanTo,
}

fn shelter_kind(tags: &HashMap<String, String>) -> Option<ShelterKind> {
    match tag(tags, "shelter_type") {
        Some("public_transport") => Some(ShelterKind::Transit),
        Some("rock_shelter") => None,
        Some("lean_to" | "basic_hut" | "weather_shelter" | "field_shelter" | "changing_rooms") => {
            Some(ShelterKind::LeanTo)
        }
        Some("gazebo" | "sun_shelter" | "pavilion") => Some(ShelterKind::Pavilion { table: false }),
        _ if tag(tags, "bus") == Some("yes")
            || tag(tags, "public_transport").is_some()
            || tag(tags, "highway") == Some("bus_stop") =>
        {
            Some(ShelterKind::Transit)
        }
        _ => Some(ShelterKind::Pavilion { table: true }),
    }
}

/// A shelter mapped as a point, built to its `shelter_type`.
pub fn generate_shelter_node(
    editor: &mut WorldEditor,
    node: &ProcessedNode,
    road_mask: &RoadMaskBitmap,
) {
    let Some(kind) = shelter_kind(&node.tags) else {
        return;
    };
    let (along_x, toward) = road_frame(node.x, node.z, road_mask, node.id);
    let base = editor.get_absolute_y(node.x, 0, node.z);
    match kind {
        ShelterKind::Transit => transit_shelter(editor, node.x, node.z, base, along_x, toward),
        ShelterKind::Pavilion { table } => {
            // Step back from the road until no post or eave stands on it.
            let (x, z) = (0..=3)
                .map(|d| (node.x - toward.0 * d, node.z - toward.1 * d))
                .find(|&(x, z)| {
                    !(-2..=2).any(|a| (-2..=2).any(|b| road_mask.contains(x + a, z + b)))
                })
                .unwrap_or((node.x, node.z));
            let base = editor.get_absolute_y(x, 0, z);
            pavilion(editor, x, z, base);
            if table {
                picnic_table(editor, x, z, base, along_x);
            }
        }
        ShelterKind::LeanTo => lean_to(editor, node.x, node.z, base, along_x, toward),
    }
}

/// Cell `a` along the street and `d` back from it.
fn frame_cell(x: i32, z: i32, along_x: bool, toward: (i32, i32), a: i32, d: i32) -> (i32, i32) {
    let (ax, az) = if along_x { (1, 0) } else { (0, 1) };
    (x + ax * a - toward.0 * d, z + az * a - toward.1 * d)
}

/// Fills a column from its own ground up to `top`, so posts reach down a slope.
fn post(editor: &mut WorldEditor, block: Block, x: i32, z: i32, top: i32) {
    let ground = editor.get_absolute_y(x, 0, z);
    for y in (ground + 1)..=top {
        editor.set_block_absolute(block, x, y, z, None, None);
    }
}

/// Five wide, two deep: glass back and sides, a bench, a flat roof.
fn transit_shelter(
    editor: &mut WorldEditor,
    x: i32,
    z: i32,
    base: i32,
    along_x: bool,
    toward: (i32, i32),
) {
    let cell = |a: i32, d: i32| frame_cell(x, z, along_x, toward, a, d);
    let glass: Vec<(i32, i32)> = (-2..=2)
        .map(|a| cell(a, 1))
        .chain([cell(-2, 0), cell(2, 0)])
        .collect();
    for &(gx, gz) in &glass {
        let ground = editor.get_absolute_y(gx, 0, gz);
        for y in (ground + 1)..=(base + 2) {
            place_connected(editor, GLASS_PANE, gx, y, gz);
        }
    }
    for a in -1..=1 {
        let (bx, bz) = cell(a, 0);
        editor.set_block_absolute(OAK_SLAB_TOP, bx, base + 1, bz, None, None);
    }
    for a in -2..=2 {
        for d in 0..=1 {
            let (rx, rz) = cell(a, d);
            editor.set_block_absolute(SMOOTH_STONE_SLAB, rx, base + 3, rz, None, None);
        }
    }
}

/// Stair facing toward the centre for a hip roof ring cell at (dx, dz), radius r.
fn hip_stair(dx: i32, dz: i32, r: i32) -> BlockWithProperties {
    use StairFacing::*;
    use StairShape::*;
    let (facing, shape) = match (
        dx.signum() * (dx.abs() == r) as i32,
        dz.signum() * (dz.abs() == r) as i32,
    ) {
        (1, 1) => (North, OuterLeft),
        (-1, 1) => (North, OuterRight),
        (1, -1) => (South, OuterRight),
        (-1, -1) => (South, OuterLeft),
        (0, 1) => (North, Straight),
        (0, -1) => (South, Straight),
        (1, 0) => (West, Straight),
        _ => (East, Straight),
    };
    create_stair_with_properties(SPRUCE_STAIRS, facing, shape)
}

/// Five by five, posts at the corners, hipped roof of two stair rings and a capped top.
fn pavilion(editor: &mut WorldEditor, x: i32, z: i32, base: i32) {
    for (dx, dz) in [(-2, -2), (2, -2), (-2, 2), (2, 2)] {
        post(editor, SPRUCE_FENCE, x + dx, z + dz, base + 3);
    }
    for r in 1..=2 {
        let y = base + 6 - r;
        for dz in -r..=r {
            for dx in -r..=r {
                if dx.abs().max(dz.abs()) == r {
                    editor.set_block_with_properties_absolute(
                        hip_stair(dx, dz, r),
                        x + dx,
                        y,
                        z + dz,
                        None,
                        None,
                    );
                }
            }
        }
    }
    editor.set_block_absolute(SPRUCE_PLANKS, x, base + 5, z, None, None);
    editor.set_block_absolute(SPRUCE_SLAB, x, base + 6, z, None, None);
}

/// A picnic table mapped as a point, where level open ground gives it room.
pub fn generate_picnic_table(
    editor: &mut WorldEditor,
    node: &ProcessedNode,
    road_mask: &RoadMaskBitmap,
    building_footprints: &CoordinateBitmap,
) {
    let (x, z) = (node.x, node.z);
    let base = editor.get_absolute_y(x, 0, z);
    let cells: Vec<(i32, i32)> = (-1..=1)
        .flat_map(|dx| (-1..=1).map(move |dz| (x + dx, z + dz)))
        .collect();
    let room = cells.iter().all(|&(cx, cz)| {
        editor.get_absolute_y(cx, 0, cz) == base
            && !editor.block_exists_absolute(cx, base + 1, cz)
            && !editor.on_carriageway(cx, cz)
            && !building_footprints.contains(cx, cz)
    });
    if !room {
        return;
    }
    let (along_x, _) = road_frame(x, z, road_mask, node.id);
    picnic_table(editor, x, z, base, along_x);
    editor.register_furniture(cells.iter().map(|&(cx, cz)| (cx, base + 1, cz)).collect());
}

/// Three long table with a bench either side, centred on (x, z).
pub fn picnic_table(editor: &mut WorldEditor, x: i32, z: i32, base: i32, along_x: bool) {
    for a in -1..=1 {
        for side in -1..=1 {
            let (cx, cz) = if along_x {
                (x + a, z + side)
            } else {
                (x + side, z + a)
            };
            let block = if side == 0 { OAK_SLAB_TOP } else { OAK_SLAB };
            editor.set_block_absolute(block, cx, base + 1, cz, None, None);
        }
    }
}

/// Five wide, three deep: plank back and sides, open front, a bench along the back.
fn lean_to(editor: &mut WorldEditor, x: i32, z: i32, base: i32, along_x: bool, toward: (i32, i32)) {
    let cell = |a: i32, d: i32| frame_cell(x, z, along_x, toward, a, d);
    for a in -2..=2 {
        for d in 0..=2 {
            let (cx, cz) = cell(a, d);
            if a.abs() == 2 || d == 2 {
                post(editor, SPRUCE_PLANKS, cx, cz, base + 2);
            }
        }
    }
    for a in -1..=1 {
        let (bx, bz) = cell(a, 1);
        editor.set_block_absolute(SPRUCE_SLAB, bx, base + 1, bz, None, None);
    }
    for a in -2..=2 {
        for d in -1..=2 {
            let (rx, rz) = cell(a, d);
            editor.set_block_absolute(SPRUCE_SLAB, rx, base + 3, rz, None, None);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::coordinate_system::cartesian::XZBBox;
    use crate::element_processing::building_test_support::{tag_map, test_editor};

    fn node(id: u64, x: i32, z: i32, tags: &[(&str, &str)]) -> ProcessedNode {
        ProcessedNode {
            id,
            tags: tag_map(tags).into(),
            x,
            z,
        }
    }

    fn road_along_x(xzbbox: &XZBBox, z: i32) -> RoadMaskBitmap {
        let mut mask = RoadMaskBitmap::new(xzbbox);
        for x in 0..40 {
            for dz in 0..3 {
                mask.set(x, z + dz);
            }
        }
        mask
    }

    #[test]
    fn the_road_frame_follows_the_street_and_points_at_it() {
        let xzbbox = XZBBox::rect_from_xz_lengths(40.0, 40.0).unwrap();
        let mask = road_along_x(&xzbbox, 24);
        assert_eq!(road_frame(20, 20, &mask, 0), (true, (0, 1)));
        let mask = road_along_x(&xzbbox, 14);
        assert_eq!(road_frame(20, 20, &mask, 0), (true, (0, -1)));
    }

    #[test]
    fn a_bus_shelter_turns_its_open_side_to_the_road() {
        let xzbbox = XZBBox::rect_from_xz_lengths(40.0, 40.0).unwrap();
        let mut editor = test_editor(&xzbbox);
        let mask = road_along_x(&xzbbox, 24);
        let shelter = node(
            2,
            20,
            20,
            &[("amenity", "shelter"), ("shelter_type", "public_transport")],
        );
        generate_shelter_node(&mut editor, &shelter, &mask);
        let y = editor.get_absolute_y(20, 1, 20);
        // Glass behind, away from the road; the bench at the node; open toward the road.
        assert_eq!(editor.get_block_absolute(20, y, 19), Some(GLASS_PANE));
        assert_eq!(editor.get_block_absolute(20, y, 20), Some(OAK_SLAB_TOP));
        assert_eq!(editor.get_block_absolute(20, y, 21), None);
        assert_eq!(
            editor.get_block_absolute(20, y + 2, 20),
            Some(SMOOTH_STONE_SLAB)
        );
    }

    #[test]
    fn a_bench_looks_where_it_is_mapped_to_or_at_the_path() {
        let xzbbox = XZBBox::rect_from_xz_lengths(40.0, 40.0).unwrap();
        let mask = road_along_x(&xzbbox, 23);
        let draw = |tags: &[(&str, &str)]| {
            let mut editor = test_editor(&xzbbox);
            let base = editor.get_absolute_y(20, 0, 20);
            generate_bench(
                &mut editor,
                &tag_map(tags),
                1,
                (20, 20),
                base,
                &mask,
                |_, _| true,
            );
            let facing = |x: i32, z: i32| match editor.block_properties_absolute(x, base + 1, z) {
                Some(Value::Compound(p)) => p.get("facing").cloned(),
                _ => None,
            };
            let at = |x: i32, z: i32| editor.get_block_absolute(x, base + 1, z);
            (at(20, 20), at(19, 20), at(20, 19), facing(20, 20))
        };
        // The back of a stair stands on the side it faces, away from the outlook.
        let word = |s: &str| Some(Value::String(s.to_string()));
        let (seat, end, _, back) = draw(&[("backrest", "yes")]);
        assert_eq!(
            (seat, end, back),
            (Some(OAK_STAIRS), Some(OAK_STAIRS), word("north"))
        );
        let (seat, end, side, back) = draw(&[("direction", "E"), ("material", "concrete")]);
        assert_eq!(seat, Some(STONE_BRICK_STAIRS));
        assert_eq!((end, side), (None, Some(STONE_BRICK_STAIRS)));
        assert_eq!(back, word("west"));
        let (seat, end, ..) = draw(&[("backrest", "no")]);
        assert_eq!((seat, end), (Some(OAK_SLAB_TOP), Some(OAK_STAIRS)));
        assert_eq!(draw(&[("backrest", "no"), ("seats", "2")]).1, None);
    }

    #[test]
    fn a_picnic_table_needs_open_level_ground() {
        let xzbbox = XZBBox::rect_from_xz_lengths(40.0, 40.0).unwrap();
        let mask = RoadMaskBitmap::new(&xzbbox);
        let table = node(1, 20, 20, &[("leisure", "picnic_table")]);
        let mut houses = CoordinateBitmap::new(&xzbbox);
        let top = |houses: &CoordinateBitmap| {
            let mut editor = test_editor(&xzbbox);
            generate_picnic_table(&mut editor, &table, &mask, houses);
            editor.get_block_absolute(20, editor.get_absolute_y(20, 1, 20), 20)
        };
        assert_eq!(top(&houses), Some(OAK_SLAB_TOP));
        houses.set(21, 21);
        assert_eq!(top(&houses), None);
    }

    #[test]
    fn bicycle_stands_hold_their_capacity_beside_the_road() {
        let xzbbox = XZBBox::rect_from_xz_lengths(40.0, 40.0).unwrap();
        let mask = road_along_x(&xzbbox, 20);
        let hoops = |tags: &[(&str, &str)]| {
            let mut editor = test_editor(&xzbbox);
            generate_bicycle_stands(&mut editor, &node(1, 20, 20, tags), &mask);
            let mut cells = Vec::new();
            for x in 0..40 {
                for z in 0..40 {
                    let y = editor.get_absolute_y(x, 1, z);
                    if editor.get_block_absolute(x, y, z) == Some(IRON_TRAPDOOR) {
                        cells.push((x, z));
                    }
                }
            }
            cells
        };
        let row = hoops(&[("bicycle_parking", "stands"), ("capacity", "8")]);
        assert_eq!(row.len(), 4);
        assert!(row
            .iter()
            .all(|&(x, z)| z == row[0].1 && !mask.contains(x, z)));
        assert_eq!(
            hoops(&[("capacity", "200")]).len(),
            MAX_BICYCLE_STANDS as usize
        );
        assert!(hoops(&[("bicycle_parking", "shed"), ("capacity", "8")]).is_empty());
        assert!(hoops(&[("capacity", "8"), ("level", "1")]).is_empty());

        // A street a block lower at the kerb: the row moves back off its edge.
        let mut editor = test_editor(&xzbbox);
        let kerb = road_along_x(&xzbbox, 21);
        for x in 0..40 {
            for z in 21..24 {
                editor.register_road_surface_y(x, z, editor.get_absolute_y(x, 0, 20) - 1);
            }
        }
        generate_bicycle_stands(&mut editor, &node(1, 20, 20, &[]), &kerb);
        let y = editor.get_absolute_y(20, 1, 19);
        assert_eq!(editor.get_block_absolute(20, y, 19), Some(IRON_TRAPDOOR));
        assert_eq!(editor.get_block_absolute(20, y, 20), None);

        let mut square = RoadMaskBitmap::new(&xzbbox);
        for x in 0..40 {
            for z in 10..30 {
                square.set(x, z);
            }
        }
        let mut editor = test_editor(&xzbbox);
        generate_bicycle_stands(&mut editor, &node(1, 20, 20, &[]), &square);
        let y = editor.get_absolute_y(20, 1, 20);
        assert_eq!(editor.get_block_absolute(20, y, 20), Some(IRON_TRAPDOOR));
    }

    #[test]
    fn a_pavilion_steps_back_off_the_road() {
        let xzbbox = XZBBox::rect_from_xz_lengths(40.0, 40.0).unwrap();
        let mut editor = test_editor(&xzbbox);
        let mask = road_along_x(&xzbbox, 22);
        let shelter = node(3, 20, 20, &[("amenity", "shelter")]);
        generate_shelter_node(&mut editor, &shelter, &mask);
        // One step back, the near posts stand just short of the road at z=22.
        assert_eq!(editor.get_block_absolute(18, 1, 22), None);
        assert_eq!(editor.get_block_absolute(18, 1, 21), Some(SPRUCE_FENCE));
        assert_eq!(editor.get_block_absolute(22, 1, 17), Some(SPRUCE_FENCE));
    }

    #[test]
    fn a_parking_area_gets_a_roof_only_when_covered() {
        use crate::element_processing::building_test_support::rect_way;
        let xzbbox = XZBBox::rect_from_xz_lengths(40.0, 40.0).unwrap();
        let area: Vec<(i32, i32)> = (10..=20)
            .flat_map(|x| (10..=13).map(move |z| (x, z)))
            .collect();
        let roofed = |tags: &[(&str, &str)]| {
            let mut editor = test_editor(&xzbbox);
            let way = ProcessedElement::Way(rect_way(1, 10, 10, 20, 13, tags));
            generate_bicycle_parking_area(&mut editor, &way, &area);
            let y = editor.get_absolute_y(15, 4, 12);
            editor.get_block_absolute(15, y, 12) == Some(SMOOTH_STONE_SLAB)
        };
        assert!(!roofed(&[("amenity", "bicycle_parking")]));
        assert!(roofed(&[
            ("amenity", "bicycle_parking"),
            ("covered", "yes")
        ]));
    }

    #[test]
    fn rock_shelters_draw_nothing_and_the_rest_get_a_roof() {
        assert_eq!(
            shelter_kind(&tag_map(&[("shelter_type", "rock_shelter")])),
            None
        );
        assert_eq!(
            shelter_kind(&tag_map(&[("shelter_type", "picnic_shelter")])),
            Some(ShelterKind::Pavilion { table: true })
        );
        assert_eq!(
            shelter_kind(&tag_map(&[("shelter_type", "weather_shelter")])),
            Some(ShelterKind::LeanTo)
        );
        // The old tagging puts the shelter on the stop itself.
        assert_eq!(
            shelter_kind(&tag_map(&[("highway", "bus_stop")])),
            Some(ShelterKind::Transit)
        );
    }
}
