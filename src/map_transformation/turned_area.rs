//! A turned world built from the selection turned on the map, so the world itself stays a rectangle.

use crate::args::Args;
use crate::coordinate_system::cartesian::{XZBBox, XZBBoxRect, XZPoint, XZPolygon};
use crate::coordinate_system::geographic::{LLBBox, LLPoint};
use crate::osm_parser::ProcessedElement;
use crate::projection::ProjectionSpec;

/// Blocks of data kept around the turned rectangle, so its edge columns sample inside the data.
const MARGIN_BLOCKS: f64 = 3.0;

#[derive(Debug, Clone, PartialEq)]
pub struct TurnedArea {
    /// Clockwise degrees, as `--rotation`.
    pub angle: f64,
    /// The world's size in blocks along x and z.
    pub size: (i32, i32),
    /// What the run fetches and parses in place of the selection.
    pub data_bbox: LLBBox,
    /// The turned rectangle on the map as (lat, lng), from the corner that becomes the world's north-west.
    pub corners: [(f64, f64); 4],
}

impl TurnedArea {
    /// The turned area of a run: a plain selection with a turn, outside One World. Err says
    /// why a turned run builds its selection turned as it is instead, edges and all.
    pub fn for_run(args: &Args, selection: &LLBBox) -> Result<Option<Self>, String> {
        if args.rotation.abs() < f64::EPSILON
            || args.shapes.is_some()
            || args.one_world_run.is_some()
            || args.one_world
        {
            return Ok(None);
        }
        if args.file.is_some() {
            return Err("a local file holds only its own area".to_string());
        }
        let spec = ProjectionSpec::from_args(args);
        let area = Self::new(selection, args.rotation.clamp(-90.0, 90.0), &spec)?;
        // The archive's limit, which Overpass turns away too, only after a long wait.
        if !args.skip_osm() && args.osm_pbf.is_none() {
            crate::osm_tiles::check_size(&area.data_bbox, args.scale)
                .map_err(|e| format!("the turned area is too large to download ({e})"))?;
        }
        if args.offline || crate::net::offline() {
            let root = crate::elevation::cache::user_cache_dir().unwrap_or_default();
            if !crate::data_plan::on_disk(&root, args, area.data_bbox) {
                return Err("the run is offline and the turned area is not all cached".to_string());
            }
        }
        Ok(Some(area))
    }

    /// `for_run`, saying on the console why a turned run keeps its selection's own edges.
    pub fn for_run_noted(args: &Args, selection: &LLBBox) -> Option<Self> {
        Self::for_run(args, selection).unwrap_or_else(|e| {
            println!("Note: the world is turned with its selection's own edges, as {e}.");
            None
        })
    }

    /// Thins the downloaded map to what reaches the turned rectangle, before the parse.
    pub fn keep_near(&self, data: &mut crate::osm_parser::OsmData) {
        // Lng scaled by the cosine of the latitude, so the rectangle keeps its right angles.
        let lat0 = self.corners.iter().map(|c| c.0).sum::<f64>() / 4.0;
        let k = lat0.to_radians().cos().max(1e-6);
        let quad = self.corners.map(|(lat, lng)| (lng * k, lat));
        // About 20 metres to spare, far more than the projections differ by.
        let pad = 20.0 / 111_195.0;
        let meets = |e: [f64; 4]| {
            let (x0, y0, x1, y1) = (e[1] * k - pad, e[0] - pad, e[3] * k + pad, e[2] + pad);
            let qx = quad.iter().map(|q| q.0);
            let qy = quad.iter().map(|q| q.1);
            if qx.clone().fold(f64::MIN, f64::max) < x0
                || qx.fold(f64::MAX, f64::min) > x1
                || qy.clone().fold(f64::MIN, f64::max) < y0
                || qy.fold(f64::MAX, f64::min) > y1
            {
                return false;
            }
            // The rectangle's own two axes.
            (0..2).all(|i| {
                let (a, b) = (quad[i], quad[i + 1]);
                let (nx, ny) = (b.1 - a.1, a.0 - b.0);
                let project = |x: f64, y: f64| nx * x + ny * y;
                let q = quad.map(|p| project(p.0, p.1));
                let r = [(x0, y0), (x1, y0), (x1, y1), (x0, y1)].map(|p| project(p.0, p.1));
                let max = |v: [f64; 4]| v.into_iter().fold(f64::MIN, f64::max);
                let min = |v: [f64; 4]| v.into_iter().fold(f64::MAX, f64::min);
                max(q) >= min(r) && max(r) >= min(q)
            })
        };
        data.retain_near(meets, |lat, lng| meets([lat, lng, lat, lng]));
    }

