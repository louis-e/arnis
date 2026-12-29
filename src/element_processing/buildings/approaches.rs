//! Short connections between a doorway and the walk. Never change a mapped
//! entrance or reshape the hill to meet a building's floor.
use super::*;

type Cell = (i32, i32);

fn obstructed(editor: &WorldEditor, x: i32, z: i32) -> bool {
    editor.on_carriageway(x, z) || drive_obstructed(editor, x, z)
}

/// A driveway may end at a garage door, where a walk would stop short.
pub(super) fn drive_obstructed(editor: &WorldEditor, x: i32, z: i32) -> bool {
    !editor.in_bounds(x, z)
        || editor.on_sunk_street(x, z)
        || editor.on_wall_footprint(x, z)
        || editor.on_rail_bed(x, z)
        || editor.is_barrier(x, z)
        || editor.water_at(x, z)
        || editor.at_skylight(x, z)
        || editor.mapped_trunk_at(x, z)
}

/// A mapped single door can sit right at an outward step in the wall.
/// Extend that wall one block inward beside the door, matching each row.
pub(super) fn close_mapped_jambs(
    editor: &mut WorldEditor,
    plans: &[EntrancePlan],
    config: &BuildingConfig,
    facade: &FacadePlan,
    wall: &[Cell],
    inside: &FnvHashSet<Cell>,
    passages: &CoordinateBitmap,
) {
    use crate::element_processing::{connected_blocks::whole_block, doors};

    let floor = config.start_y_offset + config.abs_terrain_offset;
    for p in plans.iter().filter(|p| !p.double) {
        let (nx, nz) = p.normal;
        // On a corner the only way in may be sideways. Only close the
        // sides of a door on this floor with a clear way straight through.
        let back = (p.x - nx, p.z - nz);
        if !inside.contains(&back)
            || wall.contains(&back)
            || !editor
                .get_block_absolute(p.x, floor + 1, p.z)
                .is_some_and(|b| doors::DOOR_HALVES.contains(&b))
            || (1..=2).any(|h| {
                editor
                    .get_block_absolute(back.0, floor + h, back.1)
                    .is_some_and(|b| b != AIR && b != LIGHT)
            })
        {
            continue;
        }
        for side in [-1, 1] {
            let (x, z) = (p.x + side * nz, p.z - side * nx);
            let step = (x + nx, z + nz);
            if !inside.contains(&(x, z))
                || !wall.contains(&step)
                || wall.contains(&(x, z))
                || (1..=2).any(|h| doors::obstructs_door(editor, x, floor + h, z))
                || [(x, z), step].into_iter().any(|(x, z)| {
                    passages.contains(x, z)
                        || facade.is_door(x, z)
                        || facade.is_party(x, z)
                        || config.is_flat_column(x, z)
                })
            {
                continue;
            }
            // A recessed pane may already fill the upper cell. Where it
            // doesn't, finish the jamb in the wall material above its base.
            let course = |y| {
                editor
                    .get_block_absolute(step.0, y, step.1)
                    .filter(|&b| b != LIGHT && whole_block(b))
            };
            let Some(base) = course(floor + 1) else {
                continue;
            };
            let top = course(floor + 2).unwrap_or_else(|| config.own_wall());
            for (y, block) in [(floor + 1, base), (floor + 2, top)] {
                let block = supported_wall_block(editor, block, x, y, z);
                editor.set_block_absolute(block, x, y, z, None, None);
            }
        }
    }
}

/// A node rendered before its building leaves this exact pair, without
/// any facing properties. Do not remove the door of another building.
pub(super) fn claim_mapped_door(editor: &mut WorldEditor, x: i32, z: i32) {
    editor.claim_building_door(x, z);
    let y = editor.get_ground_level(x, z);
    if editor.get_block_absolute(x, y + 1, z) == Some(DARK_OAK_DOOR_LOWER)
        && editor.get_block_absolute(x, y + 2, z) == Some(DARK_OAK_DOOR_UPPER)
        && editor.block_properties_absolute(x, y + 1, z).is_none()
        && editor.block_properties_absolute(x, y + 2, z).is_none()
    {
        for h in [y + 1, y + 2] {
            editor.set_block_absolute(AIR, x, h, z, None, Some(&[]));
        }
    }
}

