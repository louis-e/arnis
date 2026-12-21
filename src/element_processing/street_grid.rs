//! Streets mapped a block off the grid line they follow, which a lowered street's curb shows.

use crate::bresenham::bresenham_line;
use crate::element_processing::bridges::is_bridge_way;
use crate::element_processing::highways::{is_carriageway, surface_highway_type};
use crate::element_processing::railways::is_at_grade_track;
use crate::osm_parser::{ProcessedElement, ProcessedNode, ProcessedWay};
use fnv::{FnvHashMap, FnvHashSet};

/// Blocks along per block across that a segment may stray and still run along an axis.
const ALONG_PER_BLOCK_ACROSS: i32 = 6;

/// The shortest stretch between junctions, in blocks, that is put on a line of its own.
const MIN_STRETCH: i32 = 6;

/// Blocks along per block of drift past which a street runs at a slant.
const ALONG_PER_DRIFT: i32 = 20;

/// How far beside a segment, in blocks, water or a track keeps its nodes where they are mapped.
const REACH: i32 = 6;

/// How many blocks along a segment a track must run beside it to keep it where it is.
const RAIL_ALONG: usize = 4;

/// A node, told apart by where it lies as well as its id.
type Key = (u64, i32, i32);

/// A segment of a way along one axis: its nodes and its length.
struct Segment {
    ends: [usize; 2],
    len: i32,
}

/// What a way does here: put on its line, keep the nodes it shares where they are, or neither.
#[derive(PartialEq)]
enum Role {
    Straightened,
    Pins,
    Ignored,
}

/// Streets and paths drawn on the ground are put on their line; ways not built are ignored;
/// everything else, highway areas and platforms among them, keeps its nodes.
fn role(way: &ProcessedWay) -> Role {
    let tag = |k: &str| way.tags.get(k).map(String::as_str);
    let Some(highway) = tag("highway") else {
        return Role::Pins;
    };
    if matches!(
        highway,
        "proposed" | "construction" | "abandoned" | "razed" | "disused" | "planned"
    ) {
        return Role::Ignored;
    }
    let closed =
        way.nodes.len() > 2 && way.nodes.first().map(|n| n.id) == way.nodes.last().map(|n| n.id);
    let drawn = surface_highway_type(way).is_some()
        && !matches!(
            highway,
            "platform" | "rest_area" | "services" | "elevator" | "corridor"
        )
        && !(closed && highway == "pedestrian")
        && !is_bridge_way(way)
        && ["tunnel", "covered", "indoor"]
            .iter()
            .all(|k| tag(k).is_none_or(|v| v == "no"))
        && ["layer", "level"]
            .iter()
            .all(|k| tag(k).is_none_or(|v| v.trim().parse::<f64>().is_ok_and(|l| l == 0.0)));
    if drawn {
        Role::Straightened
    } else {
        Role::Pins
    }
}

/// The cells of the tracks on the ground, which a street running beside keeps its place by.
fn rail_cells(elements: &[ProcessedElement]) -> FnvHashSet<(i32, i32)> {
    let mut cells = FnvHashSet::default();
    for element in elements {
        let ProcessedElement::Way(way) = element else {
            continue;
        };
        let rail = way.tags.get("railway").is_some_and(|r| {
            matches!(
                r.as_str(),
                "rail" | "light_rail" | "tram" | "narrow_gauge" | "preserved" | "funicular"
            ) || (r == "subway" && is_at_grade_track(way))
        });
        if !rail || way.tags.get("tunnel").is_some_and(|t| t != "no") {
            continue;
        }
        for pair in way.nodes.windows(2) {
            let (a, b) = (&pair[0], &pair[1]);
            cells.extend(
                bresenham_line(a.x, 0, a.z, b.x, 0, b.z)
                    .into_iter()
                    .map(|(x, _, z)| (x, z)),
            );
        }
    }
    cells
}

