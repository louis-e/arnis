use crate::block_definitions::*;
use crate::osm_parser::ProcessedNode;
use crate::world_editor::WorldEditor;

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
    editor.set_block(GRAY_CONCRETE, x, 0, z, None, None);
    editor.set_block(DARK_OAK_DOOR_LOWER, x, 1, z, None, None);
    editor.set_block(DARK_OAK_DOOR_UPPER, x, 2, z, None, None);
    editor.keep_door_way_around(x, z);
}
