//! Skylights mapped as building parts in open ground, over rooms below: glass in the paving.

use std::collections::HashMap;

use fnv::FnvHashSet;

use crate::block_definitions::{
    Block, AIR, BLUE_ICE, GRAY_CONCRETE, ICE, LIGHT_GRAY_STAINED_GLASS, PACKED_ICE, SNOW_LAYER,
    WATER,
};
use crate::bresenham::bresenham_line;
use crate::coordinate_system::cartesian::XZBBox;
use crate::floodfill::flood_fill_area;
use crate::floodfill_cache::relation_rings;
use crate::ground_decoration::LOOSE_PLANTS;
use crate::osm_parser::{ProcessedElement, ProcessedMemberRole, ProcessedNode};
use crate::world_editor::WorldEditor;

/// Set by the parser on a skylight in no building's group or relation.
pub(crate) const TAG: &str = "arnis:ground_skylight";

type Cells = FnvHashSet<(i32, i32)>;
type Ring = Vec<(i32, i32)>;

const NEIGHBOURS: [(i32, i32); 4] = [(1, 0), (-1, 0), (0, 1), (0, -1)];

/// Whether the tags describe a skylight and say nothing of a height or a storey.
pub(crate) fn is_skylight(tags: &HashMap<String, String>) -> bool {
    const HEIGHTS: [&str; 4] = ["height", "building:levels", "roof:height", "roof:levels"];
    const STOREYS: [&str; 5] = [
        "layer",
        "level",
        "min_level",
        "building:min_level",
        "min_height",
    ];
    let value = |key: &str| tags.get(key).map(|v| v.trim());
    // `skylightm` is a slip mapped on a whole square.
    matches!(value("window"), Some("skylight" | "skylightm"))
        && value("building:part").is_some_and(|p| !matches!(p, "roof" | "no"))
        && !tags.contains_key("building")
        && !HEIGHTS.iter().any(|k| tags.contains_key(*k))
        && STOREYS
            .iter()
            .all(|k| value(k).is_none_or(|v| v.parse() == Ok(0.0)))
        && matches!(value("location"), None | Some("surface"))
}

/// Closed rings of an element, clipped to `within`.
fn rings(element: &ProcessedElement, roles: &[ProcessedMemberRole], within: &XZBBox) -> Vec<Ring> {
    match element {
        ProcessedElement::Way(way) => {
            let ring = crate::clipping::clip_way_to_bbox(&way.nodes, within);
            vec![ring.iter().map(|n| (n.x, n.z)).collect()]
        }
        ProcessedElement::Relation(rel) => roles
            .iter()
            .flat_map(|role| relation_rings(rel, role.clone(), within))
            .collect(),
        ProcessedElement::Node(_) => Vec::new(),
    }
}

fn filled(rings: &[Ring]) -> Cells {
    rings
        .iter()
        .flat_map(|r| flood_fill_area(r, None))
        .collect()
}

/// The cells on the lines of the rings.
fn lines(rings: &[Ring]) -> Cells {
    let sides = rings.iter().flat_map(|r| r.windows(2));
    sides
        .flat_map(|s| bresenham_line(s[0].0, 0, s[0].1, s[1].0, 0, s[1].1))
        .map(|(x, _, z)| (x, z))
        .collect()
}

/// `[min_x, min_z, max_x, max_z]` of an element's nodes.
fn bounds(element: &ProcessedElement) -> Option<[i32; 4]> {
    let grow = |b: Option<[i32; 4]>, n: &ProcessedNode| {
        let [x0, z0, x1, z1] = b.unwrap_or([n.x, n.z, n.x, n.z]);
        Some([x0.min(n.x), z0.min(n.z), x1.max(n.x), z1.max(n.z)])
    };
    match element {
        ProcessedElement::Way(way) => way.nodes.iter().fold(None, grow),
        ProcessedElement::Relation(rel) => {
            let nodes = rel.members.iter().flat_map(|m| &m.way.nodes);
            nodes.fold(None, grow)
        }
        ProcessedElement::Node(_) => None,
    }
}

/// The buildings that stand as such, each with its bounds.
fn buildings<'a>(
    elements: impl Iterator<Item = &'a ProcessedElement>,
) -> Vec<(&'a ProcessedElement, [i32; 4])> {
    elements
        .filter(|e| is_building(e) && !e.tags().contains_key(TAG))
        .filter_map(|e| Some((e, bounds(e)?)))
        .collect()
}

fn near(within: &XZBBox, [x0, z0, x1, z1]: [i32; 4]) -> bool {
    x0 <= within.max_x() && x1 >= within.min_x() && z0 <= within.max_z() && z1 >= within.min_z()
}