/// The axis a segment runs along, 0 for x and 1 for z.
fn axis(dx: i32, dz: i32) -> Option<usize> {
    let along = |a: i32, b: i32| (b == 0 && a >= 2) || (b == 1 && a >= ALONG_PER_BLOCK_ACROSS);
    if along(dx, dz) {
        Some(0)
    } else if along(dz, dx) {
        Some(1)
    } else {
        None
    }
}

/// Whether water lies within `REACH` of the segment from `a` to `b`, or a track runs beside it.
fn kept_by(
    a: &ProcessedNode,
    b: &ProcessedNode,
    near_water: &impl Fn(i32, i32) -> bool,
    rails: &FnvHashSet<(i32, i32)>,
) -> bool {
    let along_x = (b.x - a.x).abs() > (b.z - a.z).abs();
    let (sx, sz) = if along_x { (0, 1) } else { (1, 0) };
    let mut by_rail = 0;
    for (x, _, z) in bresenham_line(a.x, 0, a.z, b.x, 0, b.z) {
        let side = |k: i32| (x + k * sx, z + k * sz);
        if (-REACH..=REACH).any(|k| near_water(side(k).0, side(k).1)) {
            return true;
        }
        if !rails.is_empty() && (-REACH..=REACH).any(|k| rails.contains(&side(k))) {
            by_rail += 1;
            if by_rail >= RAIL_ALONG {
                return true;
            }
        }
    }
    false
}

/// How a street along one axis is put on the grid.
#[derive(Clone, Copy)]
enum Fit {
    /// Whole, on this line.
    Line(i32),
    /// A stretch at a time, junction to junction.
    Stretches,
    /// Not at all: it runs at a slant.
    Slanted,
}

/// The line nodes keep within a block of: a fixed node's, the middle of three or the longer of two.
fn line_within(on: &FnvHashMap<i32, i32>, fixed: &FnvHashSet<i32>) -> Option<i32> {
    let lo = *on.keys().min()?;
    let hi = *on.keys().max()?;
    if fixed.len() > 1 {
        return None;
    }
    if let Some(&line) = fixed.iter().next() {
        return (lo >= line - 1 && hi <= line + 1).then_some(line);
    }
    match hi - lo {
        0 => Some(lo),
        1 if on[&hi] > on[&lo] => Some(hi),
        1 => Some(lo),
        2 => Some(lo + 1),
        _ => None,
    }
}

fn find(parent: &mut [usize], mut i: usize) -> usize {
    while parent[i] != i {
        parent[i] = parent[parent[i]];
        i = parent[i];
    }
    i
}

/// Groups segments that share a node `joins` lets through; the group of each segment.
fn groups(segs: &[Segment], joins: impl Fn(usize) -> bool) -> Vec<usize> {
    let mut parent: Vec<usize> = (0..segs.len()).collect();
    let mut first: FnvHashMap<usize, usize> = FnvHashMap::default();
    for (s, seg) in segs.iter().enumerate() {
        for e in seg.ends.into_iter().filter(|&e| joins(e)) {
            let other = *first.entry(e).or_insert(s);
            let (ra, rb) = (find(&mut parent, other), find(&mut parent, s));
            parent[ra.max(rb)] = ra.min(rb);
        }
    }
    (0..segs.len()).map(|s| find(&mut parent, s)).collect()
}

