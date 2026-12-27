//! Aerial trams shuttle in pairs. Other lifts circulate on one continuous loop,
//! turning under the same bullwheels as the ropes drawn by the static generator.

use super::{
    carriers, dist, ground_at, span, terminal_frame, turnaround, Kind, Line, Role, Terminal,
};
use crate::datapack::rides::{Part, Pose, Ride};
use crate::floodfill_cache::CoordinateBitmap;
use crate::world_editor::{min_y, world_max_y, WorldEditor};
use std::sync::Arc;

type Point = [f64; 3];
const INTERVAL: u32 = 4;
const DT: f64 = INTERVAL as f64 / 20.0;
const MAX_POSES: usize = 10_000;
const MAX_CARRIERS: usize = 36;
/// Origin of every model relative to the block the platform is paved with.
pub(super) const ORIGIN: f64 = 2.5;

pub(super) fn ride(
    editor: &WorldEditor,
    line: &mut Line,
    footprints: &CoordinateBitmap,
) -> Option<Ride> {
    let end = line.sup.len() - 1;
    for i in [0, end] {
        let s = &line.sup[i];
        if s.role != Role::Station || footprints.contains(s.x.floor() as i32, s.z.floor() as i32) {
            return None;
        }
    }
    // Keep the original tower heights if the moving route turns out to be unsafe.
    let original = line.sup.clone();
    level_approaches(line, |x, z| ground_at(editor, x, z));
    let ride = checked_ride(editor, line, footprints);
    if ride.is_none() {
        line.sup = original;
    }
    ride
}

/// The rope is level for the whole loading bay. At an uphill departure the snow
/// beyond the door can be several blocks above the mapped centre of the station.
/// Match the platform to the lip of the slope so riders leave it clear of the ground.
fn level_approaches(line: &mut Line, ground: impl Fn(f64, f64) -> f64) {
    let end = line.sup.len() - 1;
    if matches!(
        line.spec.terminal,
        Terminal::Housing | Terminal::Hall | Terminal::Open
    ) {
        let r = line.spec.gauge * 0.5;
        for i in [0, end] {
            let f = terminal_frame(line, i);
            let s = &mut line.sup[i];
            let mut height = s.ground;
            for b in [-r, 0.0, r] {
                let (x, z) = f.world(line.spec.mouth() + 2.0, b);
                height = height.max(ground(x, z));
            }
            s.ground = height.min(s.ground + 5.0);
            s.rope_y = s.ground + line.spec.station_rope;
        }
    }
}

fn checked_ride(editor: &WorldEditor, line: &Line, footprints: &CoordinateBitmap) -> Option<Ride> {
    let end = line.sup.len() - 1;
    let on_deck = [0, end].map(|i| (terminal_frame(line, i), line.sup[i].ground));
    let deck = match line.spec.terminal {
        Terminal::Housing | Terminal::Hall => line.spec.mouth() + 1.0,
        Terminal::Open => line.spec.gauge * 0.5 + 1.5,
        _ => return None,
    };
    plan(line, |[x, y, z]| {
        let (bx, bz) = (x.floor() as i32, z.floor() as i32);
        if !editor.ride_in_bounds(bx, bz)
            || footprints.contains(bx, bz)
            || y > f64::from(world_max_y() - 1)
            || y - line.spec.station_rope < f64::from(min_y())
        {
            return false;
        }
        // A terminal levels the platform on a slope. Elsewhere allow for the rider's
        // feet, including rounding at the ends of spans and a little snow.
        let ground = on_deck
            .iter()
            .find_map(|(f, ground)| {
                let (a, b) = f.local(x, z);
                (a.abs() <= deck && b.abs() <= line.spec.gauge / 2.0 + 1.0).then_some(*ground)
            })
            .unwrap_or_else(|| ground_at(editor, x, z));
        y - line.spec.station_rope >= ground - 0.25
    })
}

