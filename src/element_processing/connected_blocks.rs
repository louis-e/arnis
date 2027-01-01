//! Walls, iron bars and fences with their side connections spelled out. Chunks keep
//! stored blockstates until a neighbour update, so defaults render as separate posts.

use crate::block_definitions::*;
use crate::world_editor::WorldEditor;
use fastnbt::Value;
use std::collections::HashMap;
use std::sync::{Arc, OnceLock};

/// Neighbour offsets as (dx, dz): north, south, east, west.
const SIDES: [(i32, i32); 4] = [(0, -1), (0, 1), (1, 0), (-1, 0)];

/// Which run a block joins: walls and bars join each other, fences join fences.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Family {
    WallOrBars,
    Fence,
}

fn family(block: Block) -> Option<Family> {
    let name = block.name();
    if is_bars_or_pane(block) || name.ends_with("_wall") {
        Some(Family::WallOrBars)
    } else if name.ends_with("_fence") {
        Some(Family::Fence)
    } else {
        None
    }
}

/// True for the blocks `place_connected` knows how to join.
pub(crate) fn is_connectable(block: Block) -> bool {
    family(block).is_some()
}

/// Iron bars and glass panes: thin, joined like fences, never to a gate.
fn is_bars_or_pane(block: Block) -> bool {
    block == IRON_BARS || block.name().ends_with("_pane")
}

fn is_gate(block: Block) -> bool {
    block.name().ends_with("_fence_gate")
}

/// Whether `own` joins `neighbour`: its own family, or a fence gate (bars and panes never do).
pub(crate) fn joins(own: Block, neighbour: Block) -> bool {
    family(neighbour) == family(own) || (!is_bars_or_pane(own) && is_gate(neighbour))
}

/// Places a wall, bar or fence (into an empty cell) joined to its neighbours, updating them too.
pub(crate) fn place_connected(editor: &mut WorldEditor, block: Block, x: i32, y: i32, z: i32) {
    try_place_connected(editor, block, x, y, z);
}

/// [`place_connected`], returning whether the cell now holds the joined `block`.
pub(crate) fn try_place_connected(
    editor: &mut WorldEditor,
    block: Block,
    x: i32,
    y: i32,
    z: i32,
) -> bool {
    editor.set_block_absolute(block, x, y, z, None, None);
    if editor.get_block_absolute(x, y, z) != Some(block) || family(block).is_none() {
        return false;
    }
    refresh(editor, block, x, y, z);
    refresh_neighbours(editor, x, y, z, |n| family(n) == family(block));
    if is_wall(block) {
        // Its neighbours reach over the course below too, now that they join it.
        refresh_covered(editor, x, y - 1, z);
        for (dx, dz) in SIDES {
            refresh_covered(editor, x + dx, y - 1, z + dz);
        }
    }
    true
}

fn is_wall(block: Block) -> bool {
    block.name().ends_with("_wall")
}

/// Rejoins the wall at (x, y, z), if there is one, once something stands on it.
pub(crate) fn refresh_covered(editor: &mut WorldEditor, x: i32, y: i32, z: i32) {
    if let Some(wall) = editor.get_block_absolute(x, y, z).filter(|&b| is_wall(b)) {
        refresh(editor, wall, x, y, z);
    }
}

/// The sides of a wall that what stands on it covers. The game draws those up to the full
/// height; a low side there leaves a slit between two courses.
fn covered_sides(editor: &WorldEditor, x: i32, y: i32, z: i32) -> [bool; 4] {
    match editor.get_block_absolute(x, y + 1, z) {
        Some(above) if is_wall(above) => SIDES.map(|(dx, dz)| {
            editor
                .get_block_absolute(x + dx, y + 1, z + dz)
                .is_some_and(|b| joins(above, b) && !is_gate(b))
        }),
        Some(above) => [whole_block(above) || above.name().ends_with("_slab"); 4],
        None => [false; 4],
    }
}

/// Places a closed fence gate (into an empty cell) in a run along x, or else along z,
/// and joins the walls or fences on either side to it.
pub(crate) fn place_gate(
    editor: &mut WorldEditor,
    gate: Block,
    x: i32,
    y: i32,
    z: i32,
    along_x: bool,
) {
    let sides = if along_x {
        [(1, 0), (-1, 0)]
    } else {
        [(0, 1), (0, -1)]
    };
    // Between walls the gate drops to their height.
    let in_wall = sides.iter().any(|&(dx, dz)| {
        editor
            .get_block_absolute(x + dx, y, z + dz)
            .is_some_and(|b| b.name().ends_with("_wall"))
    });
    let facing = if along_x { "north" } else { "east" };
    let props = Value::Compound(HashMap::from([
        ("facing".to_string(), Value::String(facing.to_string())),
        ("open".to_string(), flag(false)),
        ("in_wall".to_string(), flag(in_wall)),
        ("powered".to_string(), flag(false)),
    ]));
    editor.set_block_with_properties_absolute(
        BlockWithProperties::new(gate, Some(props)),
        x,
        y,
        z,
        None,
        None,
    );
    if editor.get_block_absolute(x, y, z) == Some(gate) {
        refresh_neighbours(editor, x, y, z, |n| family(n).is_some());
    }
}