    /// `selection` turned by `angle` about its centre, its sides along the world's axes once the world is turned.
    pub fn new(selection: &LLBBox, angle: f64, spec: &ProjectionSpec) -> Result<Self, String> {
        let (transformer, frame) = spec.transformer(selection)?;
        let (w, h) = (
            frame.max_x() - frame.min_x() + 1,
            frame.max_z() - frame.min_z() + 1,
        );
        if w < 2 || h < 2 {
            return Err("the selection is too small to turn".to_string());
        }
        // Past 45 degrees the sides swap, so the turned rectangle stays on the selection.
        let size = if angle.abs() > 45.0 { (h, w) } else { (w, h) };
        let (lo, hi) = (selection.min(), selection.max());
        let centre = LLPoint::new((lo.lat() + hi.lat()) / 2.0, (lo.lng() + hi.lng()) / 2.0)?;
        let (cx, cz) = transformer.transform_point_f64(centre);
        let (s, c) = angle.to_radians().sin_cos();
        let (hw, hh) = (f64::from(size.0) / 2.0, f64::from(size.1) / 2.0);
        // The inverse of the world's turn, which runs `rotate_point` at minus the angle.
        let back = |dx: f64, dz: f64| (cx + dx * c + dz * s, cz - dx * s + dz * c);
        let corners = [(-hw, -hh), (hw, -hh), (hw, hh), (-hw, hh)].map(|(dx, dz)| {
            let (x, z) = back(dx, dz);
            transformer.untransform_point_f64(x, z)
        });
        let reach_x = hw * c.abs() + hh * s.abs() + MARGIN_BLOCKS;
        let reach_z = hw * s.abs() + hh * c.abs() + MARGIN_BLOCKS;
        let (north, west) = transformer.untransform_point_f64(cx - reach_x, cz - reach_z);
        let (south, east) = transformer.untransform_point_f64(cx + reach_x, cz + reach_z);
        let data_bbox = LLBBox::new(south, west, north, east)
            .map_err(|_| "the turned area would reach past the edge of the map".to_string())?;
        Ok(Self {
            angle,
            size,
            data_bbox,
            corners,
        })
    }

    /// The world's rectangle after the turn: its size about the centre of `frame`, the parsed data's frame.
    pub fn world_rect(&self, frame: &XZBBox) -> Result<XZBBoxRect, String> {
        let start = |lo: i32, hi: i32, n: i32| {
            ((f64::from(lo) + f64::from(hi) - f64::from(n - 1)) / 2.0).round() as i32
        };
        let x = start(frame.min_x(), frame.max_x(), self.size.0);
        let z = start(frame.min_z(), frame.max_z(), self.size.1);
        XZBBoxRect::new(
            XZPoint::new(x, z),
            XZPoint::new(x + self.size.0 - 1, z + self.size.1 - 1),
        )
    }

    /// `frame` cut to the turned rectangle, the outline the world's turn lays onto `world_rect`.
    pub fn outline(&self, frame: XZBBox) -> Result<XZBBox, String> {
        let r = self.world_rect(&frame)?;
        let cx = f64::from(frame.min_x() + frame.max_x()) / 2.0;
        let cz = f64::from(frame.min_z() + frame.max_z()) / 2.0;
        let (s, c) = self.angle.to_radians().sin_cos();
        // About block centres, as `rotate_world` turns an outline.
        let back = |(x, z): (f64, f64)| {
            let (dx, dz) = (x - 0.5 - cx, z - 0.5 - cz);
            (cx + dx * c + dz * s + 0.5, cz - dx * s + dz * c + 0.5)
        };
        let (x0, z0) = (f64::from(r.min().x), f64::from(r.min().z));
        let (x1, z1) = (f64::from(r.max().x) + 1.0, f64::from(r.max().z) + 1.0);
        let ring: Vec<(f64, f64)> = [(x0, z0), (x1, z0), (x1, z1), (x0, z1), (x0, z0)]
            .into_iter()
            .map(back)
            .collect();
        let polygon: XZPolygon = vec![ring];
        frame.with_outline(vec![polygon])
    }