/// The cells of a skylight, its outline included and its holes left out, and a box round them.
fn pane(element: &ProcessedElement) -> Option<(Cells, XZBBox)> {
    let [x0, z0, x1, z1] = bounds(element)?;
    let within = XZBBox::rect_from_min_max(x0 - 1, z0 - 1, x1 + 1, z1 + 1).ok()?;
    let mut outer = rings(element, &[ProcessedMemberRole::Outer], &within);
    outer.retain(|r| r.len() >= 4 && r.first() == r.last());
    let mut cells = filled(&outer);
    cells.extend(lines(&outer));
    if matches!(element, ProcessedElement::Relation(_)) {
        let holes = filled(&rings(element, &[ProcessedMemberRole::Inner], &within));
        cells.retain(|c| !holes.contains(c));
    }
    Some((cells, within))
}

fn is_building(element: &ProcessedElement) -> bool {
    let tags = element.tags();
    let named = |key: &str| tags.get(key).is_some_and(|v| v != "no");
    (named("building")
        || named("building:part")
        || tags.get("type").map(String::as_str) == Some("building"))
        && !crate::element_processing::buildings::is_underground_building(tags)
}

/// Whether a building stands on a pane, or round it with a courtyard.
fn covered(element: &ProcessedElement, buildings: &[(&ProcessedElement, [i32; 4])]) -> bool {
    use ProcessedMemberRole::{Inner, Outer, Part};
    let Some((cells, within)) = pane(element) else {
        return false;
    };
    // Buildings side by side share their edge cells.
    let inside = |(x, z): &&(i32, i32)| {
        NEIGHBOURS
            .iter()
            .all(|(dx, dz)| cells.contains(&(x + dx, z + dz)))
    };
    let mut inner: Vec<_> = cells.iter().filter(inside).collect();
    if inner.is_empty() {
        inner = cells.iter().collect();
    }
    let mut close = buildings.iter().filter(|(_, b)| near(&within, *b));
    close.any(|(e, _)| {
        let ground = filled(&rings(e, &[Outer, Inner, Part], &within));
        inner.iter().any(|c| ground.contains(c))
    })
}

/// Unmarks skylights on or in a building, its courtyards too, and those given a height since.
pub(crate) fn settle(elements: &mut [ProcessedElement], added: &[ProcessedElement]) {
    // An unmarked one is a building to those that overlap it, so once more after each.
    loop {
        let marked: Vec<usize> = (0..elements.len())
            .filter(|&i| elements[i].tags().contains_key(TAG))
            .collect();
        if marked.is_empty() {
            return;
        }
        let standing = buildings(elements.iter().chain(added));
        let lost: Vec<usize> = marked
            .into_iter()
            .filter(|&i| !is_skylight(elements[i].tags()) || covered(&elements[i], &standing))
            .collect();
        if lost.is_empty() {
            return;
        }
        for i in lost {
            match &mut elements[i] {
                ProcessedElement::Way(way) => way.tags.remove(TAG),
                ProcessedElement::Relation(rel) => rel.tags.remove(TAG),
                ProcessedElement::Node(_) => None,
            };
        }
    }
}

/// A skylight taken out of the elements, and the columns it covers.
pub(crate) struct Skylight {
    element: ProcessedElement,
    cells: Cells,
}