/// A street entrance can serve a lower storey where the whole
/// opening fits into the exposed wall. Require a clear, walkable room
/// behind it. Never cut the terrain or an interior to force the fit.
pub(super) fn lower_entry(
    editor: &WorldEditor,
    plan: &EntrancePlan,
    config: &BuildingConfig,
    inside: &FnvHashSet<Cell>,
    tags: &HashMap<String, String>,
) -> Option<i32> {
    let (x, z) = (plan.x, plan.z);
    let (nx, nz) = plan.normal;
    let ground = editor.get_ground_level(x + nx, z + nz);
    if plan.double
        || nx.abs() + nz.abs() != 1
        || config.is_flat_column(x, z)
        || tags
            .get("building:levels:underground")
            .is_some_and(|s| s.trim().parse::<f64>().is_ok_and(|n| n <= 0.))
        || config.condition != BuildingCondition::Normal
        || !(4..=2 * config.floor_cycle.max(3) + 2).contains(&(config.start_y_offset - ground))
        || obstructed(editor, x + nx, z + nz)
        || editor.get_ground_level(x, z).abs_diff(ground) > 1
        || editor
            .get_block_absolute(x, config.start_y_offset + 1, z)
            .is_some_and(|b| b.name().ends_with("_door"))
        || (1..=3).any(|h| {
            editor
                .get_block_absolute(x, ground + h, z)
                .is_none_or(|b| b == AIR || b == config.window_block || b.name().ends_with("_door"))
        })
    {
        return None;
    }
    let mut previous = ground;
    for i in [-1, 1, 2] {
        let (u, v) = (x - nx * i, z - nz * i);
        let y = editor.get_ground_level(u, v);
        if (i > 0 && !inside.contains(&(u, v)))
            || editor.water_at(u, v)
            || y.abs_diff(previous) > 1
            || y.abs_diff(ground) > 1
            || (y + 1..=y.max(previous) + 2)
                .any(|h| editor.get_block_absolute(u, h, v).is_some_and(|b| b != AIR))
        {
            return None;
        }
        previous = y;
    }
    Some(ground)
}

/// Reconsider a guessed single door only when the chosen window bay
/// strands it. Stay on the same street wall and keep its window rhythm.
pub(super) fn level_bay(
    editor: &WorldEditor,
    element: &ProcessedWay,
    config: &BuildingConfig,
    facade: &FacadePlan,
    ctx: &BuildingContext,
    plan: &mut EntrancePlan,
) -> bool {
    let (nx, nz) = plan.normal;
    let floor = config.start_y_offset;
    let reachable = |x, z| {
        let y = editor.get_ground_level(x + nx, z + nz);
        y == floor
            || (y < floor
                && plan_doorstep_steps(editor, (x, z), plan.normal, floor)
                    .is_some_and(|run| run.iter().all(|&((x, z), _)| !obstructed(editor, x, z))))
    };
    if plan.double
        || config.axis.is_some()
        || config.ground != GroundFloor::Plain
        || config.is_flat_column(plan.x, plan.z)
        || reachable(plan.x, plan.z)
    {
        return false;
    }
    let columns = facade_columns(&element.nodes, config);
    let Some(at) = columns
        .iter()
        .find(|c| (c.x, c.z) == (plan.x, plan.z) && c.normal == plan.normal)
    else {
        return false;
    };
    let candidate = columns
        .iter()
        .filter(|c| {
            c.seg == at.seg
                && c.normal == at.normal
                && c.slot().is_window()
                && !c.corner()
                && (c.pos - at.pos).abs() <= 10
                && !facade.is_party(c.x, c.z)
                && ctx.party_tops.walls_at(c.x, c.z, element.id).is_none()
                && !config.is_flat_column(c.x, c.z)
                && !ctx.building_passages.contains(c.x, c.z)
                && !ctx.building_footprints.contains(c.x + nx, c.z + nz)
                && !obstructed(editor, c.x + nx, c.z + nz)
                && reachable(c.x, c.z)
        })
        .min_by_key(|c| (c.pos - at.pos).abs());
    if let Some(c) = candidate {
        (plan.x, plan.z) = (c.x, c.z);
        return true;
    }
    false
}

