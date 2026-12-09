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
    #[cfg_attr(not(feature = "gui"), allow(dead_code))]
    pub corners: [(f64, f64); 4],
}

impl TurnedArea {
    /// The turned area of a run: a plain selection with a turn, outside One World.
    pub fn for_run(args: &Args, selection: &LLBBox) -> Option<Self> {
        if args.rotation.abs() < f64::EPSILON
            || args.shapes.is_some()
            || args.one_world_run.is_some()
            || args.one_world
        {
            return None;
        }
        let spec = ProjectionSpec::from_args(args);
        match Self::new(selection, args.rotation.clamp(-90.0, 90.0), &spec) {
            Ok(area) => Some(area),
            Err(e) => {
                eprintln!("Warning: the turned area could not be laid out ({e}); turning the selection itself.");
                None
            }
        }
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
        let data_bbox = LLBBox::new(south, west, north, east)?;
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
    use crate::clipping::clip_way_to_bbox;
    let inside =
        |nodes: &[crate::osm_parser::ProcessedNode]| nodes.iter().all(|n| world.contains(&n.xz()));
    elements.retain_mut(|e| match e {
        ProcessedElement::Node(n) => world.contains(&n.xz()),
        ProcessedElement::Way(w) => {
            if !inside(&w.nodes) {
                w.nodes = clip_way_to_bbox(&w.nodes, world);
            }
            !w.nodes.is_empty()
        }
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
                    tags: HashMap::new(),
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
    fn an_unturned_run_has_no_turned_area() {
        use clap::Parser;
        let bbox = "40.7245,-73.9900,40.7281,-73.9829";
        let args = Args::parse_from(["arnis", "--output-dir", ".", "--bbox", bbox]);
        assert_eq!(TurnedArea::for_run(&args, &selection()), None);
        let args = Args::parse_from([
            "arnis",
            "--output-dir",
            ".",
            "--bbox",
            bbox,
            "--rotation",
            "20",
        ]);
        assert!(TurnedArea::for_run(&args, &selection()).is_some());
    }
}