fn plan(line: &Line, clear: impl Fn(Point) -> bool) -> Option<Ride> {
    let spec = &line.spec;
    let (cruise, loading) = match spec.kind {
        Kind::CableCar => (7.5, 0.0),
        Kind::Gondola | Kind::Mixed => (5.0, 1.1),
        Kind::Chair if spec.terminal == Terminal::Housing => (4.5, 1.2),
        Kind::Chair => (2.4, 1.6),
        Kind::TBar | Kind::JBar | Kind::Platter => (2.1, 1.4),
        _ => return None,
    };
    let end = line.sup.len() - 1;
    if line.sup[0].role != Role::Station || line.sup[end].role != Role::Station {
        return None;
    }
    // Keep incomplete, folded or exceptionally long lines on the static path.
    let mut length = 0.0;
    for (i, pair) in line.sup.windows(2).enumerate() {
        let (a, b) = (&pair[0], &pair[1]);
        let run = dist(a.x, a.z, b.x, b.z);
        let (tx, tz) = line.dirs[i];
        if (b.x - a.x) * tx + (b.z - a.z) * tz < run * 0.75 {
            return None;
        }
        length += run;
    }
    if !(40.0..=cruise * DT * MAX_POSES as f64 / 2.0).contains(&length) {
        return None;
    }
    let up = Track::new(line, true, cruise, loading, &clear)?;
    let down = Track::new(line, false, cruise, loading, &clear)?;
    let mut ride = Ride {
        parts: Vec::new(),
        assets: Vec::new(),
    };
    let primary = carriers::model(line, spec.carrier?, &mut ride.assets);
    let from_rope = spec.station_rope - ORIGIN;
    if spec.kind == Kind::CableCar {
        // Both drums are on the same drive. Both cabins arrive, wait seven seconds,
        // then back out without turning through the station wall.
        let steps = (up.seconds.max(down.seconds) / DT).ceil() as usize;
        let dwell = (7.0 / DT) as usize;
        if 2 * (steps + dwell) > MAX_POSES {
            return None;
        }
        for track in [up, down] {
            let mut poses = Vec::with_capacity(2 * (steps + dwell));
            for step in 0..steps + dwell {
                let t = step.saturating_sub(dwell) as f64 / steps as f64;
                poses.push(track.pose(t, from_rope));
            }
            for step in 0..steps + dwell {
                let t = step.saturating_sub(dwell) as f64 / steps as f64;
                poses.push(track.pose(1.0 - t, from_rope));
            }
            ride.parts.push(primary.part(Arc::new(poses), 0));
        }
    } else {
        let alternate = spec
            .alternate
            .map(|c| carriers::model(line, c, &mut ride.assets));
        let mut poses = Vec::new();
        for track in [up, down] {
            let steps = (track.seconds / DT).ceil() as usize;
            if poses.len() + steps > MAX_POSES {
                return None;
            }
            for step in 0..steps {
                poses.push(track.pose(step as f64 / steps as f64, from_rope));
            }
        }
        // All the carriers share one timetable, spaced by time so they bunch up a
        // little on the slow rails in each terminal, without passing one another.
        let poses = Arc::new(poses);
        let count = 2 * ((length / spec.gap).round() as usize).clamp(1, MAX_CARRIERS / 2);
        for i in 0..count {
            let model = if i % 3 == 1 {
                alternate.as_ref().unwrap_or(&primary)
            } else {
                &primary
            };
            ride.parts
                .push(model.part(Arc::clone(&poses), i * poses.len() / count));
        }
    }
    Some(ride)
}

impl carriers::Model {
    fn part(&self, poses: Arc<Vec<Pose>>, phase: usize) -> Part {
        Part {
            model: self.id.clone(),
            scale: carriers::SCALE,
            interval: INTERVAL,
            poses,
            phase,
            seat: Some(self.seat),
        }
    }
}

/// One direction, including the turn at the far end of a circulating line.
struct Track {
    knots: Vec<(f64, Point)>,
    seconds: f64,
}

fn length(a: Point, b: Point) -> f64 {
    dist(a[0], a[2], b[0], b[2]).hypot(b[1] - a[1])
}

fn lerp(a: Point, b: Point, t: f64) -> Point {
    [0, 1, 2].map(|i| a[i] + (b[i] - a[i]) * t)
}