    /// Drops what lies wholly outside `area`, as the parser drops what lies outside a selection.
    pub fn keep_inside(elements: &mut Vec<ProcessedElement>, area: &XZBBox) {
        let touches = |nodes: &mut dyn Iterator<Item = (i32, i32)>| {
            let mut extent: Option<(i32, i32, i32, i32)> = None;
            for (x, z) in nodes {
                extent = Some(match extent {
                    None => (x, z, x, z),
                    Some((a, b, c, d)) => (a.min(x), b.min(z), c.max(x), d.max(z)),
                });
            }
            extent.is_some_and(|(a, b, c, d)| area.touches_rect(a, b, c, d))
        };
        elements.retain(|e| match e {
            ProcessedElement::Node(n) => touches(&mut std::iter::once((n.x, n.z))),
            ProcessedElement::Way(w) => touches(&mut w.nodes.iter().map(|n| (n.x, n.z))),
            ProcessedElement::Relation(r) => touches(
                &mut r
                    .members
                    .iter()
                    .flat_map(|m| m.way.nodes.iter().map(|n| (n.x, n.z))),
            ),
        });
    }
}

/// Cuts what the turn carried past the world's edge, as the parser cuts at a selection's edge.
pub fn clip_to_world(elements: &mut Vec<ProcessedElement>, world: &XZBBox) {
    use crate::clipping::{clip_way_to_bbox, mark_cut_ends};
    use crate::element_processing::pistes;
    let inside =
        |nodes: &[crate::osm_parser::ProcessedNode]| nodes.iter().all(|n| world.contains(&n.xz()));
    elements.retain_mut(|e| match e {
        ProcessedElement::Node(n) => world.contains(&n.xz()),
        ProcessedElement::Way(w) => {
            if !inside(&w.nodes) {
                // A lift the edge cuts must not end in a station at the cut.
                let lift_ends = match (w.nodes.first(), w.nodes.last()) {
                    (Some(a), Some(b)) if a.id != b.id && w.tags.contains_key("aerialway") => {
                        Some([(a.x, a.z), (b.x, b.z)])
                    }
                    _ => None,
                };
                match pistes::recut_line(&w.tags, &w.nodes, world) {
                    Some((kept, along)) => {
                        w.nodes = kept;
                        w.tags.extend(along);
                    }
                    None => w.nodes = clip_way_to_bbox(&w.nodes, world),
                }
                if let Some(ends) = lift_ends {
                    mark_cut_ends(&mut w.nodes, ends, w.id);
                }
            }
            !w.nodes.is_empty()
        }
        // Rings are joined from whole members first, and clipped to the world after.
        ProcessedElement::Relation(r) if crate::osm_parser::keeps_members_whole(&r.tags) => true,
        ProcessedElement::Relation(r) => {
            r.members.retain_mut(|m| {
                if !inside(&m.way.nodes) {
                    let nodes = clip_way_to_bbox(&m.way.nodes, world);
                    std::sync::Arc::make_mut(&mut m.way).nodes = nodes;
                }
                !m.way.nodes.is_empty()
            });
            !r.members.is_empty()
        }
    });
}

