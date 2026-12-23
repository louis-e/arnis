//! Benches, bicycle parking, shelters and picnic tables.

use crate::block_definitions::*;
use crate::bresenham::bresenham_line;
use crate::element_processing::connected_blocks::place_connected;
use crate::element_processing::get_nearest_road_block;
use crate::floodfill_cache::{CoordinateBitmap, RoadMaskBitmap};
use crate::ground_decoration::{is_undergrowth, LOOSE_PLANTS, STACKED_PLANT_PARTS};
use crate::map_transformation::rotate::compass_bearing_degrees;
use crate::osm_parser::{ProcessedElement, ProcessedNode, ProcessedWay};
use crate::world_editor::WorldEditor;
use fastnbt::Value;
use std::collections::HashMap;

/// Radius searched for the roads a node lines up with.
const ROAD_FRAME_RADIUS: i32 = 8;

/// Furthest a bench or table drawn over a path is moved to leave it free, in blocks.
const PATH_SHIFT: i32 = 3;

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

/// Blocks of benches and bins, which come down again where water reaches them.
pub const PIECES: &[Block] = &[
    OAK_STAIRS,
    OAK_SLAB,
    OAK_SLAB_TOP,
    STONE_BRICK_STAIRS,
    STONE_BRICK_SLAB,
    POLISHED_ANDESITE_STAIRS,
    POLISHED_ANDESITE_SLAB,
    CAULDRON,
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

/// The unit step nearest to a heading.
fn unit_step(dx: f64, dz: f64) -> (i32, i32) {
    if dx.abs() > dz.abs() {
        (dx.signum() as i32, 0)
    } else {
        (0, dz.signum() as i32)
    }
}

/// The step a bench is mapped to look along.
fn mapped_outlook(tags: &HashMap<String, String>) -> Option<(i32, i32)> {
    let deg = tag(tags, "direction").and_then(compass_bearing_degrees)?;
    let (sin, cos) = deg.to_radians().sin_cos();
    Some(unit_step(sin, -cos))
}

/// The step from a bench toward the road or path beside it, or across the one it is on, along
/// which it then lies.
fn path_outlook((x, z): (i32, i32), road_mask: &RoadMaskBitmap) -> Option<(i32, i32)> {
    if road_mask.contains(x, z) {
        return Some(road_frame(x, z, road_mask, 0).1);
    }
    get_nearest_road_block(x, z, 4, road_mask)
        .map(|(rx, rz)| unit_step(f64::from(rx - x), f64::from(rz - z)))
}

/// Where furniture drawn over a path is set instead: the nearest free spot beside it, and the
/// step back to it. None where it covers no path, stands on a walk wide enough to pass it, or
/// has no room beside. `covers` gives its cells at a spot, looking along a step; `look` is the
/// step it is mapped to look along; `stands` tells the cells it may take.
fn beside_path(
    editor: &WorldEditor,
    road_mask: &RoadMaskBitmap,
    (x, z): (i32, i32),
    look: Option<(i32, i32)>,
    covers: impl Fn((i32, i32), (i32, i32)) -> Vec<(i32, i32)>,
    stands: impl Fn(i32, i32) -> bool,
) -> Option<((i32, i32), (i32, i32))> {
    let toward = look.or_else(|| path_outlook((x, z), road_mask));
    let drawn = covers((x, z), toward.unwrap_or((0, 1)));
    let mut sides = [(0, 1), (1, 0), (0, -1), (-1, 0)];
    // Four blocks of walk on one side of it, on a stretch wider than a path, let people pass.
    let walk = |x: i32, z: i32| road_mask.contains(x, z) && !editor.on_carriageway(x, z);
    let passed = |&(dx, dz): &(i32, i32)| {
        (0..=4).all(|d| (-3..=3).all(|a| walk(x + dx * d + dz * a, z + dz * d + dx * a)))
    };
    if !drawn.iter().any(|&(cx, cz)| road_mask.contains(cx, cz)) || sides.iter().any(passed) {
        return None;
    }
    let level = editor.get_absolute_y(x, 0, z);
    // It is never moved past a fence or hedge, a house, water or the edge of its tile.
    let open = |cx: i32, cz: i32| {
        editor.in_bounds(cx, cz)
            && editor.owns(cx, cz)
            && !editor.is_barrier(cx, cz)
            && !editor.on_wall_footprint(cx, cz)
            && !editor.water_at(cx, cz)
            && !editor.check_for_block(cx, 0, cz, Some(&[WATER]))
    };
    let free = |cx: i32, cz: i32, y: i32| {
        open(cx, cz)
            && stands(cx, cz)
            && editor.get_absolute_y(cx, 0, cz) == y
            && editor
                .get_block_absolute(cx, y + 1, cz)
                .is_none_or(is_undergrowth)
            // Nor is it set on a track, before a door or against a tree.
            && !editor.in_clear_corridor(cx, cz)
            && !editor.in_door_way(cx, cz)
            && !editor.trunk_near(cx, cz)
    };
    // Behind the bench first, so it looks out over the path as mapped.
    sides.sort_by_key(|&(dx, dz)| look != Some((-dx, -dz)));
    let search = |onto: &dyn Fn(i32, i32) -> bool| {
        (1..=PATH_SHIFT).find_map(|d| {
            sides.iter().find_map(|&(dx, dz)| {
                let spot = (x + dx * d, z + dz * d);
                let y = editor.get_absolute_y(spot.0, 0, spot.1);
                let back = (-dx, -dz);
                let fits = (y - level).abs() <= 1
                    && (1..d).all(|s| open(x + dx * s, z + dz * s))
                    && covers(spot, look.unwrap_or(back))
                        .iter()
                        .all(|&(cx, cz)| onto(cx, cz) && free(cx, cz, y));
                fits.then_some((spot, back))
            })
        })
    };
    // Rather not on a pitch or car park beside it, though a playground may be all round. Off a
    // carriageway a sidewalk will do.
    let driven = drawn.iter().any(|&(cx, cz)| editor.on_carriageway(cx, cz));
    let beside = |cx: i32, cz: i32| !road_mask.contains(cx, cz);
    search(&|cx, cz| beside(cx, cz) && !editor.surface_is_sealed(cx, cz))
        .or_else(|| search(&beside))
        .or_else(|| driven.then(|| search(&|cx, cz| !editor.on_carriageway(cx, cz)))?)
}

/// A bench mapped as a point: seats in a row with a back, or without one a plank on two feet.
/// On a narrow path it steps aside.
pub fn generate_bench(
    editor: &mut WorldEditor,
    tags: &HashMap<String, String>,
    id: u64,
    (mut x, mut z): (i32, i32),
    mut base: i32,
    road_mask: &RoadMaskBitmap,
    stands: impl Fn(i32, i32) -> bool,
) {
    let seats = tag(tags, "seats").and_then(|s| s.trim().parse::<i32>().ok());
    let (lo, hi) = match seats {
        Some(1) => (0, 0),
        Some(2) => (0, 1),
        Some(5..) => (-2, 2),
        _ => (-1, 1),
    };
    let look = mapped_outlook(tags);
    let mut outlook = look.or_else(|| path_outlook((x, z), road_mask));
    if base == editor.get_absolute_y(x, 0, z) {
        let row = |(x, z): (i32, i32), (fx, fz): (i32, i32)| {
            (lo..=hi)
                .map(|a| (x + fz.abs() * a, z + fx.abs() * a))
                .collect()
        };
        if let Some((spot, back)) = beside_path(editor, road_mask, (x, z), look, row, &stands) {
            (x, z) = spot;
            base = editor.get_absolute_y(x, 0, z);
            outlook = look.or(Some(back));
        }
    }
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
    let ground = editor.get_absolute_y(x, 0, z);
    let fits = |&(cx, cz): &(i32, i32)| {
        (cx, cz) == (x, z)
            || stands(cx, cz)
                && editor
                    .get_block_absolute(cx, base + 1, cz)
                    .is_none_or(is_undergrowth)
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
        editor.set_block_absolute(AIR, cx, base + 2, cz, Some(STACKED_PLANT_PARTS), None);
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

/// A picnic table mapped as a point, where level open ground gives it room; on a narrow path it
/// steps aside.
pub fn generate_picnic_table(
    editor: &mut WorldEditor,
    node: &ProcessedNode,
    road_mask: &RoadMaskBitmap,
    building_footprints: &CoordinateBitmap,
) {
    let block = |(x, z): (i32, i32), _: (i32, i32)| -> Vec<(i32, i32)> {
        (-1..=1)
            .flat_map(|dx| (-1..=1).map(move |dz| (x + dx, z + dz)))
            .collect()
    };
    let mapped = (node.x, node.z);
    let outside = |x: i32, z: i32| !building_footprints.contains(x, z);
    let (x, z) =
        beside_path(editor, road_mask, mapped, None, block, outside).map_or(mapped, |(at, _)| at);
    let base = editor.get_absolute_y(x, 0, z);
    let cells = block((x, z), (0, 1));
    let room = cells.iter().all(|&(cx, cz)| {
        editor.get_absolute_y(cx, 0, cz) == base
            && editor
                .get_block_absolute(cx, base + 1, cz)
                .is_none_or(is_undergrowth)
            && !editor.on_carriageway(cx, cz)
            && outside(cx, cz)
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
            editor.set_block_absolute(block, cx, base + 1, cz, Some(LOOSE_PLANTS), None);
            editor.set_block_absolute(AIR, cx, base + 2, cz, Some(STACKED_PLANT_PARTS), None);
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
    fn a_bench_or_table_on_a_narrow_path_steps_off_it() {
        let xzbbox = XZBBox::rect_from_xz_lengths(40.0, 40.0).unwrap();
        let path = |rows: std::ops::RangeInclusive<i32>| {
            let mut mask = RoadMaskBitmap::new(&xzbbox);
            for x in 0..40 {
                rows.clone().for_each(|z| mask.set(x, z));
            }
            mask
        };
        // The rows of the seats of a bench mapped at (20, 20), and the side its back is on.
        let bench = |mask: &RoadMaskBitmap, tags: &[(&str, &str)], fence: Option<i32>| {
            let mut editor = test_editor(&xzbbox);
            let base = editor.get_absolute_y(20, 0, 20);
            for x in 0..40 {
                let (block, z) = fence.map_or((GRASS, 22), |z| (OAK_FENCE, z));
                editor.set_block_absolute(block, x, base + 1, z, None, None);
            }
            let at = (20, 20);
            generate_bench(&mut editor, &tag_map(tags), 1, at, base, mask, |_, _| true);
            let seats: Vec<(i32, i32)> = (0..1600)
                .map(|i| (i % 40, i / 40))
                .filter(|&(x, z)| {
                    let seat = [OAK_STAIRS, OAK_SLAB, OAK_SLAB_TOP];
                    editor.check_for_block_absolute(x, base + 1, z, Some(&seat), None)
                })
                .collect();
            let back = match editor.block_properties_absolute(seats[0].0, base + 1, seats[0].1) {
                Some(Value::Compound(p)) => match p.get("facing") {
                    Some(Value::String(s)) => s.clone(),
                    _ => String::new(),
                },
                _ => String::new(),
            };
            (seats, back)
        };
        let row = |z: i32| vec![(19, z), (20, z), (21, z)];
        // Mapped on the edge of the path: one block, over the grass there, looking back at it.
        assert_eq!(bench(&path(19..=21), &[], None), (row(22), "south".into()));
        let fenced = bench(&path(19..=21), &[], Some(22));
        assert_eq!(fenced, (row(18), "north".into()));
        // Mapped to look south, it stands north of the path.
        let south = bench(&path(19..=21), &[("direction", "S")], None);
        assert_eq!(south, (row(18), "north".into()));
        // Clear of the path, on a walk wide enough to pass, or with no room beside: as mapped.
        assert_eq!(bench(&path(23..=25), &[], None).0, row(20));
        assert_eq!(bench(&path(10..=30), &[], None).0.len(), 3);
        assert!(bench(&path(10..=30), &[], None).0.contains(&(20, 20)));
        assert!(bench(&path(16..=24), &[], None).0.contains(&(20, 20)));
        assert!(bench(&path(18..=30), &[], None).0.contains(&(20, 20)));

        let table = node(1, 20, 20, &[("leisure", "picnic_table")]);
        let tops = |mask: &RoadMaskBitmap, houses: &CoordinateBitmap| -> Vec<i32> {
            let mut editor = test_editor(&xzbbox);
            generate_picnic_table(&mut editor, &table, mask, houses);
            let top = |z: i32| editor.get_block_absolute(20, editor.get_absolute_y(20, 1, z), z);
            (0..40).filter(|&z| top(z) == Some(OAK_SLAB_TOP)).collect()
        };
        let mut houses = CoordinateBitmap::new(&xzbbox);
        assert_eq!(tops(&path(21..=23), &houses), [19]);
        // Not under a roof on one side where the other is free.
        assert_eq!(tops(&path(20..=20), &houses), [22]);
        (19..=21).for_each(|x| houses.set(x, 23));
        assert_eq!(tops(&path(20..=20), &houses), [18]);
    }

    #[test]
    fn a_bench_moves_only_to_where_it_can_stand() {
        let xzbbox = XZBBox::rect_from_xz_lengths(40.0, 40.0).unwrap();
        // The rows a bench mapped in the middle of a path at `at` stands in after `prepare`.
        let rows = |at: i32, deck: bool, prepare: &dyn Fn(&mut WorldEditor)| -> Vec<i32> {
            let mut mask = RoadMaskBitmap::new(&xzbbox);
            for x in 0..40 {
                (at - 1..=at + 1).for_each(|z| mask.set(x, z));
            }
            let mut editor = test_editor(&xzbbox);
            prepare(&mut editor);
            let base = editor.get_absolute_y(20, 0, at);
            let stands = |_: i32, z: i32| !deck || (at - 1..=at + 1).contains(&z);
            generate_bench(&mut editor, &tag_map(&[]), 1, (20, at), base, &mask, stands);
            let seat = [OAK_STAIRS, OAK_SLAB, OAK_SLAB_TOP];
            (0..=xzbbox.max_z())
                .filter(|&z| editor.check_for_block_absolute(20, base + 1, z, Some(&seat), None))
                .collect()
        };
        let row = |z: i32, ground: Block, up: i32| {
            move |editor: &mut WorldEditor| {
                for x in 0..40 {
                    editor.set_block(ground, x, up, z, None, None);
                    if up == 1 {
                        editor.register_barrier(x, z);
                    }
                }
            }
        };
        assert_eq!(rows(20, false, &|_| ()), [22]);
        let end = xzbbox.max_z();
        assert_eq!(rows(end - 1, false, &|_| ()), [end - 3], "past the world");
        assert_eq!(rows(20, false, &row(22, WATER, 0)), [18], "over a stream");
        let strip = || {
            let mut cells = CoordinateBitmap::new(&xzbbox);
            (0..40).for_each(|x| cells.set(x, 22));
            std::sync::Arc::new(cells)
        };
        let pond = |editor: &mut WorldEditor| editor.set_water_areas(strip());
        assert_eq!(rows(20, false, &pond), [18], "into a pond");
        let pitch = |editor: &mut WorldEditor| editor.set_sealed_surface(strip());
        assert_eq!(rows(20, false, &pitch), [18], "onto a pitch");
        let playground = |editor: &mut WorldEditor| {
            let mut cells = CoordinateBitmap::new(&xzbbox);
            (0..1600).for_each(|i| cells.set(i % 40, i / 40));
            editor.set_sealed_surface(std::sync::Arc::new(cells));
        };
        assert_eq!(rows(20, false, &playground), [22], "on a playground");
        let doors = |editor: &mut WorldEditor| (0..40).for_each(|x| editor.keep_door_way(x, 22));
        assert_eq!(rows(20, false, &doors), [18], "before a door");
        assert_eq!(rows(20, true, &|_| ()), [20], "off a deck");
        let hedges = |editor: &mut WorldEditor| {
            row(18, OAK_LEAVES, 1)(editor);
            row(22, OAK_LEAVES, 1)(editor);
        };
        assert_eq!(rows(20, false, &hedges), [20], "over a hedge");
        let tile = |editor: &mut WorldEditor| editor.set_strict_bounds(0, 0, 40, 21);
        assert_eq!(rows(20, false, &tile), [18], "into another tile");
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