impl Track {
    fn new(
        line: &Line,
        up: bool,
        cruise: f64,
        loading: f64,
        clear: &impl Fn(Point) -> bool,
    ) -> Option<Self> {
        let spec = &line.spec;
        let end = line.sup.len() - 1;
        let side = if up { 1.0 } else { -1.0 };
        let idx = |i| if up { i } else { end - i };
        let boarding = |i, side| {
            let a = if spec.terminal == Terminal::Housing {
                2.0
            } else {
                0.0
            };
            let (x, z) = terminal_frame(line, i).world(a, side * spec.gauge * 0.5);
            [x, line.sup[i].rope_y, z]
        };
        let mut path = vec![boarding(idx(0), side)];
        for i in 0..end {
            let a = line.anchor(idx(i), side);
            let b = line.anchor(idx(i + 1), side);
            let run = dist(a[0], a[2], b[0], b[2]);
            if run < 1.0 || (b[1] - a[1]).abs() > 1.5 * run {
                return None;
            }
            path.extend(span(a, b, spec.sag));
        }
        let arrival = path.len() - 1;
        if spec.kind == Kind::CableCar {
            path.push(boarding(idx(end), side));
        } else {
            path.extend(turnaround(line, idx(end), side));
            path.push(boarding(idx(end), -side));
        }
        let sum = |points: &[Point]| points.windows(2).map(|w| length(w[0], w[1])).sum::<f64>();
        let total = sum(&path);
        let (start, finish) = if spec.kind == Kind::CableCar {
            (0.0, total)
        } else {
            (length(path[0], path[1]), sum(&path[..=arrival]))
        };
        let mut seconds = 0.0;
        let mut knots = vec![(seconds, path[0])];
        let mut along = 0.0;
        for w in path.windows(2) {
            let len = length(w[0], w[1]);
            if len < 1e-6 {
                continue;
            }
            let steps = (len * 2.0).ceil() as usize;
            let ds = len / steps as f64;
            for i in 1..=steps {
                // v² = u² + 2as. Ease onto and off the drive over several metres.
                let mid = along + ds * 0.5;
                let run = (mid - start).min(finish - mid).max(0.0);
                let speed = (loading * loading + 2.0 * 1.25 * run).sqrt().min(cruise);
                let p = lerp(w[0], w[1], i as f64 / steps as f64);
                if !clear(p) {
                    return None;
                }
                seconds += ds / speed;
                along += ds;
                knots.push((seconds, p));
            }
        }
        Some(Self { knots, seconds })
    }

    fn at(&self, t: f64) -> Point {
        let t = t.clamp(0.0, self.seconds);
        let i = self.knots.partition_point(|(s, _)| *s < t).max(1);
        let (a, p) = self.knots[i - 1];
        let (b, q) = self.knots[i];
        lerp(p, q, (t - a) / (b - a))
    }

