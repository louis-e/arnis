//! The ground a model stands on, and which mapped buildings are hidden under it.

use crate::models_3d::catalogue::contains;
use crate::models_3d::{element_anchor, may_be_hidden, whole_footprint};
use crate::osm_parser::{ProcessedElement, ProcessedMemberRole, ProcessedNode};
use std::collections::{HashMap, HashSet};

type ElementKey = (&'static str, u64);
type Ring = Vec<[f64; 2]>;

/// Tag the parser leaves beside the footprint tag: the closed outer rings as mapped, as
/// "x,z x,z ...;x,z ...". Missing when the rings do not close.
const OUTLINE_TAG: &str = "arnis:model_outline";

/// Points per side of the grid an outline's area is weighed on.
const GRID: i32 = 48;

/// Share of a building's area that must lie on a landmark for the building to be part of it.
const MIN_SHARE: f64 = 0.5;

#[derive(Clone, Copy, Debug)]
pub(crate) struct Bbox {
    pub min_x: i32,
    pub min_z: i32,
    pub max_x: i32,
    pub max_z: i32,
}

impl Bbox {
    pub fn contains(&self, x: i32, z: i32) -> bool {
        x >= self.min_x && x <= self.max_x && z >= self.min_z && z <= self.max_z
    }

    /// The element's bounds, as mapped when the parser left them.
    pub fn of(element: &ProcessedElement) -> Option<Self> {
        if let Some((_, [min_x, min_z, max_x, max_z])) = whole_footprint(element.tags()) {
            return Some(Self {
                min_x,
                min_z,
                max_x,
                max_z,
            });
        }
        let mut nodes: Box<dyn Iterator<Item = &ProcessedNode>> = match element {
            ProcessedElement::Node(n) => Box::new(std::iter::once(n)),
            ProcessedElement::Way(w) => Box::new(w.nodes.iter()),
            ProcessedElement::Relation(r) => {
                Box::new(r.members.iter().flat_map(|m| m.way.nodes.iter()))
            }
        };
        let first = nodes.next()?;
        let start = Self {
            min_x: first.x,
            min_z: first.z,
            max_x: first.x,
            max_z: first.z,
        };
        Some(nodes.fold(start, |b, n| Self {
            min_x: b.min_x.min(n.x),
            min_z: b.min_z.min(n.z),
            max_x: b.max_x.max(n.x),
            max_z: b.max_z.max(n.z),
        }))
    }
}

/// `ways` joined into rings; `None` unless there are some and all of them close.
fn closed_rings(mut ways: Vec<Vec<ProcessedNode>>) -> Option<Vec<Ring>> {
    crate::element_processing::merge_way_segments(&mut ways);
    let closed = |r: &Vec<ProcessedNode>| {
        r.len() >= 4 && {
            let (a, b) = (&r[0], &r[r.len() - 1]);
            a.id == b.id || ((a.x - b.x).abs() <= 1 && (a.z - b.z).abs() <= 1)
        }
    };
    if ways.is_empty() || !ways.iter().all(closed) {
        return None;
    }
    let ring = |r: Vec<ProcessedNode>| {
        r.iter()
            .map(|n| [f64::from(n.x), f64::from(n.z)])
            .collect::<Ring>()
    };
    Some(ways.into_iter().map(ring).collect())
}

/// `OUTLINE_TAG` for an element whose outer ways as mapped are `outers`.
pub(crate) fn outline_tag(outers: Vec<Vec<ProcessedNode>>) -> Option<(String, String)> {
    let ring = |r: &Ring| {
        let points: Vec<String> = r.iter().map(|[x, z]| format!("{x},{z}")).collect();
        points.join(" ")
    };
    let rings: Vec<String> = closed_rings(outers)?.iter().map(ring).collect();
    Some((OUTLINE_TAG.to_string(), rings.join(";")))
}

fn tagged_outline(tags: &HashMap<String, String>) -> Option<Vec<Ring>> {
    let point = |p: &str| {
        let (x, z) = p.split_once(',')?;
        Some([x.parse().ok()?, z.parse().ok()?])
    };
    tags.get(OUTLINE_TAG)?
        .split(';')
        .map(|r| r.split(' ').map(point).collect())
        .collect()
}

struct Outline {
    outers: Vec<Ring>,
    /// Holes; the parser's tag knows none.
    inners: Vec<Ring>,
}

impl Outline {
    /// `None` when the element's outline is not known whole.
    fn of(element: &ProcessedElement) -> Option<Self> {
        if whole_footprint(element.tags()).is_some() {
            return Some(Self {
                outers: tagged_outline(element.tags())?,
                inners: Vec::new(),
            });
        }
        match element {
            ProcessedElement::Node(_) => None,
            ProcessedElement::Way(w) => Some(Self {
                outers: closed_rings(vec![w.nodes.clone()])?,
                inners: Vec::new(),
            }),
            ProcessedElement::Relation(r) => {
                let ways = |role: ProcessedMemberRole| {
                    let members = r.members.iter().filter(|m| m.role == role);
                    closed_rings(members.map(|m| m.way.nodes.clone()).collect())
                };
                Some(Self {
                    outers: ways(ProcessedMemberRole::Outer)?,
                    inners: ways(ProcessedMemberRole::Inner).unwrap_or_default(),
                })
            }
        }
    }

    fn holds(&self, p: [f64; 2]) -> bool {
        self.outers.iter().any(|r| contains(r, p)) && !self.inners.iter().any(|r| contains(r, p))
    }

    /// Points spread evenly over the area; none when it has next to no area.
    fn samples(&self) -> Vec<[f64; 2]> {
        let points = || self.outers.iter().flatten();
        let bound = |i: usize| {
            points().fold((f64::MAX, f64::MIN), |(lo, hi), p| {
                (lo.min(p[i]), hi.max(p[i]))
            })
        };
        let (x, z) = (bound(0), bound(1));
        let at =
            |(lo, hi): (f64, f64), i: i32| lo + (hi - lo) * (f64::from(i) + 0.5) / f64::from(GRID);
        (0..GRID * GRID)
            .map(|i| [at(x, i % GRID), at(z, i / GRID)])
            .filter(|&p| self.holds(p))
            .collect()
    }
}

/// Whether at least `MIN_SHARE` of `samples` lies in `outline`; `None` without samples.
fn mostly_in(samples: &[[f64; 2]], outline: &Outline) -> Option<bool> {
    let inside = samples.iter().filter(|&&p| outline.holds(p)).count();
    (!samples.is_empty()).then_some(inside as f64 >= MIN_SHARE * samples.len() as f64)
}

/// The ground of an element a model replaces.
pub(crate) struct Footprint {
    bbox: Bbox,
    /// The outline and its samples; without one, the bounds decide.
    outline: Option<(Outline, Vec<[f64; 2]>)>,
    members: Vec<u64>,
}

impl Footprint {
    pub fn of(element: &ProcessedElement, bbox: Bbox) -> Self {
        let outline = Outline::of(element).map(|mut o| {
            // What stands in a landmark's courtyard goes with it, as under a catalogue model.
            o.inners.clear();
            let samples = o.samples();
            (o, samples)
        });
        let members = match element {
            ProcessedElement::Relation(r) => r.members.iter().map(|m| m.way.id).collect(),
            _ => Vec::new(),
        };
        Self {
            bbox,
            outline,
            members,
        }
    }

    fn hides(&self, element: &ProcessedElement) -> bool {
        let Some((x, z)) = element_anchor(element) else {
            return false;
        };
        if !self.bbox.contains(x, z) {
            return false;
        }
        let Some((ground, ground_samples)) = &self.outline else {
            return true;
        };
        if matches!(element, ProcessedElement::Way(w) if self.members.contains(&w.id)) {
            return true;
        }
        let by_area = Outline::of(element).and_then(|building| {
            // A building round a landmark mapped as a piece of it is the landmark's too.
            Some(
                mostly_in(&building.samples(), ground)?
                    || mostly_in(ground_samples, &building).unwrap_or(false),
            )
        });
        by_area.unwrap_or_else(|| ground.holds([f64::from(x) + 0.5, f64::from(z) + 0.5]))
    }
}

/// Unclaimed buildings and parts standing on one of the `footprints`.
pub(crate) fn hidden_under(
    elements: &[ProcessedElement],
    footprints: &[Footprint],
    claimed: impl Fn(&ElementKey) -> bool,
) -> HashSet<ElementKey> {
    if footprints.is_empty() {
        return HashSet::new();
    }
    elements
        .iter()
        .filter(|e| may_be_hidden(e.tags()) && !claimed(&(e.kind(), e.id())))
        .filter(|e| footprints.iter().any(|f| f.hides(e)))
        .map(|e| (e.kind(), e.id()))
        .collect()
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::osm_parser::{ProcessedMember, ProcessedRelation, ProcessedWay};
    use std::sync::Arc;

    pub(crate) fn tags(tags: &[(&str, &str)]) -> HashMap<String, String> {
        tags.iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    fn open_way(id: u64, points: &[(i32, i32)], tagged: &[(&str, &str)]) -> ProcessedWay {
        let node = |&(x, z): &(i32, i32)| ProcessedNode {
            id: ((x + 5000) * 10_000 + z + 5000) as u64,
            tags: Default::default(),
            x,
            z,
        };
        ProcessedWay {
            id,
            nodes: points.iter().map(node).collect(),
            tags: tags(tagged),
        }
    }

    pub(crate) fn ring(
        id: u64,
        points: &[(i32, i32)],
        tagged: &[(&str, &str)],
    ) -> ProcessedElement {
        let closed: Vec<_> = points.iter().chain(&points[..1]).copied().collect();
        ProcessedElement::Way(open_way(id, &closed, tagged))
    }

    fn relation(
        id: u64,
        ways: Vec<(ProcessedMemberRole, ProcessedWay)>,
        tagged: &[(&str, &str)],
    ) -> ProcessedElement {
        let member = |(role, way)| ProcessedMember {
            role,
            way: Arc::new(way),
        };
        ProcessedElement::Relation(ProcessedRelation {
            id,
            members: ways.into_iter().map(member).collect(),
            tags: tags(tagged),
        })
    }

    const HOUSE: &[(&str, &str)] = &[("building", "yes")];
    const PART: &[(&str, &str)] = &[("building:part", "yes")];

    /// A landmark turned 45 degrees in its bounds, 0 to 100 both ways.
    pub(crate) const TURNED: [(i32, i32); 4] = [(70, 0), (100, 30), (30, 100), (0, 70)];

    /// Ways 2 to 4 stand on `TURNED`, 5 to 7 beside it with their anchors in its bounds.
    pub(crate) fn around_turned() -> Vec<ProcessedElement> {
        vec![
            ring(2, &[(45, 45), (55, 45), (55, 55), (45, 55)], PART),
            // Its anchor is outside, two thirds of it inside.
            ring(
                3,
                &[(20, 50), (40, 50), (40, 70), (20, 50), (20, 49), (19, 49)],
                PART,
            ),
            ring(4, &[(60, 20), (75, 20), (75, 35), (60, 35)], HOUSE),
            ring(5, &[(5, 5), (20, 5), (20, 20), (5, 20)], HOUSE),
            ring(6, &[(80, 80), (90, 80), (90, 90), (80, 90)], PART),
            // Its corner is over the landmark's edge.
            ring(7, &[(10, 30), (37, 30), (37, 37), (10, 37)], HOUSE),
        ]
    }

    fn hidden(landmark: &ProcessedElement, others: &[ProcessedElement]) -> Vec<u64> {
        let footprint = Footprint::of(landmark, Bbox::of(landmark).unwrap());
        let found = hidden_under(others, &[footprint], |_| false);
        let mut ids: Vec<u64> = found.into_iter().map(|(_, id)| id).collect();
        ids.sort_unstable();
        ids
    }

    #[test]
    fn a_turned_landmark_hides_what_stands_on_it_and_not_its_neighbours() {
        let others = around_turned();
        assert_eq!(hidden(&ring(1, &TURNED, HOUSE), &others), [2, 3, 4]);
        // An outline that does not close leaves the bounds to decide.
        let open = ProcessedElement::Way(open_way(1, &TURNED, HOUSE));
        assert_eq!(hidden(&open, &others), [2, 3, 4, 5, 6, 7]);
    }

    #[test]
    fn every_outer_ring_of_a_relation_hides_and_the_room_between_does_not() {
        use ProcessedMemberRole::{Inner, Outer, Part};
        let square = |id, x0: i32, x1: i32, z0: i32, z1: i32, tagged| {
            ring(id, &[(x0, z0), (x1, z0), (x1, z1), (x0, z1)], tagged)
        };
        let others = [
            square(11, 10, 20, 10, 20, HOUSE),
            square(12, 140, 150, 10, 20, PART),
            square(13, 70, 90, 10, 20, HOUSE),
            square(14, 22, 28, 22, 28, PART),
            square(15, 60, 65, 40, 45, PART),
        ];
        let rings = || {
            vec![
                // The first ring comes in two pieces.
                (Outer, open_way(21, &[(0, 0), (50, 0), (50, 50)], &[])),
                (Outer, open_way(22, &[(0, 0), (0, 50), (50, 50)], &[])),
                (
                    Outer,
                    open_way(23, &[(120, 0), (170, 0), (170, 50), (120, 0)], &[]),
                ),
                (
                    Inner,
                    open_way(24, &[(20, 20), (30, 20), (30, 30), (20, 20)], &[]),
                ),
                // Listed by the relation, so it is the landmark's wherever it stands.
                (Part, open_way(15, &[(60, 40), (65, 40), (65, 45)], &[])),
            ]
        };
        assert_eq!(
            hidden(&relation(1, rings(), HOUSE), &others),
            [11, 12, 14, 15]
        );
        // With a piece missing the outline is not known.
        let torn = rings().into_iter().skip(1).collect();
        assert_eq!(
            hidden(&relation(1, torn, HOUSE), &others)[..3],
            [11, 12, 13]
        );
    }

    #[test]
    fn a_ring_shaped_building_round_the_landmark_stays_and_one_it_is_part_of_goes() {
        use ProcessedMemberRole::{Inner, Outer};
        let landmark = ring(1, &[(40, 40), (60, 40), (60, 60), (40, 60)], HOUSE);
        let outer = [(0, 0), (100, 0), (100, 100), (0, 100), (0, 0)];
        let hole = [(30, 30), (70, 30), (70, 70), (30, 70), (30, 30)];
        let round = relation(
            2,
            vec![
                (Outer, open_way(21, &outer, &[])),
                (Inner, open_way(22, &hole, &[])),
            ],
            HOUSE,
        );
        let whole = ring(3, &outer[..4], HOUSE);
        assert_eq!(hidden(&landmark, &[round, whole]), [3]);
    }

    #[test]
    fn a_one_world_piece_reads_the_outline_the_parser_left() {
        let as_mapped = |points: &[(i32, i32)], id, tagged: &[(&str, &str)], outline: bool| {
            let ProcessedElement::Way(whole) = ring(id, points, tagged) else {
                unreachable!()
            };
            // The piece holds a corner of it only.
            let mut cut = open_way(id, &[(0, 0), (1, 0), (1, 1), (0, 0)], tagged);
            cut.tags
                .extend(crate::models_3d::footprint_tag(whole.nodes.iter()));
            if outline {
                cut.tags.extend(outline_tag(vec![whole.nodes]));
            }
            ProcessedElement::Way(cut)
        };
        let mut others = around_turned();
        others.push(as_mapped(
            &[(-20, 25), (43, 25), (43, 32), (-20, 32)],
            8,
            HOUSE,
            true,
        ));
        others.push(as_mapped(
            &[(45, 45), (55, 45), (55, 55), (45, 55)],
            9,
            HOUSE,
            true,
        ));
        let known = as_mapped(&TURNED, 1, HOUSE, true);
        assert_eq!(hidden(&known, &others), [2, 3, 4, 9]);
        // Bounds alone hide as they did.
        let bounds = as_mapped(&TURNED, 1, HOUSE, false);
        assert_eq!(hidden(&bounds, &others), [2, 3, 4, 5, 6, 7, 8, 9]);
    }
}