/// Takes the marked skylights out of `elements`, so that nothing sees a building there.
pub(crate) fn take(
    elements: &mut Vec<ProcessedElement>,
    keep: impl Fn(&(&'static str, u64)) -> bool,
) -> Vec<Skylight> {
    let marked = |e: &ProcessedElement| {
        e.tags().contains_key(TAG) && is_skylight(e.tags()) && !keep(&(e.kind(), e.id()))
    };
    if !elements.iter().any(marked) {
        return Vec::new();
    }
    let (taken, left): (Vec<_>, Vec<_>) = std::mem::take(elements).into_iter().partition(marked);
    *elements = left;
    let standing = buildings(elements.iter());
    let without_walls = |element: ProcessedElement| {
        let (mut cells, within) = pane(&element)?;
        for (building, _) in standing.iter().filter(|(_, b)| near(&within, *b)) {
            let rings = rings(building, &[ProcessedMemberRole::Outer], &within);
            let (ground, walls) = (filled(&rings), lines(&rings));
            cells.retain(|c| !ground.contains(c) && !walls.contains(c));
        }
        Some(Skylight { element, cells })
    };
    taken.into_iter().filter_map(without_walls).collect()
}

/// What `look` finds with the taken skylights back among the elements.
pub(crate) fn with_taken<T>(
    skylights: &[Skylight],
    elements: &mut Vec<ProcessedElement>,
    look: impl FnOnce(&[ProcessedElement]) -> T,
) -> T {
    let own = elements.len();
    elements.extend(skylights.iter().map(|s| s.element.clone()));
    let found = look(elements);
    elements.truncate(own);
    found
}

/// The columns of the `skylights` nothing in `replaced` stands for, less those `in_use`.
pub(crate) fn columns(
    skylights: &[Skylight],
    replaced: impl Fn(&(&'static str, u64)) -> bool,
    in_use: impl Fn(i32, i32) -> bool,
) -> Cells {
    skylights
        .iter()
        .filter(|s| !replaced(&(s.element.kind(), s.element.id())))
        .flat_map(|s| s.cells.iter().copied())
        .filter(|&(x, z)| !in_use(x, z))
        .collect()
}

/// Lays the glass over a dark floor where nothing but plants stands, after all that builds there.
pub(crate) fn lay(editor: &mut WorldEditor) {
    let Some(cells) = editor.skylights() else {
        return;
    };
    const ANY: Option<&[Block]> = Some(&[]);
    const WET: [Block; 4] = [WATER, ICE, PACKED_ICE, BLUE_ICE];
    let loose = |b: Block| b == AIR || b == SNOW_LAYER || LOOSE_PLANTS.contains(&b);
    for &(x, z) in cells.iter() {
        if !editor.owns(x, z) || editor.in_door_way(x, z) {
            continue;
        }
        let y = editor.get_absolute_y(x, 0, z);
        let floor = editor.get_block_absolute(x, y, z);
        let on_it = editor.get_block_absolute(x, y + 1, z);
        if floor.is_some_and(|b| WET.contains(&b)) || !on_it.is_none_or(loose) {
            continue;
        }
        editor.set_block_absolute(GRAY_CONCRETE, x, y, z, None, ANY);
        editor.set_block_absolute(LIGHT_GRAY_STAINED_GLASS, x, y + 1, z, None, ANY);
        // Cleared where empty too, or a neighbouring tile's plants fill it again.
        for up in y + 2..y + 4 {
            if !editor.get_block_absolute(x, up, z).is_none_or(loose) {
                break;
            }
            editor.clear_block_absolute(x, up, z);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::element_processing::building_test_support::{rect_way, tag_map, test_editor};
    use crate::osm_parser::{ProcessedMember, ProcessedRelation, ProcessedWay};
    use std::sync::Arc;

    const PART: (&str, &str) = ("building:part", "yes");
    const WINDOW: (&str, &str) = ("window", "skylight");
    const MARK: (&str, &str) = (TAG, "yes");

    fn way(id: u64, r: [i32; 4], tags: &[(&str, &str)]) -> ProcessedElement {
        ProcessedElement::Way(rect_way(id, r[0], r[1], r[2], r[3], tags))
    }

    fn relation(
        id: u64,
        tags: &[(&str, &str)],
        rings: &[(ProcessedMemberRole, [i32; 4])],
    ) -> ProcessedElement {
        ProcessedElement::Relation(ProcessedRelation {
            id,
            tags: tag_map(tags),
            members: rings
                .iter()
                .enumerate()
                .map(|(i, (role, r))| ProcessedMember {
                    role: role.clone(),
                    way: Arc::new(rect_way(id * 10 + i as u64, r[0], r[1], r[2], r[3], &[])),
                })
                .collect(),
        })
    }

    fn skylight() -> ProcessedElement {
        way(1, [20, 20, 40, 36], &[PART, WINDOW, MARK])
    }

    /// Whether the skylight keeps its mark among `others`, with `added` from Overture.
    fn stays_flat(others: Vec<ProcessedElement>, added: &[ProcessedElement]) -> bool {
        let mut elements = vec![skylight()];
        elements.extend(others);
        settle(&mut elements, added);
        elements[0].tags().contains_key(TAG)
    }

    #[test]
    fn only_a_part_with_no_height_or_storey_is_a_skylight() {
        let is = |more: &[(&str, &str)]| is_skylight(&tag_map(&[&[PART, WINDOW], more].concat()));
        assert!(is(&[]));
        assert!(is(&[("window", "skylightm")]));
        assert!(is(&[("layer", "0"), ("location", "surface")]));
        for more in [
            ("window", "yes"),
            ("building:part", "roof"),
            ("building:part", "no"),
            ("building", "yes"),
            ("height", "12 ft"),
            ("building:levels", "3;4"),
            ("roof:height", "2"),
            ("roof:levels", "1"),
            ("layer", "1"),
            ("layer", "-1"),
            ("level", "2"),
            ("level", "0;1"),
            ("min_level", "1"),
            ("building:min_level", "3"),
            ("min_height", "9"),
            ("location", "roof"),
            ("location", "underground"),
        ] {
            assert!(!is(&[more]), "{more:?}");
        }
        assert!(!is_skylight(&tag_map(&[WINDOW])));
    }

    #[test]
    fn a_skylight_on_or_in_a_building_is_built_as_any_part() {
        use ProcessedMemberRole::{Inner, Outer};
        let building = ("building", "yes");
        assert!(stays_flat(vec![], &[]));
        // The glass roof over the court of the Palácio da Bolsa in Porto is its inner ring.
        let court = relation(
            2,
            &[building],
            &[(Outer, [5, 5, 60, 60]), (Inner, [20, 20, 40, 36])],
        );
        assert!(!stays_flat(vec![court], &[]));
        let over = |tags: &[(&str, &str)]| way(3, [25, 10, 60, 50], tags);
        assert!(!stays_flat(vec![over(&[building])], &[]));
        assert!(!stays_flat(vec![over(&[PART])], &[]));
        assert!(!stays_flat(vec![], &[over(&[building])]), "Overture's");
        assert!(stays_flat(vec![over(&[("leisure", "park")])], &[]));
        assert!(stays_flat(
            vec![over(&[building, ("location", "underground")])],
            &[]
        ));
        let beside = way(4, [40, 20, 60, 36], &[building]);
        assert!(stays_flat(vec![beside], &[]), "wall to wall");
    }

    #[test]
    fn an_l_shaped_skylight_in_an_l_shaped_building_is_no_ground() {
        let l = |id: u64, tags: &[(&str, &str)], o: i32| {
            let corners = [
                (0, 0),
                (60, 0),
                (60, 12),
                (12, 12),
                (12, 60),
                (0, 60),
                (0, 0),
            ];
            let toward = |v: i32| match v {
                0 => o,
                v => v - o,
            };
            ProcessedElement::Way(ProcessedWay {
                id,
                tags: tag_map(tags),
                nodes: corners
                    .iter()
                    .enumerate()
                    .map(|(i, &(x, z))| ProcessedNode {
                        id: id * 100 + i as u64,
                        tags: Default::default(),
                        x: toward(x),
                        z: toward(z),
                    })
                    .collect(),
            })
        };
        let mut elements = vec![
            l(1, &[PART, WINDOW, MARK], 2),
            l(2, &[("building", "yes")], 0),
        ];
        settle(&mut elements, &[]);
        assert!(!elements[0].tags().contains_key(TAG));
    }

    #[test]
    fn a_height_from_elsewhere_makes_it_a_part_again() {
        let mut elements = vec![way(
            1,
            [20, 20, 40, 36],
            &[PART, WINDOW, MARK, ("height", "9.0")],
        )];
        settle(&mut elements, &[]);
        assert!(!elements[0].tags().contains_key(TAG));
    }

    #[test]
    fn holes_and_the_walls_beside_stay_out_of_the_glass() {
        use ProcessedMemberRole::{Inner, Outer};
        let mut elements = vec![
            relation(
                1,
                &[PART, WINDOW, MARK],
                &[(Outer, [10, 10, 50, 50]), (Inner, [25, 25, 35, 35])],
            ),
            way(2, [50, 10, 70, 50], &[("building", "yes")]),
        ];
        settle(&mut elements, &[]);
        let taken = take(&mut elements, |_| false);
        assert_eq!(elements.len(), 1);
        let cells = columns(&taken, |_| false, |_, _| false);
        assert!(!cells.contains(&(30, 30)), "hole");
        assert!(cells.contains(&(20, 30)));
        assert!(!cells.contains(&(50, 30)), "the neighbour's wall");
        assert!(cells.contains(&(48, 30)));
    }

    #[test]
    fn a_kept_one_stays_among_the_elements() {
        let mut elements = vec![skylight()];
        assert!(take(&mut elements, |key| *key == ("way", 1)).is_empty());
        assert_eq!(elements.len(), 1);
    }

    #[test]
    fn a_pane_in_a_pane_and_one_mapped_twice_stay_glass() {
        let marked = |id, r| way(id, r, &[PART, WINDOW, MARK]);
        let mut elements = vec![
            skylight(),
            marked(2, [24, 24, 30, 30]),
            marked(3, [20, 20, 40, 36]),
        ];
        settle(&mut elements, &[]);
        assert_eq!(take(&mut elements, |_| false).len(), 3);
        // One on a building is a part again, and so a building to the pane it lies in.
        let mut elements = vec![
            skylight(),
            marked(2, [36, 24, 50, 30]),
            way(4, [44, 20, 60, 36], &[("building", "yes")]),
        ];
        settle(&mut elements, &[]);
        assert!(take(&mut elements, |_| false).is_empty());
    }

    #[test]
    fn a_strip_a_block_wide_is_glass_out_to_its_outline() {
        let mut elements = vec![way(1, [20, 20, 21, 40], &[PART, WINDOW, MARK])];
        settle(&mut elements, &[]);
        let taken = take(&mut elements, |_| false);
        let cells = columns(&taken, |_| false, |_, _| false);
        assert_eq!(cells.len(), 2 * 21);
        // An open line is no pane, and no house either.
        let mut open = rect_way(1, 20, 20, 21, 40, &[PART, WINDOW, MARK]);
        open.nodes.pop();
        let mut elements = vec![ProcessedElement::Way(open)];
        settle(&mut elements, &[]);
        let taken = take(&mut elements, |_| false);
        assert!(elements.is_empty() && columns(&taken, |_| false, |_, _| false).is_empty());
    }

    #[test]
    fn what_stands_on_a_pane_keeps_its_column() {
        use crate::block_definitions::{OAK_FENCE, STONE_BRICKS};
        let xz = XZBBox::rect_from_xz_lengths(60.0, 60.0).unwrap();
        let mut editor = test_editor(&xz);
        let cells: Cells = (20..30).map(|x| (x, 25)).collect();
        for &(x, z) in &cells {
            editor.set_block(STONE_BRICKS, x, 0, z, None, None);
        }
        editor.set_block(OAK_FENCE, 21, 1, 25, None, None);
        editor.set_block(SNOW_LAYER, 22, 1, 25, None, None);
        editor.set_block(ICE, 23, 0, 25, None, Some(&[]));
        editor.keep_door_way(24, 25);
        editor.set_skylights(Arc::new(cells));
        lay(&mut editor);
        let column = |x: i32| {
            [0, 1].map(|y| editor.get_block_absolute(x, editor.get_absolute_y(x, y, 25), 25))
        };
        let pane = [Some(GRAY_CONCRETE), Some(LIGHT_GRAY_STAINED_GLASS)];
        assert_eq!(column(20), pane);
        assert_eq!(column(21), [Some(STONE_BRICKS), Some(OAK_FENCE)]);
        assert_eq!(column(22), pane, "snow");
        assert_eq!(column(23), [Some(ICE), None]);
        assert_eq!(column(24), [Some(STONE_BRICKS), None], "before a door");
    }

    #[test]
    fn the_glass_takes_the_place_of_plants_and_paving_but_not_of_water() {
        use crate::block_definitions::{
            GRASS_BLOCK, STONE_BRICKS, TALL_GRASS_BOTTOM, TALL_GRASS_TOP,
        };
        let xz = XZBBox::rect_from_xz_lengths(60.0, 60.0).unwrap();
        let mut editor = test_editor(&xz);
        let mut elements = vec![skylight()];
        let cells = columns(&take(&mut elements, |_| false), |_| false, |_, _| false);
        for &(x, z) in &cells {
            let under = if x < 30 { GRASS_BLOCK } else { STONE_BRICKS };
            editor.set_block(under, x, 0, z, None, None);
            editor.set_block(TALL_GRASS_BOTTOM, x, 1, z, None, None);
            editor.set_block(TALL_GRASS_TOP, x, 2, z, None, None);
        }
        editor.set_block(WATER, 25, 0, 25, None, Some(&[]));
        editor.set_skylights(Arc::new(cells.clone()));
        lay(&mut editor);
        let at = |x: i32, y: i32, z: i32| {
            editor.get_block_absolute(x, editor.get_absolute_y(x, y, z), z)
        };
        assert_eq!(at(25, 0, 25), Some(WATER));
        for (x, z) in cells.into_iter().filter(|c| *c != (25, 25)) {
            assert_eq!(at(x, 0, z), Some(GRAY_CONCRETE), "{x} {z}");
            assert_eq!(at(x, 1, z), Some(LIGHT_GRAY_STAINED_GLASS), "{x} {z}");
            assert!(
                (2..60).all(|y| at(x, y, z).is_none_or(|b| b == AIR)),
                "{x} {z}"
            );
        }
    }
}