struct Step {
    cell: Cell,
    ground: i32,
    top: i32,
}

/// The first tread is beside the landing, its high half facing the door.
/// Require headroom along the entire run, a clear exit and a passable strip
/// outside it. A blocked flight never writes even its first step.
fn side_run(
    editor: &WorldEditor,
    start: Cell,
    normal: Cell,
    along: Cell,
    floor: i32,
    foreign: &dyn Fn(i32, i32) -> bool,
) -> Option<Vec<Step>> {
    let mut run = Vec::new();
    for i in 0..=7 {
        let (x, z) = (start.0 + i * along.0, start.1 + i * along.1);
        let y = editor.get_ground_level(x, z);
        let top = floor - (i - 1).max(0);
        let air = |x, y, z| editor.get_block_absolute(x, y, z).is_none_or(|b| b == AIR);
        if obstructed(editor, x, z)
            || foreign(x, z)
            || y > top
            || top - y > 6
            || !(y + 1..=top + 2).all(|h| air(x, h, z))
        {
            return None;
        }
        if i >= 2 && y == top {
            return (run.len() >= 3).then_some(run);
        }
        let (u, v) = (x + normal.0, z + normal.1);
        if y >= top
            || editor.on_mapped_path(x, z)
            || editor.on_pedestrian_street(x, z)
            || obstructed(editor, u, v)
            || foreign(u, v)
            || !air(u, editor.get_ground_level(u, v) + 1, v)
        {
            return None;
        }
        run.push(Step {
            cell: (x, z),
            ground: y,
            top,
        });
    }
    None
}

pub(super) fn return_stair(
    editor: &mut WorldEditor,
    door: Cell,
    normal: Cell,
    floor: i32,
    base: Block,
    foreign: &dyn Fn(i32, i32) -> bool,
) {
    let (nx, nz) = normal;
    let start = (door.0 + nx, door.1 + nz);
    if nx.abs() + nz.abs() != 1
        || !(3..=6).contains(&(floor - editor.get_ground_level(start.0, start.1)))
    {
        return;
    }
    let Some(((dx, dz), run)) = [(-nz, nx), (nz, -nx)]
        .into_iter()
        .filter_map(|along| {
            side_run(editor, start, normal, along, floor, foreign).map(|run| (along, run))
        })
        .min_by_key(|(_, run)| run.len())
    else {
        return;
    };
    let facing = match (dx, dz) {
        (1, 0) => StairFacing::West,
        (-1, 0) => StairFacing::East,
        (0, 1) => StairFacing::North,
        _ => StairFacing::South,
    };
    let stair = create_stair_with_properties(
        get_stair_block_for_material(base),
        facing,
        StairShape::Straight,
    );
    // Seat the bottom tread flush with grade. A later sidewalk cut may
    // lower the next column, so the last riser must also face the walk.
    let Some(last) = run.last() else { return };
    let (ex, ez) = (last.cell.0 + dx, last.cell.1 + dz);
    if editor.lowers_streets()
        && !editor.on_mapped_path(ex, ez)
        && !editor.on_pedestrian_street(ex, ez)
    {
        editor.set_block_with_properties_absolute(
            stair.clone(),
            ex,
            last.top - 1,
            ez,
            Some(&[AIR]),
            None,
        );
        editor.fix_step(ex, ez);
    }
    for (i, step) in run.iter().enumerate() {
        let (x, z) = step.cell;
        for y in step.ground + 1..step.top {
            editor.set_block_absolute(base, x, y, z, Some(&[AIR]), None);
        }
        if i > 0 {
            editor.set_block_with_properties_absolute(
                stair.clone(),
                x,
                step.top,
                z,
                Some(&[AIR]),
                None,
            );
        }
        editor.fix_step(x, z);
    }
}

