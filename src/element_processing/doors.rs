use crate::block_definitions::*;
use crate::osm_parser::ProcessedNode;
use crate::world_editor::WorldEditor;
use fastnbt::Value;

/// Some doors have separate block IDs for each half, others use a state
/// property. Both halves must survive later work on the same column.
pub(super) const DOOR_HALVES: &[Block] = &[
    OAK_DOOR,
    OAK_DOOR_UPPER,
    DARK_OAK_DOOR_LOWER,
    DARK_OAK_DOOR_UPPER,
    SPRUCE_DOOR_LOWER,
    SPRUCE_DOOR_UPPER,
    BIRCH_DOOR,
    IRON_DOOR,
    CRIMSON_DOOR,
    WAXED_EXPOSED_COPPER_DOOR,
];

/// Both the standalone node and its building must agree on which doors
/// to draw, whichever is processed first.
pub(super) fn ground_entrance(node: &ProcessedNode) -> bool {
    let tag = |key: &str| node.tags.get(key).map(String::as_str);
    let entrance = tag("entrance");
    let door = tag("door");
    (entrance.is_some() || door.is_some())
        && entrance != Some("no")
        && door != Some("no")
        && !tag("level").is_some_and(|s| s.trim().parse::<f64>().is_ok_and(|n| n != 0.0))
}

pub fn generate_doors(editor: &mut WorldEditor, element: &ProcessedNode) {
    let (x, z) = (element.x, element.z);
    if !ground_entrance(element)
        || editor.building_owns_door(x, z)
        || editor.door_replaced(element.id)
    {
        return;
    }
    // A standalone node never cuts into a wall. It may meet a doorway
    // already drawn one block higher on the same sloping street.
    let ground = editor.get_ground_level(x, z);
    if ground > crate::world_editor::world_max_y() - 2
        || (1..=2).any(|h| editor.get_block_absolute(x, ground + h, z).is_some())
    {
        return;
    }
    editor.set_block(GRAY_CONCRETE, x, 0, z, None, None);
    editor.set_block(DARK_OAK_DOOR_LOWER, x, 1, z, None, None);
    editor.set_block(DARK_OAK_DOOR_UPPER, x, 2, z, None, None);
    editor.keep_door_way(x, z);
    editor.keep_door_way_around(x, z);
}

fn facing(props: &Value) -> Option<(i32, i32)> {
    let Value::Compound(props) = props else {
        return None;
    };
    let Value::String(name) = props.get("facing")? else {
        return None;
    };
    match name.as_str() {
        "north" => Some((0, -1)),
        "south" => Some((0, 1)),
        "east" => Some((1, 0)),
        "west" => Some((-1, 0)),
        _ => None,
    }
}

/// Find the door crossed by this block, or the one immediately in
/// front or behind it. A pavement beside the wall stays at full height.
fn doorway(editor: &WorldEditor, x: i32, y: i32, z: i32) -> Option<(i32, i32, i32)> {
    let door = |x, y, z| {
        editor
            .get_block_absolute(x, y, z)
            .is_some_and(|b| DOOR_HALVES.contains(&b))
    };
    if door(x, y, z) {
        return Some((x, y - i32::from(door(x, y - 1, z)), z));
    }
    for (dx, dz) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
        let (u, v) = (x + dx, z + dz);
        if !editor.in_door_way(u, v) || !door(u, y, v) {
            continue;
        }
        let bottom = y - i32::from(door(u, y - 1, v));
        let axis = editor.block_properties_absolute(u, bottom, v);
        if axis
            .as_ref()
            .and_then(facing)
            .is_some_and(|(nx, _)| nx.abs() == dx.abs())
        {
            return Some((u, bottom, v));
        }
    }
    None
}

pub(super) fn obstructs_door(editor: &WorldEditor, x: i32, y: i32, z: i32) -> bool {
    editor.in_door_way(x, z) && doorway(editor, x, y, z).is_some()
}