    fn pose(&self, fraction: f64, from_rope: f64) -> Pose {
        let t = fraction * self.seconds;
        let [x, y, z] = self.at(t);
        // The hanger keeps the floor level. Blend headings across the pylon sheaves.
        let (a, b) = (self.at(t - 0.35), self.at(t + 0.35));
        let yaw = (b[0] - a[0]).atan2(b[2] - a[2]);
        let (sin, cos) = (yaw * 0.5).sin_cos();
        Pose {
            x,
            y: y - from_rope,
            z,
            rotation: [0.0, sin, 0.0, cos],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::{plan_supports, Hint, Spec};
    use super::*;
    use crate::block_definitions::{IRON_BLOCK, RED_CONCRETE};
    use crate::osm_parser::ProcessedWay;
    use serde_json::Value;

    fn way() -> ProcessedWay {
        ProcessedWay {
            id: 8,
            nodes: vec![],
            tags: Default::default(),
        }
    }

    fn line(way: &ProcessedWay, kind: Kind, len: f64) -> Line<'_> {
        let mut spec = Spec::new(kind, &way.tags);
        spec.moving = true;
        let points = [(0.5, 0.5, Hint::Station), (len + 0.5, 0.5, Hint::Station)];
        let sup = plan_supports(&points, &spec.passenger_clearance(), &|_, _| 64.0);
        let mut line = Line {
            way,
            id: way.id,
            spec,
            dirs: vec![(1.0, 0.0); sup.len()],
            sup,
            colour: RED_CONCRETE,
            tower: IRON_BLOCK,
        };
        level_approaches(&mut line, |_, _| 64.0);
        line
    }

    fn flat(line: &Line) -> Ride {
        plan(line, |p| p[1] >= 63.75 + line.spec.station_rope)
            .unwrap_or_else(|| panic!("no ride for {:?}: {:?}", line.spec.kind, line.sup))
    }

    #[test]
    fn village_entrances_and_both_loading_lanes_are_clear() {
        use crate::coordinate_system::cartesian::XZBBox;
        use crate::element_processing::building_test_support::test_editor;
        let area = XZBBox::rect_from_min_max(-30, -30, 190, 30).unwrap();
        let mask = CoordinateBitmap::new(&area);
        let route = way();
        for kind in [Kind::CableCar, Kind::Gondola, Kind::Mixed, Kind::Chair] {
            let line = line(&route, kind, 160.);
            let mut editor = test_editor(&area);
            for i in [0, line.sup.len() - 1] {
                super::super::draw_terminal(&mut editor, &line, i, &mask, &mask);
                let f = terminal_frame(&line, i);
                let half = line.spec.mouth();
                for a in -((half as i32) + 1)..=0 {
                    let (x, z) = f.cell(f64::from(a), 0.);
                    for y in 65..=66 {
                        assert!(
                            editor.get_block_absolute(x, y, z).is_none(),
                            "{kind:?} entrance at {x},{y},{z}"
                        );
                    }
                }
                for side in [-1., 1.] {
                    let (x, z) = f.cell(half - 3., side * line.spec.gauge * 0.5);
                    for y in 65..=67 {
                        assert!(
                            editor.get_block_absolute(x, y, z).is_none(),
                            "{kind:?} platform at {x},{y},{z}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn a_surface_lift_leaves_room_for_boots_over_a_rounded_crest() {
        let way = way();
        let mut lift = line(&way, Kind::TBar, 208.0);
        let terrain = |x: f64, _: f64| {
            let t = ((x - 25.0) / 154.0).clamp(0.0, 1.0);
            64.0 + (81.0 * t * t * (3.0 - 2.0 * t)).round()
        };
        let points = [(0.5, 0.5, Hint::Station), (208.5, 0.5, Hint::Station)];
        lift.sup = plan_supports(&points, &lift.spec.passenger_clearance(), &terrain);
        lift.dirs = vec![(1.0, 0.0); lift.sup.len()];
        level_approaches(&mut lift, terrain);
        let ride = plan(&lift, |[x, y, z]| {
            y - lift.spec.station_rope >= terrain(x, z) - 0.25
        })
        .unwrap();
        let bar = &ride.parts[0];
        let offset = bar.seat.unwrap().offset;
        for p in bar.poses.iter() {
            assert!(p.y + offset > terrain(p.x, p.z) + 1.0);
        }
    }

    #[test]
    fn trams_wait_together_and_reverse_on_separate_tracks() {
        let way = way();
        let lift = line(&way, Kind::CableCar, 180.0);
        let ride = flat(&lift);
        assert_eq!(ride.parts.len(), 2);
        let a = &ride.parts[0].poses;
        let b = &ride.parts[1].poses;
        assert_eq!(a.len(), b.len());
        let half = a.len() / 2;
        for poses in [a, b] {
            for i in [0, half] {
                assert!(poses[i..i + 35].iter().all(|p| *p == poses[i]));
                assert!((poses[i].y - 66.5).abs() < 1e-6);
            }
            assert!((poses[0].x - poses[half].x).abs() > 179.99);
            assert!(poses.iter().all(|p| (p.z - poses[0].z).abs() < 1e-6));
            assert!((poses[36].x - poses[35].x).abs() < 0.2);
        }
        assert!(a[0].x < b[0].x && a[half].x > b[half].x);
        assert!((a[0].z - b[0].z - lift.spec.gauge).abs() < 1e-6);
    }

    #[test]
    fn mixed_lift_shares_one_continuous_timetable_and_slows_for_boarding() {
        let way = way();
        let lift = line(&way, Kind::Mixed, 200.0);
        let ride = flat(&lift);
        let poses = &ride.parts[0].poses;
        assert!(ride.parts.iter().any(|p| p.model.contains("chair")));
        assert!(ride.parts.iter().any(|p| p.model.contains("cabin")));
        for (i, p) in ride.parts.iter().enumerate() {
            assert!(Arc::ptr_eq(&p.poses, poses));
            assert_eq!(p.phase, i * poses.len() / ride.parts.len());
            assert!(p.seat.is_some());
        }
        let mut fast = false;
        for (p, q) in poses.iter().zip(poses.iter().cycle().skip(1)) {
            let speed = length([p.x, p.y, p.z], [q.x, q.y, q.z]) / DT;
            assert!(speed > 0.85 && speed < 5.01, "{speed}");
            if p.x < 8.0 || p.x > 193.0 {
                assert!(speed < 1.15);
            }
            fast |= speed > 4.9;
            let norm = p.rotation.iter().map(|v| v * v).sum::<f64>();
            assert!((norm - 1.0).abs() < 1e-8);
            let dot = p
                .rotation
                .iter()
                .zip(q.rotation)
                .map(|(a, b)| a * b)
                .sum::<f64>();
            assert!(dot.abs() > 0.98);
        }
        assert!(fast);
    }

    #[test]
    fn every_carrier_has_a_boardable_seat_and_a_valid_item_mesh() {
        let mut way = way();
        for kind in [
            Kind::CableCar,
            Kind::Gondola,
            Kind::Mixed,
            Kind::Chair,
            Kind::TBar,
            Kind::JBar,
            Kind::Platter,
        ] {
            for seats in ["1", "4", "120"] {
                way.tags.insert("aerialway:occupancy".into(), seats.into());
                let lift = line(&way, kind, 160.0);
                let ride = flat(&lift);
                for part in &ride.parts {
                    let name = part.model.strip_prefix("arnis:").unwrap();
                    assert!(name
                        .chars()
                        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_'));
                    assert!(ride
                        .assets
                        .iter()
                        .any(|(p, _)| p == &format!("assets/arnis/items/{name}.json")));
                    let seat = part.seat.unwrap();
                    let height = part.poses[0].y + seat.offset - 65.0;
                    assert!((0.6..=1.1).contains(&height));
                    assert!(seat.width >= 1.0 && seat.width < lift.spec.gauge);
                }
                for (path, data) in &ride.assets {
                    let v: Value = serde_json::from_slice(data).unwrap();
                    if !path.contains("/models/") {
                        assert_eq!(v["model"]["type"], "minecraft:model");
                        continue;
                    }
                    for element in v["elements"].as_array().unwrap() {
                        for axis in 0..3 {
                            let a = element["from"][axis].as_f64().unwrap();
                            let b = element["to"][axis].as_f64().unwrap();
                            assert!(-16.0 <= a && a < b && b <= 32.0, "{path} {element}");
                        }
                        for face in element["faces"].as_object().unwrap().values() {
                            let tex = face["texture"].as_str().unwrap().trim_start_matches('#');
                            assert!(v["textures"][tex]
                                .as_str()
                                .unwrap()
                                .starts_with("minecraft:block/"));
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn unsafe_and_clipped_lines_keep_the_static_carriers() {
        let way = way();
        let mut lift = line(&way, Kind::Chair, 180.0);
        assert!(plan(&lift, |p| !(80.0..81.0).contains(&p[0])).is_none());
        lift.sup[0].role = Role::Edge;
        assert!(plan(&lift, |_| true).is_none());
        for kind in [Kind::Goods, Kind::RopeTow, Kind::ZipLine] {
            assert!(plan(&line(&way, kind, 120.0), |_| true).is_none());
        }
    }
}