/// A short garden walk only when there is a real destination. No free ends,
/// cuts through a fence, invented access to a road or paving across water.
pub(super) fn garden_walk(
    editor: &mut WorldEditor,
    door: Cell,
    normal: Cell,
    floor: i32,
    scale: f64,
    paved: &dyn Fn(i32, i32) -> bool,
    foreign: &dyn Fn(i32, i32) -> bool,
) {
    let (nx, nz) = normal;
    if nx.abs() + nz.abs() != 1 {
        return;
    }
    let mut path = Vec::new();
    let mut previous = floor;
    for d in 1..=multiply_scale(11, scale).clamp(3, 18) {
        let (x, z) = (door.0 + d * nx, door.1 + d * nz);
        // The threshold occupies the first cell. A one-block drop under
        // it must not hide a two-block step down to the first paving stone.
        let ground = editor.get_ground_level(x, z);
        let y = if d == 1 { ground.max(floor) } else { ground };
        if obstructed(editor, x, z)
            || foreign(x, z)
            || ground.abs_diff(previous) > 1
            || (1..=2).any(|h| {
                editor
                    .get_block_absolute(x, y + h, z)
                    .is_some_and(|b| b != AIR)
            })
            || editor
                .garden_land()
                .is_some_and(|land| land.grounds.contains(x, z))
        {
            return;
        }
        if editor.on_mapped_path(x, z) || paved(x, z) {
            if d < 3 {
                return;
            }
            for (x, y, z) in path {
                editor.keep_door_way(x, z);
                editor.set_block_absolute(
                    SMOOTH_STONE,
                    x,
                    y,
                    z,
                    Some(&[AIR, GRASS_BLOCK, DIRT]),
                    None,
                );
            }
            return;
        }
        if d > 1 {
            if editor
                .get_block_absolute(x, y, z)
                .is_some_and(|b| !matches!(b, AIR | GRASS_BLOCK | DIRT))
            {
                return;
            }
            path.push((x, y, z));
        }
        previous = y;
    }
}

