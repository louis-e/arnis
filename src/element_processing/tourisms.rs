use crate::block_definitions::*;
use crate::floodfill_cache::RoadMaskBitmap;
use crate::osm_parser::ProcessedNode;
use crate::world_editor::WorldEditor;

pub fn generate_tourisms(
    editor: &mut WorldEditor,
    element: &ProcessedNode,
    road_mask: &RoadMaskBitmap,
) {
    // Skip if 'layer' or 'level' is negative in the tags
    if let Some(layer) = element.tags.get("layer") {
        if layer.parse::<i32>().unwrap_or(0) < 0 {
            return;
        }
    }

    if let Some(level) = element.tags.get("level") {
        if level.parse::<i32>().unwrap_or(0) < 0 {
            return;
        }
    }

    if let Some(form) = crate::element_processing::statues::form(&element.tags) {
        crate::element_processing::statues::place(editor, element, form);
        return;
    }

    if let Some(tourism_type) = element.tags.get("tourism") {
        let x: i32 = element.x;
        let z: i32 = element.z;

        if tourism_type == "information" {
            if let Some(info_type) = element.tags.get("information").map(|x: &String| x.as_str()) {
                if info_type != "office" && info_type != "visitor_centre" {
                    let abs_y = editor.get_absolute_y(x, 2, z);
                    if editor.in_door_way(x, z)
                        || editor.cell_has_frame(x, abs_y - 1, z)
                        || editor.cell_has_frame(x, abs_y, z)
                        || !editor.cell_open_at(x, abs_y - 1, z)
                        || !editor.cell_open_at(x, abs_y, z)
                    {
                        return;
                    }
                    // Java decals: a local map board or an "i" post; banners are the fallback.
                    if crate::element_processing::signage::generate_information_board(
                        editor, element, road_mask,
                    ) {
                        return;
                    }
                    // Draw an information board
                    editor.set_block(COBBLESTONE_WALL, x, 1, z, None, Some(&[]));
                    editor.set_block(OAK_PLANKS, x, 2, z, None, Some(&[]));

                    // White banner with blue masking to form a lowercase "i" shape.
                    // Layers: start white, paint blue on left/right/top/middle/border,
                    // leaving a dot (between top and middle) and a stem below.
                    const INFO_PATTERNS: &[(&str, &str)] = &[
                        ("blue", "minecraft:stripe_left"),
                        ("blue", "minecraft:stripe_right"),
                        ("blue", "minecraft:stripe_top"),
                        ("blue", "minecraft:stripe_middle"),
                        ("blue", "minecraft:border"),
                    ];
                    // Place info banners on all four sides
                    let banner_faces: [(i32, i32, &str); 4] = [
                        (0, 1, "south"),
                        (0, -1, "north"),
                        (1, 0, "east"),
                        (-1, 0, "west"),
                    ];
                    for (dx, dz, facing) in &banner_faces {
                        if editor.get_block_absolute(x + dx, abs_y, z + dz).is_some()
                            || editor.in_door_way(x + dx, z + dz)
                            || editor.cell_has_frame(x + dx, abs_y, z + dz)
                        {
                            continue;
                        }
                        editor.place_wall_banner(
                            WHITE_WALL_BANNER,
                            x + dx,
                            abs_y,
                            z + dz,
                            facing,
                            "white",
                            INFO_PATTERNS,
                        );
                    }
                }
            }
        }
    }
}
