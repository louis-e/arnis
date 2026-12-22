//! A piece's view of what its entries replace: the job's single run's, the same in every piece.

use super::list::Entries;
use crate::args::Args;
use crate::clipping::clip_way_to_bbox;
use crate::coordinate_system::cartesian::{XZBBox, XZPoint};
use crate::osm_parser::{
    keeps_members_whole, way_touches_rect, ProcessedElement, ProcessedMember, ProcessedWay,
};
use std::collections::HashSet;
use std::sync::Arc;

type ElementKey = (&'static str, u64);

/// Past its own blocks (32) for trees kept off them; a piece this far still has their ground.
pub(super) const ENTRY_REACH: i32 = 64;
/// Within it a piece can write an entry's blocks, so only there it decides the entry for its job.
pub(super) const ENTRY_BLOCKS: i32 = crate::one_world::PIECE_HALO_BLOCKS;
const _: () = assert!(
    ENTRY_BLOCKS >= crate::landmarks::FAR_FROM_BUILDING
        && ENTRY_BLOCKS >= super::relief::REACH
        && ENTRY_REACH >= ENTRY_BLOCKS
);

/// Whether the list replaces an element, in a piece of a job whose coordinator held the list.
pub fn listed_in_piece() -> Option<impl Fn(&str, u64) -> bool> {
    let list = piece_list()?;
    Some(move |kind: &str, id: u64| list.entry_for(kind, id).is_some())
}

#[cfg(not(test))]
fn piece_list() -> Option<Arc<Entries>> {
    let held = std::env::var_os(super::HELD_ENV).filter(|v| !v.is_empty());
    held.map(|_| super::list::snapshot())
}

/// The parser's elements as the map data holds them, kept for this run's entries.
type Kept = (u64, Option<Vec<ProcessedElement>>);

#[cfg(not(test))]
fn with_kept<R>(f: impl FnOnce(&mut Kept) -> R) -> R {
    static KEPT: std::sync::Mutex<Kept> = std::sync::Mutex::new((0, None));
    f(&mut KEPT.lock().unwrap_or_else(|e| e.into_inner()))
}

#[cfg(not(test))]
fn current_run() -> u64 {
    crate::net::run_number()
}

#[cfg(test)]
thread_local! {
    static TEST_LIST: std::cell::RefCell<Option<Arc<Entries>>> =
        const { std::cell::RefCell::new(None) };
    static TEST_KEPT: std::cell::RefCell<Kept> = const { std::cell::RefCell::new((0, None)) };
}

#[cfg(test)]
fn piece_list() -> Option<Arc<Entries>> {
    TEST_LIST.with(|l| l.borrow().clone())
}

#[cfg(test)]
pub(super) fn set_piece_list(list: Option<Entries>) {
    TEST_LIST.with(|l| *l.borrow_mut() = list.map(Arc::new));
}

#[cfg(test)]
fn with_kept<R>(f: impl FnOnce(&mut Kept) -> R) -> R {
    TEST_KEPT.with(|k| f(&mut k.borrow_mut()))
}

#[cfg(test)]
fn current_run() -> u64 {
    0
}

pub fn keep(elements: Vec<ProcessedElement>) {
    with_kept(|kept| *kept = (current_run(), Some(elements)));
}

pub(super) fn take() -> Option<Vec<ProcessedElement>> {
    with_kept(|kept| match kept.0 == current_run() {
        true => kept.1.take(),
        false => None,
    })
}

/// A piece's replaced elements as its job's single run parses them.
pub(super) struct Job {
    /// Those the single run keeps, in the map data's order.
    pub views: Vec<ProcessedElement>,
    /// Every element the piece's map data held uncut, kept or not.
    pub held: HashSet<ElementKey>,
    /// The single run's clip box.
    pub clip: XZBBox,
    /// The piece's own rect, which it writes.
    pub own: XZBBox,
}

impl Job {
    /// The single run's view of `kept`, in a piece of a job.
    pub fn of(kept: Vec<ProcessedElement>, args: &Args) -> Option<Job> {
        let unit = args.one_world_run.as_ref()?.unit.as_ref()?;
        let rect = |[x0, z0, x1, z1]: [i32; 4]| XZBBox::rect_from_min_max(x0, z0, x1, z1).ok();
        let job = rect(unit.job)?;
        let clip = crate::projection::ProjectionSpec::from_args(args).clip_bbox(&job);
        Some(Job {
            own: rect(unit.rect)?,
            ..Job::within(kept, &job, clip)
        })
    }

    /// `kept` clipped to `clip` and left out where it misses `rect`, as the parser does it.
    pub fn within(kept: Vec<ProcessedElement>, rect: &XZBBox, clip: XZBBox) -> Job {
        let held = kept.iter().map(|e| (e.kind(), e.id())).collect();
        let views = kept
            .into_iter()
            .filter_map(|e| view(e, rect, &clip))
            .collect();
        Job {
            views,
            held,
            clip,
            own: rect.clone(),
        }
    }

    /// Whether an entry on `replaced` lies within `blocks` of the piece's own rect.
    pub fn near(&self, replaced: &[&ProcessedElement], blocks: i32) -> bool {
        let mut points = replaced.iter().flat_map(|e| match e {
            ProcessedElement::Node(n) => vec![(n.x, n.z)],
            ProcessedElement::Way(w) => w.nodes.iter().map(|n| (n.x, n.z)).collect(),
            ProcessedElement::Relation(r) => {
                let nodes = r.members.iter().flat_map(|m| m.way.nodes.iter());
                nodes.map(|n| (n.x, n.z)).collect()
            }
        });
        let Some((x, z)) = points.next() else {
            return false;
        };
        let (x0, x1, z0, z1) = points.fold((x, x, z, z), |b, (x, z)| {
            (b.0.min(x), b.1.max(x), b.2.min(z), b.3.max(z))
        });
        let (h, own) = (blocks, &self.own);
        x1 + h >= own.min_x()
            && x0 - h <= own.max_x()
            && z1 + h >= own.min_z()
            && z0 - h <= own.max_z()
    }
}

fn view(e: ProcessedElement, rect: &XZBBox, clip: &XZBBox) -> Option<ProcessedElement> {
    match e {
        ProcessedElement::Node(n) => rect
            .contains(&XZPoint::new(n.x, n.z))
            .then_some(ProcessedElement::Node(n)),
        ProcessedElement::Way(w) => {
            let nodes = clip_way_to_bbox(&w.nodes, clip);
            let kept = !nodes.is_empty() && way_touches_rect(&nodes, rect);
            kept.then_some(ProcessedElement::Way(ProcessedWay { nodes, ..w }))
        }
        ProcessedElement::Relation(mut r) => {
            if !keeps_members_whole(&r.tags) {
                let clipped = |m: ProcessedMember| {
                    let nodes = clip_way_to_bbox(&m.way.nodes, clip);
                    (!nodes.is_empty()).then(|| ProcessedMember {
                        role: m.role,
                        way: Arc::new(ProcessedWay {
                            id: m.way.id,
                            tags: m.way.tags.clone(),
                            nodes,
                        }),
                    })
                };
                r.members = r.members.into_iter().filter_map(clipped).collect();
            }
            (!r.members.is_empty()).then_some(ProcessedElement::Relation(r))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::coordinate_system::geographic::LLBBox;
    use crate::osm_parser::{parse_osm_data, OsmData, ProcessedMemberRole, ProcessedNode};
    use crate::projection::{ProjectionKind, ProjectionSpec};

    fn way_of(elements: &[ProcessedElement], id: u64) -> Option<&ProcessedWay> {
        elements.iter().find_map(|e| match e {
            ProcessedElement::Way(w) if w.id == id => Some(w),
            _ => None,
        })
    }

    #[test]
    fn a_piece_keeps_what_its_entries_replace_uncut_and_a_single_run_keeps_nothing() {
        // Way 1 runs 300 m east out of the area, way 2 lies 60 m north of it, way 3 is no entry's.
        let raw = r#"{"elements": [
            {"type": "node", "id": 11, "lat": 48.0000, "lon": 10.9990},
            {"type": "node", "id": 12, "lat": 48.0000, "lon": 11.0050},
            {"type": "node", "id": 13, "lat": 48.0001, "lon": 11.0050},
            {"type": "node", "id": 14, "lat": 48.0001, "lon": 10.9990},
            {"type": "way", "id": 1, "nodes": [11, 12, 13, 14, 11], "tags": {"building": "yes"}},
            {"type": "node", "id": 21, "lat": 48.0015, "lon": 10.9995},
            {"type": "node", "id": 22, "lat": 48.0015, "lon": 10.9997},
            {"type": "node", "id": 23, "lat": 48.0016, "lon": 10.9997},
            {"type": "way", "id": 2, "nodes": [21, 22, 23, 21], "tags": {"building": "yes"}},
            {"type": "node", "id": 31, "lat": 48.0000, "lon": 10.9992},
            {"type": "node", "id": 32, "lat": 48.0000, "lon": 11.0040},
            {"type": "node", "id": 33, "lat": 48.00005, "lon": 11.0040},
            {"type": "way", "id": 3, "nodes": [31, 32, 33, 31], "tags": {"building": "yes"}}
        ]}"#;
        let list = r#"{"format": 1, "as_of": "2027-01-14T00:00:00Z", "entries": [{"id": "Q1",
            "level": 1, "replaces": [{"type": "way", "id": 1}, {"type": "way", "id": 2}],
            "anchor": {"lat": 48.00005, "lon": 10.9995}, "values": [{"osm": "way/1", "levels": 3}]}]}"#;
        let list = Entries::read(list, "https://example.org/");
        assert!(list.notes.is_empty(), "{:?}", list.notes);
        let spec = ProjectionSpec {
            kind: ProjectionKind::WebMercator,
            origin: Some((48.0, 11.0)),
            scale: 1.0,
            clip_pad: crate::one_world::CLIP_PAD_BLOCKS,
            model_footprints: true,
        };
        let bbox = LLBBox::new(47.9995, 10.9985, 48.0005, 11.0).unwrap();
        let data = || serde_json::from_str::<OsmData>(raw).unwrap();
        set_piece_list(Some(list));
        let (elements, ..) = parse_osm_data(data(), bbox, false, &spec);
        set_piece_list(None);
        let kept = take().expect("kept in a piece");
        let keys: Vec<u64> = kept.iter().map(|e| e.id()).collect();
        assert_eq!(keys, [1, 2]);
        let cut = way_of(&elements, 1).unwrap();
        let uncut = way_of(&kept, 1).unwrap();
        assert_eq!(uncut.nodes.len(), 5);
        let east = |w: &ProcessedWay| w.nodes.iter().map(|n| n.x).max().unwrap();
        assert!(
            east(uncut) > east(cut) + 100,
            "the area cuts it, the kept one is whole"
        );
        assert!(way_of(&elements, 2).is_none() && way_of(&kept, 2).is_some());
        assert!(way_of(&elements, 3).is_some());
        // A run that is no piece keeps nothing, as before.
        parse_osm_data(data(), bbox, false, &spec);
        assert!(take().is_none());
    }

    #[test]
    fn a_piece_knows_every_node_of_a_railing_it_cuts() {
        use crate::models_3d::footprint::line_of;
        let raw = r#"{"elements": [
            {"type": "node", "id": 11, "lat": 48.0000, "lon": 10.9990},
            {"type": "node", "id": 12, "lat": 48.0000, "lon": 11.0050},
            {"type": "way", "id": 1, "nodes": [11, 12],
                "tags": {"barrier": "fence", "min_height": "20"}}
        ]}"#;
        let bbox = LLBBox::new(47.9995, 10.9985, 48.0005, 11.0).unwrap();
        let ends = |model_footprints: bool| {
            let spec = ProjectionSpec {
                kind: ProjectionKind::WebMercator,
                origin: Some((48.0, 11.0)),
                scale: 1.0,
                clip_pad: crate::one_world::CLIP_PAD_BLOCKS,
                model_footprints,
            };
            let data = serde_json::from_str::<OsmData>(raw).unwrap();
            let (elements, ..) = parse_osm_data(data, bbox, false, &spec);
            let east = line_of(&elements[0]).iter().map(|p| p.0).max().unwrap();
            east - way_of(&elements, 1).unwrap().nodes.last().unwrap().x
        };
        assert!(ends(true) > 100);
        assert_eq!(ends(false), 0);
    }

    fn node(id: u64, x: i32, z: i32) -> ProcessedNode {
        ProcessedNode {
            id,
            tags: Default::default(),
            x,
            z,
        }
    }

    fn square(id: u64, x0: i32, x1: i32) -> ProcessedWay {
        let corners = [(x0, 0), (x1, 0), (x1, 10), (x0, 10), (x0, 0)];
        let nodes = corners.iter().enumerate();
        ProcessedWay {
            id,
            tags: Default::default(),
            nodes: nodes
                .map(|(i, &(x, z))| node(id * 10 + i as u64, x, z))
                .collect(),
        }
    }

    #[test]
    fn the_single_runs_view_clips_to_its_box_and_leaves_out_what_misses_its_rect() {
        let rect = XZBBox::rect_from_min_max(0, -100, 200, 100).unwrap();
        let clip = XZBBox::rect_from_min_max(-128, -228, 328, 228).unwrap();
        let relation = |id: u64, kind: &str| {
            let tags = [("type", kind), ("building", "yes")];
            ProcessedElement::Relation(crate::osm_parser::ProcessedRelation {
                id,
                tags: tags
                    .iter()
                    .map(|(k, v)| (k.to_string(), v.to_string()))
                    .collect(),
                members: vec![ProcessedMember {
                    role: ProcessedMemberRole::Outer,
                    way: Arc::new(square(id, 150, 500)),
                }],
            })
        };
        let kept = vec![
            ProcessedElement::Node(node(1, 300, 0)),
            ProcessedElement::Way(square(2, 150, 500)),
            ProcessedElement::Way(square(3, 250, 300)),
            relation(4, "multipolygon"),
            relation(5, "building"),
        ];
        let job = Job::within(kept, &rect, clip);
        assert_eq!(job.held.len(), 5);
        let east = |e: &ProcessedElement| match e {
            ProcessedElement::Way(w) => w.nodes.iter().map(|n| n.x).max(),
            ProcessedElement::Relation(r) => r.members[0].way.nodes.iter().map(|n| n.x).max(),
            ProcessedElement::Node(_) => None,
        };
        let seen: Vec<(u64, Option<i32>)> = job.views.iter().map(|e| (e.id(), east(e))).collect();
        // The node and the way that miss the rect are left out; a multipolygon keeps its rings.
        assert_eq!(seen, [(2, Some(328)), (4, Some(500)), (5, Some(328))]);
    }
}