/// A walk one block above the floor can use the glazed transom as
/// headroom. Keep the door on its mapped column, with one step inside.
/// A solid lintel, paired door or low ceiling stays intact.
fn raise_into_transom(editor: &mut WorldEditor, x: i32, y: i32, z: i32) -> bool {
    let at = |x, y, z| editor.get_block_absolute(x, y, z);
    let Some(leaf) = at(x, y, z) else {
        return false;
    };
    if at(x, y + 1, z) != Some(leaf)
        || !at(x, y + 2, z).is_some_and(|b| b.name().ends_with("glass"))
        || at(x, y + 3, z).is_some_and(|b| b.name().ends_with("glass"))
    {
        return false;
    }
    let Some(low) = editor.block_properties_absolute(x, y, z) else {
        return false;
    };
    let Some(high) = editor.block_properties_absolute(x, y + 1, z) else {
        return false;
    };
    let Some((dx, dz)) = facing(&low) else {
        return false;
    };
    for sign in [-1, 1] {
        let (u, v) = (x + sign * dx, z + sign * dz);
        if at(x + sign * dz, y, z + sign * dx).is_some_and(|b| DOOR_HALVES.contains(&b))
            || (at(u, y - 1, v).is_none() && editor.get_ground_level(u, v) < y - 1)
            || (1..=2).any(|h| at(u, y + h, v).is_some_and(|b| b != LIGHT))
        {
            return false;
        }
    }
    editor.set_block_absolute(STONE_BRICKS, x, y, z, None, Some(&[]));
    for (dy, props) in [(1, low), (2, high)] {
        let block = BlockWithProperties::new(leaf, Some(props));
        editor.set_block_with_properties_absolute(block, x, y + dy, z, None, Some(&[]));
    }
    editor.fix_step(x, z);
    true
}

/// Keep two air rows on either side of the door. If it cannot move
/// up one step, the last paving stone meets the sill instead.
pub(super) fn paving_level(editor: &mut WorldEditor, x: i32, y: i32, z: i32) -> Option<i32> {
    let Some((u, bottom, v)) = doorway(editor, x, y, z) else {
        return Some(y);
    };
    if bottom == y && raise_into_transom(editor, u, bottom, v) {
        Some(y)
    } else {
        ((x, z) != (u, v)).then_some(bottom - 1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::coordinate_system::cartesian::XZBBox;
    use crate::element_processing::building_test_support::{rect_way, test_editor};
    use crate::element_processing::buildings::cached_prop_block;

    #[test]
    fn a_door_can_rise_one_step_into_its_transom_only_with_clear_headroom() {
        let area = XZBBox::rect_from_min_max(0, 0, 40, 40).unwrap();
        for obstruction in [None, Some((10, 3, 11)), Some((10, 2, 9)), Some((11, 1, 10))] {
            let mut editor = test_editor(&area);
            for (y, half) in [(1, "lower"), (2, "upper")] {
                editor.set_block_with_properties_absolute(
                    cached_prop_block(
                        BIRCH_DOOR,
                        &[("half", half), ("facing", "north"), ("hinge", "right")],
                    ),
                    10,
                    y,
                    10,
                    None,
                    None,
                );
            }
            editor.set_block_absolute(GLASS, 10, 3, 10, None, None);
            editor.keep_door_way(10, 10);
            if let Some((x, y, z)) = obstruction {
                editor.set_block_absolute(
                    if x == 11 { BIRCH_DOOR } else { STONE },
                    x,
                    y,
                    z,
                    None,
                    None,
                );
            }
            let props = [1, 2].map(|y| editor.block_properties_absolute(10, y, 10));
            let rise = i32::from(obstruction.is_none());
            assert_eq!(paving_level(&mut editor, 10, 1, 9), Some(rise));
            assert_eq!(editor.fixed_step(10, 10), rise == 1);
            assert_eq!(
                paving_level(&mut editor, 10, 1, 10),
                (rise == 1).then_some(1)
            );
            for y in 1..=2 {
                assert_eq!(
                    editor.get_block_absolute(10, rise + y, 10),
                    Some(BIRCH_DOOR)
                );
                assert_eq!(
                    editor.block_properties_absolute(10, rise + y, 10),
                    props[(y - 1) as usize]
                );
            }
        }
    }

    #[test]
    fn a_standalone_entrance_never_leaves_a_single_door_half() {
        let area = XZBBox::rect_from_min_max(0, 0, 40, 40).unwrap();
        let mut way = rect_way(7, 10, 10, 30, 30, &[]);
        let node = &mut way.nodes[0];
        node.tags.insert("entrance".into(), "yes".into());
        for blocked in 1..=2 {
            let mut editor = test_editor(&area);
            editor.set_block_absolute(SMOOTH_STONE, 10, blocked, 10, None, None);
            generate_doors(&mut editor, node);
            assert_eq!(
                editor.get_block_absolute(10, blocked, 10),
                Some(SMOOTH_STONE)
            );
            assert_eq!(editor.get_block_absolute(10, 3 - blocked, 10), None);
        }
    }
}