fn refresh_neighbours(
    editor: &mut WorldEditor,
    x: i32,
    y: i32,
    z: i32,
    rejoin: impl Fn(Block) -> bool,
) {
    for (dx, dz) in SIDES {
        if let Some(neighbour) = editor.get_block_absolute(x + dx, y, z + dz) {
            if rejoin(neighbour) {
                refresh(editor, neighbour, x + dx, y, z + dz);
            }
        }
    }
}

/// A whole cube by name, whose face a wall, bar or fence joins in the game.
pub(crate) fn whole_block(block: Block) -> bool {
    const PARTIAL_ENDS: &[&str] = &[
        "_slab",
        "_stairs",
        "_wall",
        "_fence",
        "_fence_gate",
        "_pane",
        "_door",
        "_trapdoor",
        "_sign",
        "_carpet",
        "_button",
        "_pressure_plate",
        "_leaves",
        "_sapling",
        "_banner",
        "_head",
        "_skull",
        "_candle",
        "_bed",
        "_rail",
        "_lantern",
        "_torch",
        "_rod",
        "_chain",
    ];
    const PARTIAL: &[&str] = &[
        "air",
        "water",
        "lava",
        "iron_bars",
        "chain",
        "lantern",
        "torch",
        "ladder",
        "vine",
        "flower_pot",
        "snow",
        "chest",
        "trapped_chest",
        "ender_chest",
        "bell",
        "campfire",
        "soul_campfire",
        "cake",
        "anvil",
        "cauldron",
        "hopper",
        "lectern",
        "scaffolding",
        "short_grass",
        "tall_grass",
        "fern",
        "large_fern",
        "dead_bush",
        "cobweb",
        "lever",
        "glass_pane",
        "rail",
    ];
    let name = block.name();
    !PARTIAL.contains(&name) && !PARTIAL_ENDS.iter().any(|e| name.ends_with(e))
}

/// The joined sides, plus the end of a run into the whole block it stops against, so a railing
/// meets the wall instead of ending half a block short. Sides along a run stay open.
pub(crate) fn tie_run_ends(
    editor: &WorldEditor,
    x: i32,
    y: i32,
    z: i32,
    [north, south, east, west]: [bool; 4],
) -> [bool; 4] {
    let solid = |dx: i32, dz: i32| {
        editor
            .get_block_absolute(x + dx, y, z + dz)
            .is_some_and(whole_block)
    };
    [
        north || (south && solid(0, -1)),
        south || (north && solid(0, 1)),
        east || (west && solid(1, 0)),
        west || (east && solid(-1, 0)),
    ]
}

fn refresh(editor: &mut WorldEditor, block: Block, x: i32, y: i32, z: i32) {
    let sides = SIDES.map(|(dx, dz)| {
        editor
            .get_block_absolute(x + dx, y, z + dz)
            .is_some_and(|b| joins(block, b))
    });
    let sides = tie_run_ends(editor, x, y, z, sides);
    let mut state = joined(block, sides);
    if is_wall(block) {
        let covered = covered_sides(editor, x, y, z);
        let low = state
            .properties
            .as_deref()
            .filter(|_| covered.contains(&true));
        if let Some(Value::Compound(low)) = low {
            let mut tall = low.clone();
            for (i, key) in ["north", "south", "east", "west"].into_iter().enumerate() {
                if sides[i] && covered[i] {
                    tall.insert(key.to_string(), Value::String("tall".to_string()));
                }
            }
            state.properties = Some(intern_props(Value::Compound(tall)));
        }
    }
    editor.set_block_with_properties_absolute(state, x, y, z, Some(&[block]), None);
}

/// A wall, fence, bar or pane joined on the given north, south, east and west sides.
pub(crate) fn joined(block: Block, [north, south, east, west]: [bool; 4]) -> BlockWithProperties {
    if is_bars_or_pane(block) || family(block) == Some(Family::Fence) {
        connected_fence(block, north, south, east, west)
    } else {
        connected_wall(block, north, south, east, west)
    }
}

fn flag(v: bool) -> Value {
    Value::String(if v { "true" } else { "false" }.to_string())
}

