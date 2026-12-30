//! The ground a model stands on, and which mapped buildings are hidden under it.

use crate::models_3d::{element_anchor, may_be_hidden, whole_footprint};
use crate::osm_parser::{
    merge_spans, overlap, ProcessedElement, ProcessedMemberRole, ProcessedNode,
};
use std::collections::{HashMap, HashSet};

type ElementKey = (&'static str, u64);
type Ring = Vec<[f64; 2]>;

/// The closed rings as mapped: "x,z x,z ...;x,z ...", then the holes behind a "|".
const OUTLINE_TAG: &str = "arnis:model_outline";

/// On a building part: the landmarks it is mapped as a part of, "way/1 relation/2".
pub(crate) const PART_OF_TAG: &str = "arnis:model_part_of";

/// Share of the smaller of a building and a landmark that both must cover to be one.
const MIN_SHARE: f64 = 0.5;

#[derive(Clone, Copy, Debug)]
pub(crate) struct Bbox {
    pub min_x: i32,
    pub min_z: i32,
    pub max_x: i32,
    pub max_z: i32,
}

impl Bbox {
    pub fn intersection(self, other: Self) -> Option<Self> {
        let b = Self {
            min_x: self.min_x.max(other.min_x),
            max_x: self.max_x.min(other.max_x),
            min_z: self.min_z.max(other.min_z),
            max_z: self.max_z.min(other.max_z),
        };
        (b.min_x <= b.max_x && b.min_z <= b.max_z).then_some(b)
    }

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

/// `OUTLINE_TAG` for an element whose outer and inner ways as mapped are these.
pub(crate) fn outline_tag(
    outers: Vec<Vec<ProcessedNode>>,
    inners: Vec<Vec<ProcessedNode>>,
) -> Option<(String, String)> {
    let text = |rings: Vec<Ring>| {
        let ring = |r: &Ring| {
            let points: Vec<String> = r.iter().map(|[x, z]| format!("{x},{z}")).collect();
            points.join(" ")
        };
        rings.iter().map(ring).collect::<Vec<_>>().join(";")
    };
    let mut value = text(closed_rings(outers)?);
    if let Some(holes) = closed_rings(inners) {
        value = format!("{value}|{}", text(holes));
    }
    Some((OUTLINE_TAG.to_string(), value))
}

/// The outer and inner rings in `OUTLINE_TAG`.
fn tagged_rings(tags: &HashMap<String, String>) -> Option<(Vec<Ring>, Vec<Ring>)> {
    let point = |p: &str| {
        let (x, z) = p.split_once(',')?;
        Some([x.parse().ok()?, z.parse().ok()?])
    };
    let rings = |text: &str| {
        text.split(';')
            .map(|r| r.split(' ').map(point).collect::<Option<Ring>>())
            .collect::<Option<Vec<Ring>>>()
    };
    let tag = tags.get(OUTLINE_TAG)?;
    match tag.split_once('|') {
        Some((outers, inners)) => Some((rings(outers)?, rings(inners)?)),
        None => Some((rings(tag)?, Vec::new())),
    }
}

/// The one outer ring as mapped of a building the area's edge cuts.
pub(crate) fn whole_ring(tags: &HashMap<String, String>) -> Option<Ring> {
    let (mut outers, _) = tagged_rings(tags)?;
    (outers.len() == 1).then(|| outers.remove(0))
}

/// The outer and inner rings of an element; `None` when its outline is not known whole.
fn rings_of(element: &ProcessedElement) -> Option<(Vec<Ring>, Vec<Ring>)> {
    if whole_footprint(element.tags()).is_some() {
        return tagged_rings(element.tags());
    }
    match element {
        ProcessedElement::Node(_) => None,
        ProcessedElement::Way(w) => Some((closed_rings(vec![w.nodes.clone()])?, Vec::new())),
        ProcessedElement::Relation(r) => {
            let ways = |role: ProcessedMemberRole| {
                let members = r.members.iter().filter(|m| m.role == role);
                closed_rings(members.map(|m| m.way.nodes.clone()).collect())
            };
            let inners = ways(ProcessedMemberRole::Inner).unwrap_or_default();
            Some((ways(ProcessedMemberRole::Outer)?, inners))
        }
    }
}

type Spans = Vec<(f64, f64)>;

/// Ground covered, as the stretches along x in each row of blocks from `z0` on.
struct Area {
    z0: i32,
    rows: Vec<Spans>,
    size: f64,
}

impl Area {
    /// `None` when it covers next to nothing.
    fn of(outers: &[Ring], inners: &[Ring]) -> Option<Self> {
        let zs = || outers.iter().flatten().map(|p| p[1] as i32);
        let (z0, z1) = (zs().min()?, zs().max()?);
        let mut rows = filled(outers, z0, z1);
        if !inners.is_empty() {
            for (row, holes) in rows.iter_mut().zip(filled(inners, z0, z1)) {
                *row = without(row, &holes);
            }
        }
        let size = rows.iter().flatten().map(|(a, b)| b - a).sum();
        (size > 0.0).then_some(Self { z0, rows, size })
    }

    fn holds(&self, x: f64, z: i32) -> bool {
        let row = usize::try_from(z - self.z0).ok();
        row.and_then(|i| self.rows.get(i))
            .is_some_and(|spans| spans.iter().any(|&(a, b)| (a..b).contains(&x)))
    }

    /// The area both cover; the cost follows the smaller `other`.
    fn shared(&self, other: &Area) -> f64 {
        let row = |(i, spans): (usize, &Spans)| {
            let (first, last) = (spans.first()?, spans.last()?);
            let z = other.z0 + i as i32 - self.z0;
            let own = self.rows.get(usize::try_from(z).ok()?)?;
            let from = own.partition_point(|s| s.1 <= first.0);
            let near = &own[from..];
            let near = &near[..near.partition_point(|s| s.0 < last.1)];
            count_steps(near.len() + spans.len());
            Some(overlap(near, spans))
        };
        other.rows.iter().enumerate().filter_map(row).sum()
    }
}

/// The stretches inside any of `rings`, for the rows `z0` to `z1`.
fn filled(rings: &[Ring], z0: i32, z1: i32) -> Vec<Spans> {
    let mut rows = vec![Spans::new(); (z1 - z0).max(0) as usize];
    let mut crossings: Vec<(usize, f64)> = Vec::new();
    for ring in rings {
        crossings.clear();
        for (a, b) in ring.iter().zip(ring.iter().cycle().skip(1)) {
            let (a, b) = if a[1] <= b[1] { (a, b) } else { (b, a) };
            // The corners are whole blocks, so an edge crosses the middle of every row between.
            for z in (a[1] as i32).max(z0)..(b[1] as i32).min(z1) {
                let along = (f64::from(z) + 0.5 - a[1]) / (b[1] - a[1]);
                crossings.push(((z - z0) as usize, a[0] + (b[0] - a[0]) * along));
            }
        }
        count_steps(ring.len() + crossings.len());
        crossings.sort_unstable_by(|a, b| a.0.cmp(&b.0).then(a.1.total_cmp(&b.1)));
        for &[(row, from), (_, to)] in crossings.as_chunks::<2>().0 {
            rows[row].push((from, to));
        }
    }
    rows.iter_mut().for_each(merge_spans);
    rows
}

/// `spans` less `holes`, both sorted and merged.
fn without(spans: &Spans, holes: &Spans) -> Spans {
    let mut left = Spans::new();
    for &(mut from, to) in spans {
        for &(a, b) in holes {
            if b <= from || a >= to {
                continue;
            }
            if a > from {
                left.push((from, a));
            }
            from = b;
        }
        if from < to {
            left.push((from, to));
        }
    }
    left
}

#[cfg(not(test))]
fn count_steps(_: usize) {}
#[cfg(test)]
use tests::count_steps;

/// The columns of a building: those its walls run through, ring by ring, and those they enclose.
struct Standing {
    rings: Vec<Vec<(i32, i32)>>,
    walls: HashSet<(i32, i32)>,
    area: Area,
}

impl Standing {
    /// `None` when its outline is not known whole.
    fn of(element: &ProcessedElement) -> Option<Self> {
        let (outers, inners) = rings_of(element)?;
        let area = Area::of(&outers, &inners)?;
        let line = |(a, b): (&[f64; 2], &[f64; 2])| {
            let [a, b] = [a, b].map(|p| (p[0] as i32, p[1] as i32));
            let mut line = crate::bresenham::bresenham_line(a.0, 0, a.1, b.0, 0, b.1);
            line.pop();
            line.into_iter().map(|(x, _, z)| (x, z))
        };
        let columns = |ring: &Ring| {
            let corners = ring.iter().zip(ring.iter().cycle().skip(1));
            corners.flat_map(line).collect()
        };
        let rings: Vec<Vec<(i32, i32)>> = outers.iter().chain(&inners).map(columns).collect();
        let walls = rings.iter().flatten().copied().collect();
        Some(Self { rings, walls, area })
    }

    fn holds(&self, (x, z): (i32, i32)) -> bool {
        self.walls.contains(&(x, z)) || self.area.holds(f64::from(x) + 0.5, z)
    }
}

/// Most columns missing in a kept wall that are filled in again.
const WALL_GAP: usize = 7;
/// Fewest columns of a wall that stay where it is broken off.
const WALL_RUN: usize = 3;

/// Closes the short gaps in a stretch of wall not `off` its rooms and drops the stubs left over.
fn mend(kept: &mut [bool], off: impl Fn(usize) -> bool) {
    let stand: Vec<usize> = (0..kept.len()).filter(|&i| kept[i]).collect();
    for pair in stand.windows(2) {
        let gap = pair[0] + 1..pair[1];
        if gap.len() <= WALL_GAP && !gap.clone().any(&off) {
            kept[gap].fill(true);
        }
    }
    let fewest = WALL_RUN.min(kept.len());
    for run in kept.chunk_by_mut(|a, b| a == b) {
        if run.len() < fewest {
            run.fill(false);
        }
    }
}

/// The `drawn` columns in `bounds` where `element` closes a room not `cleared`, at most `deep` behind.
pub(crate) fn walls_among(
    element: &ProcessedElement,
    bounds: Bbox,
    drawn: impl Fn((i32, i32)) -> bool,
    cleared: impl Fn((i32, i32)) -> bool,
    deep: i32,
) -> Vec<(i32, i32)> {
    let Some(own) = Standing::of(element) else {
        return Vec::new();
    };
    const SIDES: [(i32, i32); 4] = [(1, 0), (-1, 0), (0, 1), (0, -1)];
    let left = |c: (i32, i32)| own.holds(c) && !cleared(c);
    let room = |c: (i32, i32)| own.holds(c) && !own.walls.contains(&c);
    let gone = |c: (i32, i32)| room(c) && drawn(c);
    // Room columns where only they lie between one of `walls` and a room left stay shut.
    let shut = |c: (i32, i32), walls: &HashSet<(i32, i32)>| {
        let between = |(dx, dz): &(i32, i32)| {
            let at = |i: i32| (c.0 + dx * i, c.1 + dz * i);
            let rooms = |way: i32| (1..=deep).take_while(|i| gone(at(way * i))).count() as i32;
            let (before, behind) = (rooms(-1) + 1, rooms(1) + 1);
            let (wall, next) = (at(-before), at(behind));
            let near = before + behind <= deep + 1;
            near && walls.contains(&wall) && drawn(wall) && left(next) && room(next)
        };
        gone(c) && SIDES.iter().any(between)
    };
    // Across a corner too: the corner of a wall has its room only there.
    let closes = |&(x, z): &(i32, i32)| {
        let mut round = (-1..=1).flat_map(|dx| (-1..=1).map(move |dz| (x + dx, z + dz)));
        round.any(|c| left(c) || shut(c, &own.walls))
    };
    // Off its rooms where those straight behind it are cleared, up to the next wall if that is near.
    let far = deep + 3;
    let off = |&(x, z): &(i32, i32)| {
        SIDES.iter().any(|(dx, dz)| {
            let at = |i: i32| (x + dx * i, z + dz * i);
            let cleared = |i: &i32| room(at(*i)) && !left(at(*i));
            let rooms = (1..=far).take_while(cleared).count() as i32;
            let end = at(rooms + 1);
            rooms == far || rooms > 0 && own.walls.contains(&end) && !left(end)
        })
    };
    let mut walls = HashSet::new();
    for ring in &own.rings {
        // From a column beside the drawing, or in a ring drawn over whole one likely to go.
        let beside = ring.iter().position(|&c| !drawn(c));
        let goes = |&i: &usize| (closes(&ring[i]), !off(&ring[i]), ring[i]);
        let from = beside.or_else(|| (0..ring.len()).min_by_key(goes));
        let from = from.unwrap_or(0);
        let round = [&ring[from..], &ring[..from]].concat();
        for stretch in round.chunk_by(|&a, &b| drawn(a) == drawn(b)) {
            if drawn(stretch[0]) {
                let mut kept: Vec<bool> = stretch.iter().map(closes).collect();
                mend(&mut kept, |i| off(&stretch[i]));
                let kept = stretch.iter().zip(kept).filter(|(_, kept)| *kept);
                walls.extend(kept.map(|(c, _)| *c));
            }
        }
    }
    // All its columns: its area ends in the middle of those its walls run through.
    let columns = own.area.size + own.walls.len() as f64 / 2.0 + 1.0;
    let mut hits = 0;
    let mut kept = Vec::new();
    for z in bounds.min_z..=bounds.max_z {
        for x in bounds.min_x..=bounds.max_x {
            let c = (x, z);
            if drawn(c) && own.holds(c) {
                hits += 1;
                if 2.0 * f64::from(hits) >= columns {
                    return Vec::new();
                }
                if walls.contains(&c) || shut(c, &walls) {
                    kept.push(c);
                }
            }
        }
    }
    kept
}

/// The ground of the buildings a drawing replaces, their courtyards left out.
pub(crate) struct Grounds(Vec<Standing>);

impl Grounds {
    pub fn of(replaced: &[&ProcessedElement]) -> Self {
        Self(replaced.iter().filter_map(|e| Standing::of(e)).collect())
    }

    pub fn holds(&self, at: (i32, i32)) -> bool {
        self.0.iter().any(|s| s.holds(at))
    }
}

/// Every node as mapped of a roof piece the area cuts: "x,z x,z ...".
const LINE_TAG: &str = "arnis:whole_line";

/// `LINE_TAG` for an element of `nodes`.
pub(crate) fn line_tag(nodes: &[ProcessedNode]) -> (String, String) {
    let points: Vec<String> = nodes.iter().map(|n| format!("{},{}", n.x, n.z)).collect();
    (LINE_TAG.to_string(), points.join(" "))
}

/// An element's nodes, as mapped where the parser left them for a cut way; a closed line's first one once.
pub(crate) fn line_of(element: &ProcessedElement) -> Vec<(i32, i32)> {
    let point = |p: &str| {
        let (x, z) = p.split_once(',')?;
        Some((x.parse().ok()?, z.parse().ok()?))
    };
    let whole = element.tags().get(LINE_TAG);
    let whole = whole.and_then(|t| t.split(' ').map(point).collect::<Option<Vec<_>>>());
    let mut line = whole.unwrap_or_else(|| match element {
        ProcessedElement::Node(n) => vec![(n.x, n.z)],
        ProcessedElement::Way(w) => w.nodes.iter().map(|n| (n.x, n.z)).collect(),
        ProcessedElement::Relation(r) => {
            let nodes = r.members.iter().flat_map(|m| m.way.nodes.iter());
            nodes.map(|n| (n.x, n.z)).collect()
        }
    });
    if line.len() > 1 && line.first() == line.last() {
        line.pop();
    }
    line
}

/// The ground of an element a model replaces.
pub(crate) struct Footprint {
    bbox: Bbox,
    /// Without an outline the bounds decide.
    ground: Option<Area>,
    key: String,
    members: HashSet<u64>,
}

impl Footprint {
    pub fn of(element: &ProcessedElement, bbox: Bbox) -> Self {
        let members = match element {
            ProcessedElement::Relation(r) => r.members.iter().map(|m| m.way.id).collect(),
            _ => HashSet::new(),
        };
        Self {
            bbox,
            // What stands in a landmark's courtyard goes with it.
            ground: rings_of(element).and_then(|(outers, _)| Area::of(&outers, &[])),
            key: format!("{}/{}", element.kind(), element.id()),
            members,
        }
    }

    /// Whether `element` is mapped as a part of the landmark.
    fn owns(&self, element: &ProcessedElement) -> bool {
        let part_of = element.tags().get(PART_OF_TAG);
        part_of.is_some_and(|t| t.split(' ').any(|key| key == self.key))
            || matches!(element, ProcessedElement::Way(w) if self.members.contains(&w.id))
    }
}

fn stands_on(element: &ProcessedElement, footprints: &[Footprint]) -> bool {
    let Some((x, z)) = element_anchor(element) else {
        return false;
    };
    let mut near = footprints
        .iter()
        .filter(|f| f.bbox.contains(x, z))
        .peekable();
    if near.peek().is_none() {
        return false;
    }
    let area = std::cell::LazyCell::new(|| {
        rings_of(element).and_then(|(outers, inners)| Area::of(&outers, &inners))
    });
    near.any(|f| match (&f.ground, f.owns(element)) {
        (None, _) | (_, true) => true,
        (Some(ground), false) => match &*area {
            // The smaller of the two, as a building may surround a landmark that is a piece of it.
            Some(a) => ground.shared(a) >= MIN_SHARE * a.size.min(ground.size),
            None => ground.holds(f64::from(x) + 0.5, z),
        },
    })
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
        .filter(|e| stands_on(e, footprints))
        .map(|e| (e.kind(), e.id()))
        .collect()
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::osm_parser::{ProcessedMember, ProcessedRelation, ProcessedWay};
    use std::cell::Cell;
    use std::sync::Arc;

    thread_local!(static STEPS: Cell<usize> = const { Cell::new(0) });

    pub(super) fn count_steps(n: usize) {
        STEPS.with(|s| s.set(s.get() + n));
    }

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

    /// Ways 2 to 4 stand on `TURNED`, 5 to 8 beside it with their anchors in its bounds.
    pub(crate) fn around_turned() -> Vec<ProcessedElement> {
        // Close nodes at one corner pull the anchor there.
        let on_by_area = [
            (26, 36),
            (27, 36),
            (28, 36),
            (29, 36),
            (42, 36),
            (42, 52),
            (26, 52),
            (26, 39),
            (26, 38),
            (26, 37),
        ];
        let off_by_area = [
            (40, 40),
            (39, 40),
            (38, 40),
            (37, 40),
            (24, 40),
            (24, 24),
            (40, 24),
            (40, 37),
            (40, 38),
            (40, 39),
        ];
        vec![
            ring(2, &[(45, 45), (55, 45), (55, 55), (45, 55)], PART),
            ring(3, &on_by_area, PART),
            ring(4, &[(60, 20), (75, 20), (75, 35), (60, 35)], HOUSE),
            ring(5, &[(5, 5), (20, 5), (20, 20), (5, 20)], HOUSE),
            ring(6, &[(80, 80), (90, 80), (90, 90), (80, 90)], PART),
            // Its corner is over the landmark's edge.
            ring(7, &[(10, 30), (37, 30), (37, 37), (10, 37)], HOUSE),
            ring(8, &off_by_area, HOUSE),
        ]
    }

    /// A drawing of 21 by 21 columns from the origin.
    fn drawn_square() -> HashSet<(i32, i32)> {
        (0..=20)
            .flat_map(|x| (0..=20).map(move |z| (x, z)))
            .collect()
    }

    /// The columns `drawn` leaves an element with these corners, in their order.
    fn kept_of(
        corners: &[(i32, i32)],
        tagged: &[(&str, &str)],
        drawn: &HashSet<(i32, i32)>,
    ) -> Vec<(i32, i32)> {
        let mut kept = among(&ring(1, corners, tagged), drawn, drawn, 1);
        kept.sort_unstable();
        kept
    }

    /// `walls_among` for sets of columns.
    fn among(
        element: &ProcessedElement,
        drawn: &HashSet<(i32, i32)>,
        cleared: &HashSet<(i32, i32)>,
        deep: i32,
    ) -> Vec<(i32, i32)> {
        let (xs, zs) = (drawn.iter().map(|c| c.0), drawn.iter().map(|c| c.1));
        let bounds = Bbox {
            min_x: xs.clone().min().unwrap(),
            max_x: xs.max().unwrap(),
            min_z: zs.clone().min().unwrap(),
            max_z: zs.max().unwrap(),
        };
        let (drawn, cleared) = (|c| drawn.contains(&c), |c| cleared.contains(&c));
        walls_among(element, bounds, drawn, cleared, deep)
    }

    fn corners(xs: (i32, i32), zs: (i32, i32)) -> [(i32, i32); 4] {
        [(xs.0, zs.0), (xs.1, zs.0), (xs.1, zs.1), (xs.0, zs.1)]
    }

    #[test]
    fn a_neighbour_keeps_its_wall_beside_its_rooms_left_standing() {
        let drawn = drawn_square();
        let kept = |x0: i32, x1: i32| kept_of(&corners((x0, x1), (2, 18)), HOUSE, &drawn);
        assert_eq!(kept(20, 60), (2..=18).map(|z| (20, z)).collect::<Vec<_>>());
        // A column deep the room lies behind the wall and stays shut.
        assert_eq!(kept(19, 60).len(), 17 + 2 + 15);
        // One three columns deep.
        assert_eq!(kept(20, 22).len(), 17);
        assert!(kept(21, 60).is_empty(), "it does not touch");
        assert!(kept(4, 22).is_empty(), "it is drawn over");
    }

    // Closing it is the drawing's part: the app builds no wall where the neighbour had none.
    #[test]
    fn a_long_front_cut_three_columns_deep_is_left_open() {
        let drawn = drawn_square();
        for x0 in [17, 15, 10] {
            assert!(kept_of(&corners((x0, 60), (2, 18)), HOUSE, &drawn).is_empty());
        }
        // The end of a wing four columns wide, two and three deep.
        let wing = |x0: i32| kept_of(&corners((x0, 60), (6, 9)), HOUSE, &drawn).len();
        assert_eq!((wing(19), wing(18)), (8, 0));
        // Before a drawing under ten columns wide the front stays at three, not at four.
        let narrow = |deep: i32| {
            let across = (0..8).flat_map(|x| (-15..=deep).map(move |z| (x, z)));
            kept_of(&corners((-40, 60), (0, 40)), HOUSE, &across.collect()).len()
        };
        assert_eq!((narrow(3), narrow(4)), (8, 0));
    }

    #[test]
    fn a_neighbour_drawn_round_its_corner_keeps_the_corner() {
        let mut drawn = drawn_square();
        drawn.extend((20..=24).flat_map(|i| [(i, 20), (20, i)]));
        let kept = kept_of(&corners((20, 24), (20, 24)), HOUSE, &drawn);
        assert_eq!(kept.len(), 9);
        assert!(kept.contains(&(20, 20)), "its room lies across it only");
    }

    // What an element is does not matter, only what its wall or parapet still closes.
    #[test]
    fn a_wall_or_parapet_does_not_run_on_through_a_drawing() {
        const DECK: &[(&str, &str)] = &[("building:part", "yes"), ("man_made", "bridge")];
        const RAILED: &[(&str, &str)] = &[("building", "bridge")];
        let drawn = drawn_square();
        for tagged in [DECK, RAILED, HOUSE] {
            let kept = |xs, zs| kept_of(&corners(xs, zs), tagged, &drawn).len();
            assert_eq!(kept((-40, 60), (6, 12)), 0, "through it");
            assert_eq!(kept((-40, 12), (6, 12)), 0, "ending inside");
            let aslant = [(-20, -26), (46, 40), (40, 46), (-26, -20)];
            assert_eq!(kept_of(&aslant, tagged, &drawn), []);
            // A narrow one through a thin drawing.
            let thin: HashSet<(i32, i32)> =
                (0..9).flat_map(|x| (0..=20).map(move |z| (x, z))).collect();
            let narrow = corners((-40, 60), (6, 10));
            assert_eq!(kept_of(&narrow, tagged, &thin), []);
            // Beside the drawing, or reached one column deep along a side or at the end.
            assert_eq!(kept((-40, 60), (20, 34)), 21);
            assert_eq!(kept((-40, 60), (19, 34)), 2 * 21);
            assert_eq!(kept((-40, 1), (6, 12)), 2 * 7);
        }
        // Mapped as a relation of two halves.
        let half =
            |id, points: &[(i32, i32)]| (ProcessedMemberRole::Outer, open_way(id, points, &[]));
        let deck = |z0: i32, z1: i32| {
            let halves = vec![
                half(2, &[(-40, z0), (60, z0), (60, z1)]),
                half(3, &[(60, z1), (-40, z1), (-40, z0)]),
            ];
            among(&relation(1, halves, DECK), &drawn, &drawn, 1).len()
        };
        assert_eq!((deck(6, 12), deck(20, 34)), (0, 21));
    }

    // Turned with the map, the columns of a wall come and go beside its rooms.
    #[test]
    fn a_turned_wall_is_seldom_left_in_pieces() {
        // Walls in more than two pieces and in five or more, by the depth a room stays shut.
        let mut broken = HashMap::new();
        for degrees in 0..=45 {
            let (sin, cos) = f64::from(degrees).to_radians().sin_cos();
            let along = |x: i32, z: i32| {
                let (x, z) = (f64::from(x) + 0.5, f64::from(z) + 0.5);
                (x * cos + z * sin, z * cos - x * sin)
            };
            let drawn: HashSet<(i32, i32)> = (-50..=50)
                .flat_map(|x| (-50..=50).map(move |z| (x, z)))
                .filter(|&(x, z)| {
                    let (u, v) = along(x, z);
                    u.abs() <= 30.0 && (-30.0..=0.0).contains(&v)
                })
                .collect();
            let cuts = (0..9)
                .map(|half| (1, half))
                .chain((0..13).map(|half| (3, half)));
            for (shut, half) in cuts {
                let deep = f64::from(half) / 2.0;
                let turned = [(-20.0, -deep), (20.0, -deep), (20.0, 40.0), (-20.0, 40.0)]
                    .map(|(u, v): (f64, f64)| (u * cos - v * sin, u * sin + v * cos))
                    .map(|(x, z)| (x.round() as i32, z.round() as i32));
                let kept = among(&ring(1, &turned, HOUSE), &drawn, &drawn, shut);
                let kept: HashSet<_> = kept.into_iter().collect();
                let [a, b, ..] = turned;
                let front = crate::bresenham::bresenham_line(a.0, 0, a.1, b.0, 0, b.1);
                let front: Vec<bool> = front
                    .into_iter()
                    .map(|(x, _, z)| (x, z))
                    .filter(|c| drawn.contains(c))
                    .map(|c| kept.contains(&c))
                    .collect();
                let pieces = front.chunk_by(|a, b| a == b).count();
                let (some, fences) = broken.entry(shut).or_insert((0, 0));
                *some += usize::from(pieces > 2);
                *fences += usize::from(pieces >= 5);
                if (degrees, shut, half) == (10, 1, 5) {
                    let stay = front.iter().filter(|kept| **kept).count();
                    assert!(pieces <= 2 && stay >= 36, "{stay} of {}", front.len());
                }
            }
        }
        let within = |shut, most: (usize, usize)| {
            let (some, fences) = broken[&shut];
            assert!(some <= most.0 && fences <= most.1, "{shut}: {broken:?}");
        };
        // Of 414 and of 598.
        within(1, (12, 2));
        within(3, (38, 13));
    }

    #[test]
    fn a_courtyard_drawn_over_whole_keeps_the_same_walls_from_any_node() {
        let drawn = drawn_square();
        let court = [(2, 1), (19, 6), (18, 19), (1, 14)];
        let kept = |from: usize| -> HashSet<(i32, i32)> {
            let closed: Vec<(i32, i32)> = (from..=from + 4).map(|i| court[i % 4]).collect();
            let outer = corners((-30, 60), (-30, 60));
            let outer: Vec<_> = outer.iter().chain(&outer[..1]).copied().collect();
            let rings = vec![
                (ProcessedMemberRole::Outer, open_way(2, &outer, &[])),
                (ProcessedMemberRole::Inner, open_way(3, &closed, &[])),
            ];
            let kept = among(&relation(1, rings, HOUSE), &drawn, &drawn, 1);
            kept.into_iter().collect()
        };
        assert_eq!(kept(0).len(), 48);
        assert!((1..4).all(|from| kept(from) == kept(0)));
    }

    // At two blocks a metre the room a metre deep behind a wall is two columns deep.
    #[test]
    fn a_room_behind_a_kept_wall_stays_shut_as_deep_as_the_scale_makes_it() {
        let drawn = drawn_square();
        let kept = |x0: i32, deep: i32| {
            let house = ring(1, &corners((x0, 60), (2, 18)), HOUSE);
            among(&house, &drawn, &drawn, deep).len()
        };
        assert_eq!((kept(19, 1), kept(18, 1)), (2 * 17, 0));
        assert_eq!((kept(19, 2), kept(18, 2), kept(17, 2)), (2 * 17, 3 * 17, 0));
        assert_eq!((kept(17, 3), kept(16, 3)), (4 * 17, 0));
    }

    #[test]
    fn a_wall_goes_where_another_drawing_clears_the_room_behind_it() {
        let house = ring(1, &corners((20, 60), (2, 18)), HOUSE);
        let drawn = drawn_square();
        let mut cleared = drawn.clone();
        cleared.extend((21..=24).flat_map(|x| (0..=20).map(move |z| (x, z))));
        assert_eq!(among(&house, &drawn, &drawn, 1).len(), 17);
        assert!(among(&house, &drawn, &cleared, 1).is_empty());
    }

    #[test]
    fn a_line_the_area_cuts_keeps_its_nodes_as_mapped() {
        let whole = open_way(1, &[(0, 0), (90, 0), (90, 9), (0, 0)], &[]);
        let mut cut = open_way(1, &[(0, 0), (40, 0)], &[]);
        assert_eq!(line_of(&ProcessedElement::Way(cut.clone())).len(), 2);
        cut.tags.extend([line_tag(&whole.nodes)]);
        let line = line_of(&ProcessedElement::Way(cut));
        assert_eq!(line, [(0, 0), (90, 0), (90, 9)]);
    }

    #[test]
    fn a_replaced_buildings_ground_leaves_its_courtyard_out() {
        let square = |id, a, b| open_way(id, &[(a, a), (b, a), (b, b), (a, b), (a, a)], &[]);
        let ways = vec![
            (ProcessedMemberRole::Outer, square(1, 0, 100)),
            (ProcessedMemberRole::Inner, square(2, 40, 60)),
        ];
        let court = relation(3, ways, HOUSE);
        let wing = ring(4, &[(200, 0), (220, 0), (220, 20)], PART);
        let grounds = Grounds::of(&[&court, &wing]);
        assert!(grounds.holds((20, 50)) && grounds.holds((215, 5)));
        assert!(!grounds.holds((50, 50)) && !grounds.holds((150, 5)));
        assert!(!Grounds::of(&[]).holds((0, 0)));
    }

    #[test]
    fn the_area_decides_against_the_anchor_both_ways() {
        let ground = Area::of(&[TURNED.map(|(x, z)| [x.into(), z.into()]).to_vec()], &[]).unwrap();
        let others = around_turned();
        let anchor_on = |id: u64| {
            let e = others.iter().find(|e| e.id() == id).unwrap();
            let (x, z) = element_anchor(e).unwrap();
            ground.holds(f64::from(x) + 0.5, z)
        };
        assert!(!anchor_on(3) && anchor_on(8));
        let found = hidden(&ring(1, &TURNED, HOUSE), &others);
        assert!(found.contains(&3) && !found.contains(&8), "{found:?}");
    }

    #[test]
    fn a_huge_outline_costs_a_building_no_more_than_a_plain_one() {
        let point = |i: i32| {
            let (r, a) = (4000.0 + f64::from(i % 2) * 40.0, f64::from(i) / 10_000.0);
            let (sin, cos) = (a * std::f64::consts::TAU).sin_cos();
            ((r * cos) as i32, (r * sin) as i32)
        };
        let island: Vec<_> = (0..10_000).map(point).collect();
        let landmark = ring(1, &island, HOUSE);
        let house = |i: i32| {
            let (x, z) = (i % 100 * 80 - 4000, i / 100 * 160 - 4000);
            let corners = [(x, z), (x + 20, z), (x + 20, z + 20), (x, z + 20)];
            ring(i as u64 + 2, &corners, HOUSE)
        };
        let houses: Vec<_> = (0..5000).map(house).collect();
        let footprint = [Footprint::of(&landmark, Bbox::of(&landmark).unwrap())];
        STEPS.with(|s| s.set(0));
        let found = hidden_under(&houses, &footprint, |_| false).len();
        let steps = STEPS.with(Cell::get);
        assert!((3000..4500).contains(&found), "{found}");
        assert!(steps < 5000 * 200, "{steps} steps");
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
        assert_eq!(hidden(&open, &others), [2, 3, 4, 5, 6, 7, 8]);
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
                cut.tags.extend(outline_tag(vec![whole.nodes], Vec::new()));
            }
            ProcessedElement::Way(cut)
        };
        let mut others = around_turned();
        others.push(as_mapped(
            &[(-20, 25), (43, 25), (43, 32), (-20, 32)],
            18,
            HOUSE,
            true,
        ));
        others.push(as_mapped(
            &[(45, 45), (55, 45), (55, 55), (45, 55)],
            19,
            HOUSE,
            true,
        ));
        let known = as_mapped(&TURNED, 1, HOUSE, true);
        assert_eq!(hidden(&known, &others), [2, 3, 4, 19]);
        // Bounds alone hide as they did.
        let bounds = as_mapped(&TURNED, 1, HOUSE, false);
        assert_eq!(hidden(&bounds, &others), [2, 3, 4, 5, 6, 7, 8, 18, 19]);
    }
}