/// Puts each street that keeps within a block of a grid line onto it, else each stretch between
/// junctions. A node another feature shares, or one by water or a track, stays put. Returns
/// how many nodes moved.
pub fn straighten_streets(
    elements: &mut [ProcessedElement],
    near_water: impl Fn(i32, i32) -> bool,
) -> usize {
    let mut index: FnvHashMap<Key, usize> = FnvHashMap::default();
    let mut keys: Vec<Key> = Vec::new();
    let mut segments: [Vec<Segment>; 2] = [Vec::new(), Vec::new()];
    // How many segment ends of car roads, and of other ways, meet at each node.
    let mut ends: Vec<[u32; 2]> = Vec::new();
    let mut kept: Vec<usize> = Vec::new();
    let rails = rail_cells(elements);
    for element in elements.iter() {
        let ProcessedElement::Way(way) = element else {
            continue;
        };
        if role(way) != Role::Straightened {
            continue;
        }
        let cars = usize::from(way.tags.get("highway").is_some_and(|h| is_carriageway(h)));
        for pair in way.nodes.windows(2) {
            let mut node = |n: &ProcessedNode| {
                *index.entry((n.id, n.x, n.z)).or_insert_with(|| {
                    keys.push((n.id, n.x, n.z));
                    ends.push([0, 0]);
                    keys.len() - 1
                })
            };
            let at = [node(&pair[0]), node(&pair[1])];
            for e in at {
                ends[e][cars] += 1;
            }
            let (dx, dz) = ((pair[1].x - pair[0].x).abs(), (pair[1].z - pair[0].z).abs());
            if let Some(a) = axis(dx, dz) {
                if kept_by(&pair[0], &pair[1], &near_water, &rails) {
                    kept.extend(at);
                }
                segments[a].push(Segment {
                    ends: at,
                    len: dx.max(dz),
                });
            }
        }
    }
    if keys.is_empty() {
        return 0;
    }
    // Nodes other features share stay put, and so do those by water or a track.
    let mut pinned = vec![false; keys.len()];
    for &e in &kept {
        pinned[e] = true;
    }
    let mut pin = |n: &ProcessedNode| {
        if let Some(&e) = index.get(&(n.id, n.x, n.z)) {
            pinned[e] = true;
        }
    };
    for element in elements.iter() {
        match element {
            ProcessedElement::Way(way) if role(way) == Role::Pins => {
                way.nodes.iter().for_each(&mut pin)
            }
            ProcessedElement::Relation(relation) => {
                for member in &relation.members {
                    member.way.nodes.iter().for_each(&mut pin);
                }
            }
            _ => {}
        }
    }
    // Each node's line along x (its new z) and along z (its new x).
    let mut lines: Vec<[Option<i32>; 2]> = vec![[None, None]; keys.len()];
    for (axis, segs) in segments.iter().enumerate() {
        let across = |e: usize| if axis == 0 { keys[e].2 } else { keys[e].1 };
        let along = |e: usize| if axis == 0 { keys[e].1 } else { keys[e].2 };
        // A fork: two segments along the axis leave a node to the same side.
        let mut sides: FnvHashMap<usize, [u32; 2]> = FnvHashMap::default();
        for seg in segs {
            for (i, &e) in seg.ends.iter().enumerate() {
                let side = usize::from(along(seg.ends[1 - i]) > along(e));
                sides.entry(e).or_default()[side] += 1;
            }
        }
        let fork = |e: usize| sides.get(&e).is_some_and(|s| s[0] > 1 || s[1] > 1);
        // A stretch ends at a junction of three or more ways of a kind, a fork, or a node
        // that stays put.
        let joint = |e: usize| pinned[e] || ends[e][0] >= 3 || ends[e][1] >= 3 || fork(e);
        let street = groups(segs, |e| !fork(e));
        let stretch = groups(segs, |e| !joint(e));
        // The length on each line and the extent of each street, and of each stretch.
        let mut on_street: FnvHashMap<usize, (FnvHashMap<i32, i32>, [i32; 4])> =
            FnvHashMap::default();
        let mut on_stretch: FnvHashMap<usize, ([FnvHashMap<i32, i32>; 2], i32)> =
            FnvHashMap::default();
        // The lines of the nodes that stay put, per street and per stretch.
        let mut fixed: [FnvHashMap<usize, FnvHashSet<i32>>; 2] = Default::default();
        for (s, seg) in segs.iter().enumerate() {
            let (on, extent) = on_street.entry(street[s]).or_insert_with(|| {
                (
                    FnvHashMap::default(),
                    [i32::MAX, i32::MIN, i32::MAX, i32::MIN],
                )
            });
            let (by_place, len) = on_stretch.entry(stretch[s]).or_default();
            for e in seg.ends {
                if pinned[e] {
                    fixed[0].entry(street[s]).or_default().insert(across(e));
                    fixed[1].entry(stretch[s]).or_default().insert(across(e));
                }
                *on.entry(across(e)).or_default() += seg.len;
                *extent = [
                    extent[0].min(along(e)),
                    extent[1].max(along(e)),
                    extent[2].min(across(e)),
                    extent[3].max(across(e)),
                ];
                *by_place[usize::from(!joint(e))]
                    .entry(across(e))
                    .or_default() += seg.len;
            }
            *len += seg.len;
        }
        let none = FnvHashSet::default();
        let fits: FnvHashMap<usize, Fit> = on_street
            .iter()
            .map(|(&root, (on, extent))| {
                let fit = match line_within(on, fixed[0].get(&root).unwrap_or(&none)) {
                    Some(line) => Fit::Line(line),
                    None if (extent[3] - extent[2]) * ALONG_PER_DRIFT > extent[1] - extent[0] => {
                        Fit::Slanted
                    }
                    None => Fit::Stretches,
                };
                (root, fit)
            })
            .collect();
        // A stretch takes its street's line, or where the street drifts, its own.
        let mut stretch_line: FnvHashMap<usize, (i32, i32)> = FnvHashMap::default();
        for s in 0..segs.len() {
            let (by_place, len) = &on_stretch[&stretch[s]];
            let line = match fits[&street[s]] {
                Fit::Line(line) => Some(line),
                Fit::Stretches if *len >= MIN_STRETCH => line_within(
                    if by_place[1].is_empty() {
                        &by_place[0]
                    } else {
                        &by_place[1]
                    },
                    fixed[1].get(&stretch[s]).unwrap_or(&none),
                ),
                Fit::Stretches | Fit::Slanted => None,
            };
            if let Some(line) = line {
                stretch_line.insert(stretch[s], (line, *len));
            }
        }
        // A joint takes the line of the longest stretch through it; one that stays put, its own.
        let mut joint_line: FnvHashMap<usize, (i32, i32)> = FnvHashMap::default();
        for (s, seg) in segs.iter().enumerate() {
            let Some(&(line, len)) = stretch_line.get(&stretch[s]) else {
                continue;
            };
            for e in seg.ends.into_iter().filter(|&e| joint(e) && !pinned[e]) {
                let best = joint_line.entry(e).or_insert((line, len));
                if (len, -line) > (best.1, -best.0) {
                    *best = (line, len);
                }
            }
        }
        for (s, seg) in segs.iter().enumerate() {
            let Some(&(line, _)) = stretch_line.get(&stretch[s]) else {
                continue;
            };
            for e in seg.ends {
                if !joint(e) {
                    lines[e][axis] = Some(line);
                } else if let Some(&(line, _)) = joint_line.get(&e) {
                    lines[e][axis] = Some(line);
                }
            }
        }
    }
    let moves: FnvHashMap<Key, (Option<i32>, Option<i32>)> = keys
        .iter()
        .zip(&lines)
        .filter(|(k, l)| l[0].is_some_and(|z| z != k.2) || l[1].is_some_and(|x| x != k.1))
        .map(|(k, l)| (*k, (l[1], l[0])))
        .collect();
    let shift = |n: &mut ProcessedNode| {
        if let Some(&(x, z)) = moves.get(&(n.id, n.x, n.z)) {
            n.x = x.unwrap_or(n.x);
            n.z = z.unwrap_or(n.z);
        }
    };
    for element in elements.iter_mut() {
        match element {
            ProcessedElement::Way(way) => way.nodes.iter_mut().for_each(shift),
            ProcessedElement::Node(node) => shift(node),
            ProcessedElement::Relation(_) => {}
        }
    }
    moves.len()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::element_processing::building_test_support::tag_map;

    fn way(id: u64, nodes: &[(u64, i32, i32)], tags: &[(&str, &str)]) -> ProcessedElement {
        ProcessedElement::Way(ProcessedWay {
            id,
            nodes: nodes
                .iter()
                .map(|&(id, x, z)| ProcessedNode {
                    id,
                    tags: Default::default(),
                    x,
                    z,
                })
                .collect(),
            tags: tag_map(tags),
        })
    }

    fn street(id: u64, nodes: &[(u64, i32, i32)]) -> ProcessedElement {
        way(id, nodes, &[("highway", "residential")])
    }

    fn at(elements: &[ProcessedElement], way: u64) -> Vec<(i32, i32)> {
        elements
            .iter()
            .find_map(|e| match e {
                ProcessedElement::Way(w) if w.id == way => {
                    Some(w.nodes.iter().map(|n| (n.x, n.z)).collect())
                }
                _ => None,
            })
            .unwrap()
    }

    #[test]
    fn a_street_a_block_off_its_line_in_places_is_put_on_it() {
        let mut elements = vec![
            street(
                1,
                &[
                    (1, 0, 50),
                    (2, 40, 50),
                    (3, 70, 51),
                    (4, 100, 51),
                    (5, 160, 50),
                ],
            ),
            ProcessedElement::Node(ProcessedNode {
                id: 3,
                tags: tag_map(&[("highway", "crossing")]).into(),
                x: 70,
                z: 51,
            }),
        ];
        assert_eq!(straighten_streets(&mut elements, |_, _| false), 2);
        assert!(at(&elements, 1).iter().all(|&(_, z)| z == 50));
        // A node mapped on the street moves with it.
        assert!(matches!(&elements[1], ProcessedElement::Node(n) if n.z == 50));
    }

    #[test]
    fn a_cross_street_keeps_its_own_line_through_a_shared_node() {
        let mut elements = vec![
            street(1, &[(1, 0, 50), (2, 60, 51), (3, 120, 50), (4, 200, 50)]),
            street(2, &[(2, 60, 51), (5, 61, 0)]),
            street(3, &[(2, 60, 51), (6, 60, 100)]),
        ];
        straighten_streets(&mut elements, |_, _| false);
        assert_eq!(at(&elements, 1)[1], (60, 50));
        assert!(at(&elements, 2)
            .iter()
            .chain(&at(&elements, 3))
            .all(|&(x, _)| x == 60));
    }

    #[test]
    fn a_node_another_feature_shares_stays_and_the_street_takes_its_line() {
        let mut elements = vec![
            street(1, &[(1, 0, 50), (2, 40, 51), (3, 70, 50), (4, 100, 50)]),
            way(
                2,
                &[(2, 40, 51), (7, 40, 70), (8, 20, 70), (2, 40, 51)],
                &[("building", "yes")],
            ),
        ];
        straighten_streets(&mut elements, |_, _| false);
        assert!(at(&elements, 1).iter().all(|&(_, z)| z == 51));
        assert_eq!(at(&elements, 2)[0], (40, 51));
    }

    #[test]
    fn a_slanting_street_and_a_bridge_keep_their_steps() {
        // One block across per seven along, all the way.
        let slant: Vec<(u64, i32, i32)> = (0..12)
            .map(|i| (i + 1, i as i32 * 7, 50 + i as i32))
            .collect();
        let mut elements = vec![
            street(1, &slant),
            way(
                2,
                &[(20, 0, 80), (21, 50, 81), (22, 100, 80)],
                &[("highway", "residential"), ("bridge", "yes")],
            ),
        ];
        assert_eq!(straighten_streets(&mut elements, |_, _| false), 0);
    }

    #[test]
    fn a_drifting_street_is_put_on_its_lines_junction_to_junction() {
        // Three blocks of 40, drifting a block each, with cross streets at the junctions.
        let mut elements = vec![street(
            1,
            &[
                (1, 0, 50),
                (2, 20, 51),
                (3, 40, 50),
                (4, 60, 52),
                (5, 80, 51),
                (6, 100, 53),
                (7, 120, 52),
            ],
        )];
        for (i, x) in [(3u64, 40), (5, 80)] {
            elements.push(street(10 + i, &[(i, x, 50 + i as i32 / 2), (20 + i, x, 0)]));
        }
        straighten_streets(&mut elements, |_, _| false);
        let nodes = at(&elements, 1);
        // Each block on one line, a block apart.
        assert_eq!(nodes[1].1, nodes[0].1);
        assert_eq!(nodes[3].1, nodes[4].1);
        assert_eq!(nodes[5].1, nodes[6].1);
        assert!(nodes[3].1 > nodes[1].1 && nodes[5].1 > nodes[3].1);
    }

    #[test]
    fn a_branch_running_beside_a_street_keeps_its_own_line() {
        let mut elements = vec![
            street(1, &[(1, 0, 50), (2, 40, 50), (3, 100, 50)]),
            way(
                2,
                &[(2, 40, 50), (4, 52, 52), (5, 100, 52)],
                &[("highway", "cycleway")],
            ),
        ];
        straighten_streets(&mut elements, |_, _| false);
        assert!(at(&elements, 1).iter().all(|&(_, z)| z == 50));
        assert_eq!(at(&elements, 2)[2], (100, 52));
    }

    #[test]
    fn a_junction_lands_on_one_line_whatever_the_order() {
        // A drifting street ends at a T junction, where a footway carries on along it.
        let ways = |footway_first: bool| {
            let mut elements = vec![
                street(
                    1,
                    &[
                        (1, 0, 50),
                        (2, 30, 50),
                        (3, 60, 51),
                        (4, 100, 51),
                        (5, 140, 53),
                    ],
                ),
                street(2, &[(4, 100, 51), (6, 100, 0)]),
                way(
                    3,
                    &[(4, 100, 51), (7, 130, 52), (8, 160, 52)],
                    &[("highway", "footway")],
                ),
            ];
            if footway_first {
                elements.reverse();
            }
            straighten_streets(&mut elements, |_, _| false);
            at(&elements, 1)[3]
        };
        assert_eq!(ways(false), ways(true));
    }

    #[test]
    fn a_street_beside_a_tram_stays_and_a_way_not_built_is_left_out() {
        let mut tram = vec![
            street(1, &[(1, 0, 50), (2, 40, 51), (3, 100, 50)]),
            way(2, &[(10, 0, 52), (11, 100, 52)], &[("railway", "tram")]),
        ];
        assert_eq!(straighten_streets(&mut tram, |_, _| false), 0);
        // A subway in the open keeps the street too, one under it does not.
        let beside = |tags: &[(&str, &str)]| {
            let mut elements = vec![
                street(1, &[(1, 0, 50), (2, 40, 51), (3, 100, 50)]),
                way(2, &[(10, 0, 52), (11, 100, 52)], tags),
            ];
            straighten_streets(&mut elements, |_, _| false)
        };
        assert_eq!(beside(&[("railway", "subway")]), 0);
        assert!(beside(&[("railway", "subway"), ("tunnel", "yes")]) > 0);
        assert!(beside(&[("railway", "subway"), ("layer", "-2")]) > 0);
        let mut unbuilt = vec![
            street(1, &[(1, 0, 50), (2, 40, 51), (3, 100, 50)]),
            way(
                2,
                &[(2, 40, 51), (12, 40, 90)],
                &[("highway", "construction")],
            ),
        ];
        straighten_streets(&mut unbuilt, |_, _| false);
        assert!(at(&unbuilt, 1).iter().all(|&(_, z)| z == 50));
        assert_eq!(at(&unbuilt, 2)[0], (40, 50));
    }

    #[test]
    fn a_street_by_water_stays_as_mapped() {
        let mut elements = vec![street(1, &[(1, 0, 50), (2, 40, 51), (3, 100, 50)])];
        assert_eq!(straighten_streets(&mut elements, |_, z| z >= 55), 0);
        assert_eq!(at(&elements, 1)[1], (40, 51));
    }
}