/// A dressed coping and masonry courses on tall exposed retaining walls.
/// Use the building's own material family. A small plinth stays plain.
pub(super) fn retaining_course(base: Block, depth: i32, height: i32, x: i32, z: i32) -> Block {
    if height < 5 {
        return base;
    }
    match (base, depth) {
        (STONE_BRICKS, 0) | (STONE_BRICKS, 7 | 14 | 21) => POLISHED_ANDESITE,
        (COBBLESTONE, 0) | (COBBLESTONE, 7 | 14 | 21) => STONE_BRICKS,
        (POLISHED_BLACKSTONE, 0) | (POLISHED_BLACKSTONE, 7 | 14 | 21) => POLISHED_BLACKSTONE_BRICKS,
        (STONE_BRICKS, _)
            if height > 8
                && (x.wrapping_mul(37) ^ z.wrapping_mul(61) ^ depth.wrapping_mul(29))
                    .rem_euclid(19)
                    == 0 =>
        {
            CRACKED_STONE_BRICKS
        }
        _ => base,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::coordinate_system::cartesian::XZBBox;
    use crate::element_processing::building_test_support::{
        bitmap_with_rect, rect_way, test_editor,
    };
    use crate::element_processing::doors::generate_doors;

    #[test]
    fn a_negative_or_upper_level_entrance_never_leaves_a_standalone_door() {
        let area = XZBBox::rect_from_min_max(0, 0, 40, 40).unwrap();
        let mut way = rect_way(1, 10, 10, 30, 30, &[]);
        let node = &mut way.nodes[0];
        for (key, value) in [("entrance", "no"), ("door", "no"), ("level", " 0.5 ")] {
            let mut editor = test_editor(&area);
            node.tags = [
                ("entrance".to_owned(), "yes".to_owned()),
                (key.to_owned(), value.to_owned()),
            ]
            .into_iter()
            .collect();
            generate_doors(&mut editor, node);
            assert!((0..=2).all(|y| editor.get_block_absolute(10, y, 10).is_none()));
        }
    }

    #[test]
    fn a_mapped_node_cannot_leave_an_extra_door_under_its_building() {
        let area = XZBBox::rect_from_min_max(0, 0, 40, 40).unwrap();
        let mut way = rect_way(1, 10, 10, 30, 30, &[]);
        let node = &mut way.nodes[0];
        node.tags.insert("entrance".into(), "main".into());
        for node_first in [true, false] {
            let mut editor = test_editor(&area);
            if node_first {
                generate_doors(&mut editor, node);
                assert_eq!(
                    editor.get_block_absolute(10, 1, 10),
                    Some(DARK_OAK_DOOR_LOWER)
                );
            }
            claim_mapped_door(&mut editor, 10, 10);
            generate_doors(&mut editor, node);
            for h in 1..=2 {
                editor.set_block_absolute(STONE_BRICKS, 10, h, 10, None, None);
                assert_eq!(editor.get_block_absolute(10, h, 10), Some(STONE_BRICKS));
            }
        }
    }

    #[test]
    fn another_buildings_oriented_door_is_not_a_placeholder() {
        let area = XZBBox::rect_from_min_max(0, 0, 40, 40).unwrap();
        let mut editor = test_editor(&area);
        for (h, block) in [(1, DARK_OAK_DOOR_LOWER), (2, DARK_OAK_DOOR_UPPER)] {
            editor.set_block_with_properties_absolute(
                cached_prop_block(block, &[("facing", "west")]),
                10,
                h,
                10,
                None,
                None,
            );
        }
        claim_mapped_door(&mut editor, 10, 10);
        assert_eq!(
            editor.get_block_absolute(10, 1, 10),
            Some(DARK_OAK_DOOR_LOWER)
        );
        assert_eq!(
            editor.get_block_absolute(10, 2, 10),
            Some(DARK_OAK_DOOR_UPPER)
        );
    }

    #[test]
    fn a_lower_door_needs_a_clear_room_and_must_respect_basement_tags() {
        let area = XZBBox::rect_from_min_max(0, 0, 40, 40).unwrap();
        let mut editor = test_editor(&area);
        let mut config = super::super::style_tests::test_config(9, false, false);
        config.start_y_offset = 5;
        let plan = EntrancePlan {
            x: 20,
            z: 20,
            normal: (0, 1),
            tangent: (1, 0),
            double: false,
            style: DoorStyle::DarkOak,
            garage: false,
            canopy: false,
            lantern: false,
            stoop: false,
        };
        let inside = [(20, 19), (20, 18)].into_iter().collect();
        let mut tags = HashMap::new();
        let entry = |e: &WorldEditor, t: &HashMap<String, String>| {
            lower_entry(e, &plan, &config, &inside, t)
        };
        assert_eq!(entry(&editor, &tags), None);
        for y in 1..=5 {
            editor.set_block_absolute(STONE_BRICKS, 20, y, 20, None, None);
        }
        assert_eq!(entry(&editor, &tags), Some(0));
        editor.set_block_absolute(DARK_OAK_DOOR_LOWER, 20, 6, 20, None, None);
        assert_eq!(entry(&editor, &tags), None);
        editor.set_block_absolute(AIR, 20, 6, 20, None, Some(&[]));
        tags.insert("building:levels:underground".into(), "0".into());
        assert_eq!(entry(&editor, &tags), None);
        editor.set_block_absolute(BRICK, 20, 2, 19, None, None);
        assert_eq!(entry(&editor, &HashMap::new()), None);
    }

    #[test]
    fn supported_steps_connect_floor_to_grade_on_all_four_sides() {
        let area = XZBBox::rect_from_min_max(0, 0, 40, 40).unwrap();
        for (u, v) in [(0, 1), (1, 0), (0, -1), (-1, 0)] {
            let mut editor = test_editor(&area);
            return_stair(&mut editor, (20, 20), (u, v), 4, STONE_BRICKS, &|_, _| {
                false
            });
            for i in 0..=4 {
                let (x, z) = (20 + u - i * v, 20 + v + i * u);
                assert!(editor.fixed_step(x, z));
                let y = 4 - (i - 1).max(0);
                if i > 0 {
                    assert_eq!(editor.get_block_absolute(x, y, z), Some(STONE_BRICK_STAIRS));
                }
                for h in 1..y {
                    assert_eq!(editor.get_block_absolute(x, h, z), Some(STONE_BRICKS));
                }
                assert!(editor.get_block_absolute(x, y + 1, z).is_none());
            }
        }
    }

    #[test]
    fn no_partial_steps_between_a_neighbour_and_a_footway() {
        let area = XZBBox::rect_from_min_max(0, 0, 40, 40).unwrap();
        let mut editor = test_editor(&area);
        editor.set_mapped_paths(Arc::new(bitmap_with_rect(&area, 22, 18, 24, 24)));
        return_stair(&mut editor, (20, 20), (0, 1), 4, STONE_BRICKS, &|x, _| {
            x < 18
        });
        for x in 14..=26 {
            assert!(!editor.fixed_step(x, 21));
            assert!(editor.get_block_absolute(x, 1, 21).is_none());
        }
    }

    #[test]
    fn garden_walk_requires_an_unobstructed_connection() {
        let area = XZBBox::rect_from_min_max(0, 0, 40, 40).unwrap();
        for (paved, blocked, laid) in [
            (false, false, false),
            (true, true, false),
            (true, false, true),
        ] {
            let mut editor = test_editor(&area);
            if blocked {
                editor.register_barrier(20, 25);
            }
            garden_walk(
                &mut editor,
                (20, 20),
                (0, 1),
                0,
                1.,
                &|_, z| paved && z == 27,
                &|_, _| false,
            );
            for z in 22..27 {
                assert_eq!(
                    editor.get_block_absolute(20, 0, z),
                    laid.then_some(SMOOTH_STONE)
                );
            }
            assert!(editor.get_block_absolute(20, 0, 27).is_none());
        }
    }

    #[test]
    fn garden_walk_checks_both_ends_and_reserved_columns_before_paving() {
        use crate::osm_parser::ProcessedElement;
        use crate::trees::mapped::MappedTrunks;
        let area = XZBBox::rect_from_min_max(0, 0, 40, 40).unwrap();
        let check = |mut editor: WorldEditor| {
            garden_walk(
                &mut editor,
                (20, 20),
                (0, 1),
                0,
                1.,
                &|_, z| z == 27,
                &|_, _| false,
            );
            for z in 22..27 {
                assert!(!editor.in_door_way(20, z));
                assert!(editor.get_block_absolute(20, 0, z).is_none());
            }
        };
        for z in [21, 27] {
            let mut editor = test_editor(&area);
            editor.set_block_absolute(BRICK, 20, 2, z, None, None);
            check(editor);
        }
        let mut editor = test_editor(&area);
        editor.set_skylights(Arc::new([(20, 24)].into_iter().collect()));
        check(editor);

        let mut editor = test_editor(&area);
        let mut tree = rect_way(1, 20, 25, 30, 30, &[]).nodes.remove(0);
        tree.tags.insert("natural".into(), "tree".into());
        editor.set_mapped_trunks(Arc::new(MappedTrunks::collect(
            &[ProcessedElement::Node(tree)],
            1.,
        )));
        check(editor);

        let mut editor = test_editor(&area);
        editor.register_road_surface_y(20, 21, -1);
        for z in 22..=27 {
            editor.register_road_surface_y(20, z, -2);
        }
        check(editor);
    }
}