/// Where the player starts in a turned world: `spot` kept inside it, else near its north-west corner.
pub fn spawn_in(world: &XZBBoxRect, spot: Option<(i32, i32)>) -> (i32, i32) {
    let (min, max) = (world.min(), world.max());
    let (x, z) = spot.unwrap_or((min.x + 4, min.z + 4));
    (x.clamp(min.x, max.x), z.clamp(min.z, max.z))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::coordinate_system::transformation::geo_distance;
    use crate::ground::Ground;
    use crate::map_transformation::rotate::{rotate_world_onto, rotate_xz_point};
    use crate::osm_parser::{ProcessedNode, ProcessedWay};
    use std::collections::HashMap;

    // About 600 by 400 metres in the East Village.
    fn selection() -> LLBBox {
        LLBBox::new(40.7245, -73.9900, 40.7281, -73.9829).unwrap()
    }

    fn spec() -> ProjectionSpec {
        ProjectionSpec::local(1.0)
    }

    fn metres(a: (f64, f64), b: (f64, f64)) -> f64 {
        let (dz, dx) = geo_distance(
            LLPoint::new(a.0.min(b.0), a.1.min(b.1)).unwrap(),
            LLPoint::new(a.0.max(b.0), a.1.max(b.1)).unwrap(),
        );
        dx.hypot(dz)
    }

    #[test]
    fn the_turned_rectangle_keeps_the_selections_centre_and_size() {
        let sel = selection();
        let area = TurnedArea::new(&sel, -28.9, &spec()).unwrap();
        let (_, frame) = spec().transformer(&sel).unwrap();
        assert_eq!(
            area.size,
            (
                frame.max_x() - frame.min_x() + 1,
                frame.max_z() - frame.min_z() + 1
            )
        );
        let lat = area.corners.iter().map(|c| c.0).sum::<f64>() / 4.0;
        let lng = area.corners.iter().map(|c| c.1).sum::<f64>() / 4.0;
        assert!((lat - (sel.min().lat() + sel.max().lat()) / 2.0).abs() < 1e-9);
        assert!((lng - (sel.min().lng() + sel.max().lng()) / 2.0).abs() < 1e-9);
        let [nw, ne, se, _] = area.corners;
        assert!(
            (metres(nw, ne) - f64::from(area.size.0)).abs() < 3.0,
            "{}",
            metres(nw, ne)
        );
        assert!(
            (metres(ne, se) - f64::from(area.size.1)).abs() < 3.0,
            "{}",
            metres(ne, se)
        );
    }

    #[test]
    fn a_turn_to_the_left_lays_the_rectangle_clockwise_on_the_map() {
        // Manhattan's grid runs clockwise of north, so the world turns the other way.
        let area = TurnedArea::new(&selection(), -28.9, &spec()).unwrap();
        let [nw, ne, ..] = area.corners;
        // The top edge drops to the east: the rectangle is turned clockwise.
        assert!(ne.0 < nw.0, "{nw:?} {ne:?}");
        let bearing = (nw.0 - ne.0).atan2((ne.1 - nw.1) * nw.0.to_radians().cos());
        assert!(
            (bearing.to_degrees() - 28.9).abs() < 0.5,
            "{}",
            bearing.to_degrees()
        );
    }

    #[test]
    fn the_data_covers_the_turned_rectangle() {
        for angle in [-28.9, 33.2, 45.0, -60.0, 90.0] {
            let sel = selection();
            let area = TurnedArea::new(&sel, angle, &spec()).unwrap();
            let d = area.data_bbox;
            for (lat, lng) in area.corners {
                let p = LLPoint::new(lat, lng).unwrap();
                assert!(d.contains(&p), "{angle}: {p:?} outside {d:?}");
                // A couple of blocks to spare on every side.
                let to_edge = [
                    lat - d.min().lat(),
                    d.max().lat() - lat,
                    lng - d.min().lng(),
                    d.max().lng() - lng,
                ];
                assert!(to_edge.iter().all(|&e| e > 1.5e-5), "{angle}: {to_edge:?}");
            }
        }
    }

    #[test]
    fn past_a_half_turn_the_sides_swap() {
        let sel = selection();
        let straight = TurnedArea::new(&sel, 10.0, &spec()).unwrap();
        let quarter = TurnedArea::new(&sel, 90.0, &spec()).unwrap();
        assert_eq!(quarter.size, (straight.size.1, straight.size.0));
        // A quarter turn of the swapped rectangle lies on the selection itself.
        let d = quarter.data_bbox;
        assert!((d.min().lat() - sel.min().lat()).abs() < 1e-4);
        assert!((d.max().lng() - sel.max().lng()).abs() < 1e-4);
    }

    /// The parsed data's frame, the turned outline in it and the world after the turn.
    fn turned_world(angle: f64) -> (TurnedArea, XZBBox, XZBBox, Ground) {
        let area = TurnedArea::new(&selection(), angle, &spec()).unwrap();
        let (_, frame) = spec().transformer(&area.data_bbox).unwrap();
        let pre = area.outline(frame).unwrap();
        let mut xzbbox = pre.clone();
        let mut ground = Ground::new_flat(-62);
        let onto = area.world_rect(&pre).unwrap();
        rotate_world_onto(angle, &mut Vec::new(), &mut xzbbox, &mut ground, Some(onto)).unwrap();
        (area, pre, xzbbox, ground)
    }

    #[test]
    fn the_turned_world_has_four_straight_edges() {
        for angle in [-28.9, 33.2, 7.5, -45.0, 72.0] {
            let (area, pre, world, ground) = turned_world(angle);
            let rect = area.world_rect(&pre).unwrap();
            assert_eq!(world.bounding_rect(), rect, "{angle}");
            assert_eq!(
                (rect.total_blocks_x() as i32, rect.total_blocks_z() as i32),
                area.size
            );
            // Every column of the rectangle is in the world, with ground under it.
            let shape = world.outline().unwrap();
            assert_eq!(shape.covered_columns(), rect.total_blocks(), "{angle}");
            for (x, z) in [
                (rect.min().x, rect.min().z),
                (rect.max().x, rect.min().z),
                (rect.min().x, rect.max().z),
                (rect.max().x, rect.max().z),
            ] {
                assert!(world.contains(&XZPoint::new(x, z)), "{angle}: ({x}, {z})");
                assert!(ground.is_in_rotated_bounds(x, z), "{angle}: ({x}, {z})");
            }
            // The world turns about the selection's centre.
            let (cx, cz) = (
                (rect.min().x + rect.max().x) / 2,
                (rect.min().z + rect.max().z) / 2,
            );
            assert!((cx - (pre.min_x() + pre.max_x()) / 2).abs() <= 1);
            assert!((cz - (pre.min_z() + pre.max_z()) / 2).abs() <= 1);
        }
    }

    #[test]
    fn the_outline_turns_onto_the_world() {
        let (area, pre, world, _) = turned_world(-28.9);
        // Nodes inside the turned rectangle land in the world; its corners outside do not.
        let mut inside = 0;
        for x in (pre.min_x()..=pre.max_x()).step_by(7) {
            for z in (pre.min_z()..=pre.max_z()).step_by(7) {
                let (rx, rz) = rotate_xz_point(x, z, area.angle, &pre);
                if pre.covers_rect(x - 1, z - 1, x + 1, z + 1) {
                    inside += 1;
                    assert!(world.contains(&XZPoint::new(rx, rz)), "({x}, {z})");
                }
            }
        }
        assert!(inside > 1000);
        let corner = XZPoint::new(pre.min_x(), pre.min_z());
        assert!(!pre.contains(&corner));
    }

    fn way(id: u64, points: &[(i32, i32)]) -> ProcessedElement {
        ProcessedElement::Way(ProcessedWay {
            id,
            nodes: points
                .iter()
                .map(|&(x, z)| ProcessedNode {
                    id,
                    tags: Default::default(),
                    x,
                    z,
                })
                .collect(),
            tags: HashMap::new(),
        })
    }

    #[test]
    fn what_lies_outside_the_world_is_left_out() {
        let world = XZBBox::rect_from_min_max(100, 100, 200, 200).unwrap();
        let mut elements = vec![
            way(1, &[(120, 120), (130, 130)]),
            way(2, &[(10, 10), (20, 20)]),
            way(3, &[(50, 150), (250, 150)]),
            way(4, &[(201, 50), (260, 99)]),
        ];
        TurnedArea::keep_inside(&mut elements, &world);
        let kept: Vec<u64> = elements.iter().map(|e| e.id()).collect();
        assert_eq!(kept, vec![1, 3]);

        // Inside the data's frame, what lies in the corners the turned rectangle leaves out goes.
        let (_, pre, _, _) = turned_world(-28.9);
        let (cx, cz) = (
            (pre.min_x() + pre.max_x()) / 2,
            (pre.min_z() + pre.max_z()) / 2,
        );
        let (x0, z0) = (pre.min_x(), pre.min_z());
        let mut elements = vec![
            way(5, &[(cx, cz), (cx + 10, cz)]),
            way(6, &[(x0, z0), (x0 + 6, z0 + 6)]),
        ];
        TurnedArea::keep_inside(&mut elements, &pre);
        let kept: Vec<u64> = elements.iter().map(|e| e.id()).collect();
        assert_eq!(kept, vec![5]);
    }

    #[test]
    fn what_the_turn_carries_past_the_edge_is_cut_there() {
        let world = XZBBox::rect_from_min_max(100, 100, 200, 200).unwrap();
        let mut elements = vec![
            way(1, &[(120, 120), (130, 130)]),
            way(2, &[(50, 150), (250, 150)]),
            way(3, &[(50, 50), (150, 50), (150, 150), (50, 150), (50, 50)]),
            way(4, &[(10, 10), (20, 20)]),
        ];
        clip_to_world(&mut elements, &world);
        let kept: Vec<u64> = elements.iter().map(|e| e.id()).collect();
        assert_eq!(kept, vec![1, 2, 3]);
        for e in &elements {
            let ProcessedElement::Way(w) = e else {
                unreachable!()
            };
            assert!(w.nodes.iter().all(|n| world.contains(&n.xz())), "{}", w.id);
        }
    }

    fn line(id: u64, tags: &[(&str, &str)], points: &[(u64, i32, i32)]) -> ProcessedWay {
        ProcessedWay {
            id,
            nodes: points
                .iter()
                .map(|&(id, x, z)| ProcessedNode {
                    id,
                    tags: Default::default(),
                    x,
                    z,
                })
                .collect(),
            tags: tags
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
        }
    }

    /// A lake whose outer ring is split over two ways, as the parser hands it on.
    fn lake(ring: [(i32, i32); 4]) -> ProcessedElement {
        use crate::osm_parser::{ProcessedMember, ProcessedMemberRole, ProcessedRelation};
        let [a, b, c, d] = ring;
        let half = |id, pts: &[(u64, (i32, i32))]| ProcessedMember {
            role: ProcessedMemberRole::Outer,
            way: std::sync::Arc::new(line(
                id,
                &[],
                &pts.iter().map(|&(n, (x, z))| (n, x, z)).collect::<Vec<_>>(),
            )),
        };
        ProcessedElement::Relation(ProcessedRelation {
            id: 9,
            tags: [("type", "multipolygon"), ("natural", "water")]
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
            members: vec![
                half(1, &[(1, a), (2, b), (3, c)]),
                half(2, &[(3, c), (4, d), (1, a)]),
            ],
        })
    }

    fn covers(ring: &[ProcessedNode], (x, z): (f64, f64)) -> bool {
        let mut inside = false;
        // The ring may close by id alone, so the last node joins the first.
        for (i, p) in ring.iter().enumerate() {
            let q = &ring[(i + 1) % ring.len()];
            let (a, b) = ((p.x as f64, p.z as f64), (q.x as f64, q.z as f64));
            if (a.1 > z) != (b.1 > z) && x < a.0 + (z - a.1) / (b.1 - a.1) * (b.0 - a.0) {
                inside = !inside;
            }
        }
        inside
    }

    #[test]
    fn water_split_over_ways_keeps_its_rings_at_the_turned_edge() {
        use crate::element_processing::water_areas::relation_rings;
        let world = XZBBox::rect_from_min_max(0, 0, 100, 100).unwrap();
        // Reaching past the edge, and enclosing the whole world.
        for (ring, wet, dry) in [
            (
                [(50, 50), (150, 50), (150, 150), (50, 150)],
                (75.0, 75.0),
                Some((25.0, 25.0)),
            ),
            (
                [(-50, -50), (150, -50), (150, 150), (-50, 150)],
                (50.5, 50.5),
                None,
            ),
        ] {
            let mut elements = vec![lake(ring)];
            clip_to_world(&mut elements, &world);
            let ProcessedElement::Relation(rel) = &elements[0] else {
                panic!("the lake is gone: {ring:?}")
            };
            let (outers, _) = relation_rings(rel, &world).expect("a closed ring");
            assert!(outers.iter().any(|r| covers(r, wet)), "{ring:?}");
            assert!(outers.iter().any(|r| covers(r, (2.5, 2.5))) == dry.is_none());
            if let Some(dry) = dry {
                assert!(!outers.iter().any(|r| covers(r, dry)), "{ring:?}");
            }
        }
    }

    #[test]
    fn a_lift_cut_at_the_turned_edge_has_no_station_at_the_cut() {
        use crate::clipping::is_invented_node_id;
        let world = XZBBox::rect_from_min_max(0, 0, 100, 100).unwrap();
        let lift = line(
            5,
            &[("aerialway", "chair_lift")],
            &[(1, 50, 50), (2, 150, 50)],
        );
        let mut elements = vec![ProcessedElement::Way(lift)];
        clip_to_world(&mut elements, &world);
        let ProcessedElement::Way(w) = &elements[0] else {
            unreachable!()
        };
        assert_eq!(w.nodes.first().map(|n| n.id), Some(1));
        assert!(is_invented_node_id(w.nodes.last().unwrap().id));
    }

    #[test]
    fn a_run_cut_again_at_the_turned_edge_keeps_its_place_on_the_whole_way() {
        use crate::element_processing::pistes::{keep_line, ALONG_TAG};
        // A run 300 blocks long, cut once by the data's frame and again by the world.
        let tags = [("piste:type", "downhill")];
        let whole = line(6, &tags, &[(1, 0, 50), (2, 150, 50), (3, 300, 50)]);
        let frame = XZBBox::rect_from_min_max(-10, 0, 200, 100).unwrap();
        let (kept, along) = keep_line(&whole.tags, &whole.nodes, &frame, &frame).unwrap();
        let mut cut = ProcessedWay {
            nodes: kept,
            ..whole.clone()
        };
        cut.tags.extend(along);
        let world = XZBBox::rect_from_min_max(20, 0, 100, 100).unwrap();
        let mut elements = vec![ProcessedElement::Way(cut)];
        clip_to_world(&mut elements, &world);
        let ProcessedElement::Way(w) = &elements[0] else {
            unreachable!()
        };
        let (total, places) = w.tags[ALONG_TAG].split_once('|').unwrap();
        assert_eq!(total, "300.0");
        let places: Vec<f64> = places.split(',').map(|p| p.parse().unwrap()).collect();
        assert_eq!(places.len(), w.nodes.len());
        for (n, p) in w.nodes.iter().zip(&places) {
            assert!((f64::from(n.x) - p).abs() <= 1.0, "{} at {p}", n.x);
        }
    }

    #[test]
    fn the_spawn_stays_in_the_world() {
        let (area, pre, world, _) = turned_world(-28.9);
        // The default spawn is near the world's own north-west corner.
        let (x, z) = spawn_in(&world.bounding_rect(), None);
        assert!(world.contains(&XZPoint::new(x, z)));
        assert!(x - world.min_x() < 8 && z - world.min_z() < 8, "({x}, {z})");
        // A marker in a corner of the selection the turned rectangle leaves out is brought in.
        let corner = rotate_xz_point(pre.min_x(), pre.min_z(), area.angle, &pre);
        assert!(!world.contains(&XZPoint::new(corner.0, corner.1)));
        let (x, z) = spawn_in(&world.bounding_rect(), Some(corner));
        assert!(world.contains(&XZPoint::new(x, z)));
    }

    #[test]
    fn a_spot_marked_on_the_map_lands_where_the_map_has_it_after_the_turn() {
        for angle in [-28.9, 61.0] {
            let area = TurnedArea::new(&selection(), angle, &spec()).unwrap();
            let (transformer, frame) = spec().transformer(&area.data_bbox).unwrap();
            let pre = area.outline(frame.clone()).unwrap();
            let world = area.world_rect(&pre).unwrap();
            // Between the centre and a corner of the turned rectangle, where a spawn marker sits.
            let lat = area.corners.iter().map(|c| c.0).sum::<f64>() / 4.0;
            let lng = area.corners.iter().map(|c| c.1).sum::<f64>() / 4.0;
            let spot = LLPoint::new(
                (lat + area.corners[1].0) / 2.0,
                (lng + area.corners[1].1) / 2.0,
            )
            .unwrap();
            let p = transformer.transform_point(spot);
            // The spawn's way, as run_cli and the window turn a marker.
            let spawn = spawn_in(&world, Some(rotate_xz_point(p.x, p.z, angle, &frame)));
            // The map's way: a node there, turned with the world.
            let mut elements = vec![ProcessedElement::Node(ProcessedNode {
                id: 1,
                tags: Default::default(),
                x: p.x,
                z: p.z,
            })];
            let mut xzbbox = pre.clone();
            let mut ground = Ground::new_flat(-62);
            rotate_world_onto(angle, &mut elements, &mut xzbbox, &mut ground, Some(world)).unwrap();
            let ProcessedElement::Node(n) = &elements[0] else {
                unreachable!()
            };
            assert!(
                (n.x - spawn.0).abs() <= 1 && (n.z - spawn.1).abs() <= 1,
                "{angle}: node ({}, {}) spawn {spawn:?}",
                n.x,
                n.z
            );
            assert!(xzbbox.contains(&XZPoint::new(spawn.0, spawn.1)));
        }
    }

    #[test]
    fn an_unturned_run_has_no_turned_area() {
        use clap::Parser;
        let bbox = "40.7245,-73.9900,40.7281,-73.9829";
        let args = Args::parse_from(["arnis", "--output-dir", ".", "--bbox", bbox]);
        assert_eq!(TurnedArea::for_run(&args, &selection()), Ok(None));
        let turned = |extra: &[&str]| {
            let mut cmd = vec![
                "arnis",
                "--output-dir",
                ".",
                "--bbox",
                bbox,
                "--rotation",
                "20",
            ];
            cmd.extend_from_slice(extra);
            TurnedArea::for_run(&Args::parse_from(cmd), &selection())
        };
        assert!(matches!(turned(&[]), Ok(Some(_))));
        // A region download and a run without the archive fetch the turned area too.
        assert!(matches!(turned(&["--osm-pbf", "geofabrik"]), Ok(Some(_))));
        assert!(matches!(turned(&["--no-tile-archive"]), Ok(Some(_))));
        // Smaller and larger scales keep the selection's size in blocks.
        for scale in ["0.5", "2"] {
            let area = turned(&["--scale", scale]).unwrap().unwrap();
            let args = Args::parse_from([
                "arnis",
                "--output-dir",
                ".",
                "--bbox",
                bbox,
                "--scale",
                scale,
            ]);
            let (_, frame) = ProjectionSpec::from_args(&args)
                .transformer(&selection())
                .unwrap();
            assert_eq!(
                area.size,
                (
                    frame.max_x() - frame.min_x() + 1,
                    frame.max_z() - frame.min_z() + 1
                )
            );
        }
        // A local file holds only its own area, so it turns as it is.
        assert!(turned(&["--file", "x.osm"]).is_err());
    }

    #[test]
    fn a_turned_box_past_the_archive_limit_turns_the_selection_itself() {
        use clap::Parser;
        // About 35 by 35 km: the archive serves it at scale 4, but not its box turned 45 degrees.
        let sel = LLBBox::new(48.0, 11.0, 48.315, 11.47).unwrap();
        assert!(crate::osm_tiles::check_size(&sel, 4.0).is_ok());
        let args = |angle: &str| {
            Args::parse_from([
                "arnis",
                "--output-dir",
                ".",
                "--scale",
                "4",
                "--rotation",
                angle,
            ])
        };
        assert!(TurnedArea::for_run(&args("45"), &sel).is_err());
        assert!(matches!(TurnedArea::for_run(&args("5"), &sel), Ok(Some(_))));
        // Overpass turns it away as well; a region download has no such limit.
        let mut overpass = args("45");
        overpass.no_tile_archive = true;
        assert!(TurnedArea::for_run(&overpass, &sel).is_err());
        let mut region = args("45");
        region.osm_pbf = Some("geofabrik".to_string());
        assert!(matches!(TurnedArea::for_run(&region, &sel), Ok(Some(_))));
    }

    #[test]
    fn a_turned_box_past_the_antimeridian_or_a_pole_turns_the_selection_itself() {
        use clap::Parser;
        let args = Args::parse_from(["arnis", "--output-dir", ".", "--rotation", "30"]);
        for sel in [
            LLBBox::new(10.0, 179.99, 10.01, 179.9999).unwrap(),
            LLBBox::new(89.985, 10.0, 89.9999, 10.05).unwrap(),
        ] {
            assert!(TurnedArea::for_run(&args, &sel).is_err(), "{sel:?}");
        }
    }

    #[test]
    fn offline_a_turned_box_not_all_cached_turns_the_selection_itself() {
        use clap::Parser;
        // Far out at sea, where nothing is cached.
        let sel = LLBBox::new(-54.31, -36.52, -54.30, -36.50).unwrap();
        let args = Args::parse_from([
            "arnis",
            "--output-dir",
            ".",
            "--rotation",
            "20",
            "--offline",
        ]);
        let e = TurnedArea::for_run(&args, &sel).unwrap_err();
        assert!(e.contains("offline"), "{e}");
    }

    #[test]
    fn a_tiny_selection_is_not_turned_onto_its_own_area() {
        let sel = LLBBox::new(48.0, 11.0, 48.000005, 11.000005).unwrap();
        assert!(TurnedArea::new(&sel, 30.0, &spec()).is_err());
    }

    #[test]
    fn the_downloaded_map_is_thinned_to_the_turned_rectangle() {
        use crate::osm_parser::{OsmData, OsmElement};
        let area = TurnedArea::new(&selection(), -28.9, &spec()).unwrap();
        let d = area.data_bbox;
        let node = |id: u64, lat: f64, lng: f64| OsmElement {
            r#type: "node".to_string(),
            id,
            lat: Some(lat),
            lon: Some(lng),
            nodes: None,
            tags: None,
            members: Vec::new(),
        };
        let way = |id: u64, refs: Vec<u64>| OsmElement {
            r#type: "way".to_string(),
            id,
            lat: None,
            lon: None,
            nodes: Some(refs),
            tags: Some(HashMap::from([("building".to_string(), "yes".to_string())])),
            members: Vec::new(),
        };
        let (lo, hi) = (d.min(), d.max());
        let mid = ((lo.lat() + hi.lat()) / 2.0, (lo.lng() + hi.lng()) / 2.0);
        // A corner of the data box lies outside the turned rectangle, the middle inside it.
        let corner = (lo.lat() + 1e-5, lo.lng() + 1e-5);
        let mut data = OsmData::from_elements(vec![
            node(1, mid.0, mid.1),
            node(2, corner.0, corner.1),
            node(3, corner.0 + 1e-5, corner.1),
            node(4, mid.0 + 1e-5, mid.1),
            way(10, vec![2, 3]),
            way(11, vec![1, 4]),
            // Reaches from the corner into the rectangle, so it stays whole.
            way(12, vec![2, 1]),
        ]);
        data.retain_near(|_| true, |_, _| true);
        assert_eq!(data.elements().len(), 7);
        area.keep_near(&mut data);
        let ids: Vec<u64> = data.elements().iter().map(|e| e.id).collect();
        assert_eq!(ids, vec![1, 2, 4, 11, 12]);
    }
}