/// A block's state for each set of joined sides, made when first placed and then shared.
type SideStates = [OnceLock<Arc<Value>>; 16];

fn with_state<const N: usize>(
    block: Block,
    states: &SideStates,
    sides: [bool; 4],
    state: impl FnOnce() -> [(&'static str, Value); N],
) -> BlockWithProperties {
    let i = sides.iter().fold(0, |i, &side| i << 1 | usize::from(side));
    let props = states[i].get_or_init(|| {
        let state = state().map(|(key, value)| (key.to_string(), value));
        intern_props(Value::Compound(HashMap::from(state)))
    });
    BlockWithProperties {
        block,
        properties: Some(Arc::clone(props)),
    }
}

/// Iron bars joined to the given sides.
pub(crate) fn connected_iron_bars(
    north: bool,
    south: bool,
    east: bool,
    west: bool,
) -> BlockWithProperties {
    connected_fence(IRON_BARS, north, south, east, west)
}

/// A fence, iron bars or a glass pane joined to the given sides.
pub(crate) fn connected_fence(
    block: Block,
    north: bool,
    south: bool,
    east: bool,
    west: bool,
) -> BlockWithProperties {
    static STATES: SideStates = [const { OnceLock::new() }; 16];
    with_state(block, &STATES, [north, south, east, west], || {
        [
            ("north", flag(north)),
            ("south", flag(south)),
            ("east", flag(east)),
            ("west", flag(west)),
            ("waterlogged", flag(false)),
        ]
    })
}

/// A wall joined to the given sides; straight runs hide the post.
pub(crate) fn connected_wall(
    block: Block,
    north: bool,
    south: bool,
    east: bool,
    west: bool,
) -> BlockWithProperties {
    static STATES: SideStates = [const { OnceLock::new() }; 16];
    wall_state(block, &STATES, [north, south, east, west], "low")
}

/// A stack of wall blocks joined at full height to the wall behind it.
pub(crate) fn pilaster(block: Block, outward: (i32, i32)) -> BlockWithProperties {
    static STATES: SideStates = [const { OnceLock::new() }; 16];
    let (x, z) = outward;
    wall_state(block, &STATES, [z > 0, z < 0, x < 0, x > 0], "tall")
}

fn wall_state(
    block: Block,
    states: &SideStates,
    [north, south, east, west]: [bool; 4],
    arm: &str,
) -> BlockWithProperties {
    let side = |v: bool| Value::String(if v { arm } else { "none" }.to_string());
    let straight = (north && south && !east && !west) || (east && west && !north && !south);
    with_state(block, states, [north, south, east, west], || {
        [
            ("north", side(north)),
            ("south", side(south)),
            ("east", side(east)),
            ("west", side(west)),
            ("up", flag(!straight)),
            ("waterlogged", flag(false)),
        ]
    })
}

/// Cells from `prev` (exclusive) to `curr` (inclusive) in orthogonal steps.
pub(crate) fn stair_steps(prev: (i32, i32), curr: (i32, i32)) -> Vec<(i32, i32)> {
    let mut cells = Vec::with_capacity(2);
    let (mut x, mut z) = prev;
    while x != curr.0 || z != curr.1 {
        if x != curr.0 {
            x += (curr.0 - x).signum();
            cells.push((x, z));
        }
        if z != curr.1 {
            z += (curr.1 - z).signum();
            cells.push((x, z));
        }
    }
    if cells.is_empty() {
        cells.push(curr);
    }
    cells
}

/// A polyline's cells with diagonal steps split into orthogonal ones.
pub(crate) fn four_connected_line(points: &[(i32, i32)]) -> Vec<(i32, i32)> {
    let mut out: Vec<(i32, i32)> = Vec::with_capacity(points.len() * 2);
    for &p in points {
        match out.last() {
            Some(&last) if last == p => {}
            Some(&last) => out.extend(stair_steps(last, p)),
            None => out.push(p),
        }
    }
    out
}

/// Cells across a deck at centerline (x, z), from offset `from` to `to` along `perp`.
pub(crate) fn cross_cells(x: i32, z: i32, perp: (f32, f32), from: i32, to: i32) -> Vec<(i32, i32)> {
    let points: Vec<(i32, i32)> = (from..=to)
        .map(|o| {
            (
                (x as f32 + perp.0 * o as f32).round() as i32,
                (z as f32 + perp.1 * o as f32).round() as i32,
            )
        })
        .collect();
    four_connected_line(&points)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::coordinate_system::cartesian::XZBBox;
    use crate::coordinate_system::geographic::LLBBox;
    use std::path::PathBuf;

    fn props_of(editor: &WorldEditor, x: i32, y: i32, z: i32) -> HashMap<String, String> {
        let Some(Value::Compound(map)) = editor.block_properties_absolute(x, y, z) else {
            return HashMap::new();
        };
        map.into_iter()
            .filter_map(|(k, v)| match v {
                Value::String(s) => Some((k, s)),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn pilasters_join_the_backing_wall_at_full_height() {
        for (outward, back) in [
            ((1, 0), "west"),
            ((-1, 0), "east"),
            ((0, 1), "north"),
            ((0, -1), "south"),
        ] {
            let shaft = pilaster(BRICK_WALL, outward);
            let Some(Value::Compound(map)) = shaft.properties.as_deref() else {
                panic!("missing pilaster state");
            };
            for side in ["north", "south", "east", "west"] {
                assert_eq!(
                    map[side],
                    Value::String(if side == back { "tall" } else { "none" }.into())
                );
            }
            assert_eq!(map["up"], Value::String("true".into()));
        }
        let low = connected_wall(BRICK_WALL, true, false, false, false);
        let Some(Value::Compound(map)) = low.properties.as_deref() else {
            panic!("missing wall state");
        };
        assert_eq!(map["north"], Value::String("low".into()));
    }

    #[test]
    fn a_wall_run_joins_whichever_end_is_placed_first() {
        let xzbbox = XZBBox::rect_from_xz_lengths(20.0, 20.0).unwrap();
        let llbbox = LLBBox::new(54.6, 9.9, 54.61, 9.91).unwrap();
        let mut editor = WorldEditor::new(PathBuf::from("/dev/null/unused"), &xzbbox, llbbox);
        for x in [5, 7, 6] {
            place_connected(&mut editor, BRICK_WALL, x, 3, 5);
        }
        let middle = props_of(&editor, 6, 3, 5);
        assert_eq!(middle["east"], "low");
        assert_eq!(middle["west"], "low");
        assert_eq!(middle["north"], "none");
        assert_eq!(middle["up"], "false", "a straight run hides its post");
        let end = props_of(&editor, 5, 3, 5);
        assert_eq!(
            end["east"], "low",
            "placed before its neighbour, still joined"
        );
        assert_eq!(end["west"], "none");
        assert_eq!(end["up"], "true");
    }

    #[test]
    fn courses_of_a_wall_leave_no_slit_between_them() {
        let xzbbox = XZBBox::rect_from_xz_lengths(20.0, 20.0).unwrap();
        let llbbox = LLBBox::new(54.6, 9.9, 54.61, 9.91).unwrap();
        let mut editor = WorldEditor::new(PathBuf::from("/dev/null/unused"), &xzbbox, llbbox);
        for x in 5..=8 {
            for y in 3..=4 {
                place_connected(&mut editor, STONE_BRICK_WALL, x, y, 5);
            }
        }
        place_connected(&mut editor, STONE_BRICK_WALL, 9, 3, 5);
        // The course under another one reaches its full height where they run on.
        let low = props_of(&editor, 6, 3, 5);
        assert_eq!((&*low["east"], &*low["west"]), ("tall", "tall"));
        assert_eq!(low["north"], "none");
        // The top course, and a side nothing stands over, stay low.
        assert_eq!(props_of(&editor, 6, 4, 5)["east"], "low");
        assert_eq!(props_of(&editor, 9, 3, 5)["west"], "low");
    }

    #[test]
    fn fences_join_fences_but_not_walls() {
        let xzbbox = XZBBox::rect_from_xz_lengths(20.0, 20.0).unwrap();
        let llbbox = LLBBox::new(54.6, 9.9, 54.61, 9.91).unwrap();
        let mut editor = WorldEditor::new(PathBuf::from("/dev/null/unused"), &xzbbox, llbbox);
        place_connected(&mut editor, OAK_FENCE, 5, 3, 5);
        place_connected(&mut editor, OAK_FENCE, 5, 3, 6);
        place_connected(&mut editor, STONE_BRICK_WALL, 6, 3, 5);
        let fence = props_of(&editor, 5, 3, 5);
        assert_eq!(fence["south"], "true");
        assert_eq!(fence["east"], "false");
    }

    #[test]
    fn diagonal_steps_become_orthogonal_ones() {
        let cells = four_connected_line(&[(0, 0), (1, 1), (2, 1), (2, 1), (3, 2)]);
        assert_eq!(cells, vec![(0, 0), (1, 0), (1, 1), (2, 1), (3, 1), (3, 2)]);
        for pair in cells.windows(2) {
            let d = (pair[0].0 - pair[1].0).abs() + (pair[0].1 - pair[1].1).abs();
            assert_eq!(d, 1);
        }
    }
}
