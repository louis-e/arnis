//! Closed, synchronised motion paths for the moving parts of the park. A seat
//! anchor is the sitting surface itself. The standing scenery stays in the chunk.

use super::{models, Placement, Ride as Kind, Site, RAINBOW};
use crate::block_definitions::*;
use crate::datapack::rides::{Part, Pose, Ride, Seat};
use std::f64::consts::{FRAC_PI_2, PI, TAU};
use std::sync::Arc;

type Path = Arc<Vec<Pose>>;

fn path(count: usize, at: impl Fn(usize) -> Pose) -> Path {
    Arc::new((0..count).map(at).collect())
}

/// Turn the model's X axis along (cos heading, sin heading) in the XZ plane,
/// then swing about its local Z axis. A positive swing raises the right end.
fn pose(x: f64, y: f64, z: f64, heading: f64, swing: f64) -> Pose {
    let (a, b) = (-heading * 0.5).sin_cos();
    let (c, d) = (swing * 0.5).sin_cos();
    Pose {
        x,
        y,
        z,
        rotation: [a * c, a * d, b * c, b * d],
    }
}

fn seat(width: f64) -> Seat {
    Seat {
        offset: 0.0,
        width,
        height: 1.26,
    }
}

fn part(
    ride: &mut Ride,
    item: &(String, f64),
    poses: &Path,
    interval: u32,
    phase: usize,
    seat: Option<Seat>,
) {
    ride.parts.push(Part {
        model: item.0.clone(),
        scale: item.1,
        interval,
        poses: Arc::clone(poses),
        phase,
        seat,
    });
}

/// Motion with a stationary boarding window, uniform acceleration and a cruise
/// between ramps. Returns distance as a fraction of the lap and fraction of top speed.
fn progress(t: f64, wait: f64, ramp: f64) -> (f64, f64) {
    let t = ((t - wait) / (1.0 - wait)).clamp(0.0, 1.0);
    let distance = 1.0 - ramp;
    let rise = |u: f64| u * u / (2.0 * ramp * distance);
    if t < ramp {
        (rise(t), t / ramp)
    } else if t > 1.0 - ramp {
        (1.0 - rise(1.0 - t), (1.0 - t) / ramp)
    } else {
        ((t - ramp / 2.0) / distance, 1.0)
    }
}

pub(super) fn wheel(p: &Placement, r: f64, hub: f64, gap: f64, observation: bool) -> Ride {
    let mut ride = Ride::default();
    let site = p.site;
    let heading = site.axis.1.atan2(site.axis.0);
    let out = if observation { super::CAPSULE_OUT } else { 0.0 };
    let hanger = if observation {
        1.1
    } else if gap > 2.0 {
        4.0
    } else {
        3.0
    };
    let radius = r + out;
    let count = if radius < 11.0 {
        8
    } else if radius < 32.0 {
        16
    } else {
        32
    };
    let step = (TAU * radius / count as f64 * 2.2).ceil() as usize + 11;
    let frames = count * step;
    // Stop each cabin at six o'clock for two seconds. Both rims and all
    // gondolas use the same angle samples, shifted by exactly one stop.
    let angle = |i: usize| {
        let t = (i % step) as f64 / step as f64;
        let s = progress(t, 8.0 / step as f64, 0.22).0;
        TAU * ((i / step) as f64 + s) / count as f64 - FRAC_PI_2
    };
    for second in [false, true] {
        let paint = p.tagged.unwrap_or(WHITE_CONCRETE);
        let rim = models::wheel(r, gap, count, out, paint, second).item(&mut ride, "rim");
        let offset = if second { PI / 16.0 } else { 0.0 };
        let poses = path(frames, |i| {
            pose(site.cx, hub, site.cz, heading, angle(i) + offset)
        });
        part(&mut ride, &rim, &poses, 5, 0, None);
    }
    let cabins = path(frames, |i| {
        let a = angle(i);
        let x = radius * a.cos();
        pose(
            site.cx + site.axis.0 * x,
            hub + radius * a.sin() - hanger,
            site.cz + site.axis.1 * x,
            heading,
            0.0,
        )
    });
    let palette = if observation {
        &[WHITE_CONCRETE][..]
    } else {
        &RAINBOW[..]
    };
    for (i, &colour) in palette.iter().enumerate() {
        let item = models::gondola(colour, gap, hanger, observation).item(&mut ride, "gondola");
        // The entire window below the roof is clickable, including its sides.
        let cabin = Seat {
            width: if observation { 3.4 } else { 2.26 },
            height: 1.8,
            offset: 0.0,
        };
        for k in (i..count).step_by(palette.len()) {
            part(&mut ride, &item, &cabins, 5, k * step, Some(cabin));
        }
    }
    ride
}

pub(super) fn ship(p: &Placement, len: f64, half_w: f64, pivot: f64, floor: i32) -> Ride {
    let mut ride = Ride::default();
    let drop = pivot - (f64::from(floor) + 3.25);
    let hull = models::ship(len, half_w, drop, p.colours.0).item(&mut ride, "galleon");
    let site = p.site;
    let period = TAU * (drop / 9.81).sqrt();
    let frames = (period * 5.0 * 20.0 / 3.0).round() as usize;
    let poses = path(frames + 40, |i| {
        let t = i.saturating_sub(40) as f64 / frames as f64;
        // Five swings, building up to 56 degrees, then coasting to rest.
        let a = 56.0_f64.to_radians() * (PI * t).sin() * (5.0 * TAU * t).sin();
        let dx = drop * a.sin();
        pose(
            site.cx + dx * site.axis.0,
            pivot - drop * a.cos(),
            site.cz + dx * site.axis.1,
            site.axis.1.atan2(site.axis.0),
            a,
        )
    });
    part(&mut ride, &hull, &poses, 3, 0, Some(seat(3.2)));
    ride
}

/// Position of the tower car in metres. After the slow winch and hold at the top
/// the car accelerates at g for the first 70%, braking to zero over the last 30%.
fn drop_at(t: f64, rise: f64) -> f64 {
    let lift = rise / 4.5 + 2.0;
    let fall = (1.4 * rise / 9.81).sqrt();
    let brake = fall * 0.3 / 0.7;
    let t = t - 6.0;
    if t < lift {
        return rise * progress(t / lift, 0.0, 0.14).0;
    }
    let t = (t - lift - 2.5).max(0.0);
    if t < fall {
        rise - 4.905 * t * t
    } else {
        0.3 * rise * (1.0 - (t - fall) / brake).max(0.0).powi(2)
    }
}

pub(super) fn tower(p: &Placement, floor: i32, h: i32, half: i32) -> Ride {
    let mut ride = Ride::default();
    let bench = models::tower(p.colours.0, half).item(&mut ride, "drop");
    let rise = f64::from(h) - 4.0;
    let frames = ((rise / 4.5 + 11.5 + (1.4 * rise / 9.81).sqrt() / 0.7) * 10.0).ceil() as usize;
    let radius = f64::from(half) + 1.4;
    for side in 0..4 {
        let a = f64::from(side) * FRAC_PI_2;
        let x = p.site.cx.floor() + 0.5 + radius * a.cos();
        let z = p.site.cz.floor() + 0.5 + radius * a.sin();
        let poses = path(frames, |i| {
            pose(
                x,
                f64::from(floor) + 1.72 + drop_at(i as f64 / 10.0, rise),
                z,
                a - FRAC_PI_2,
                0.0,
            )
        });
        part(&mut ride, &bench, &poses, 2, 0, Some(seat(1.55)));
    }
    ride
}

/// A common start/stop for the flat rides. Each round is 30 seconds, including
/// six seconds of boarding. The swing angle follows the square of angular speed.
const ROUND: usize = 150;
fn round(i: usize) -> (f64, f64) {
    progress(i as f64 / ROUND as f64, 0.2, 0.18)
}

fn orbit(site: &Site, radius: f64, angle: f64, y: f64, twist: f64, bank: f64) -> Pose {
    pose(
        site.cx + radius * angle.cos(),
        y,
        site.cz + radius * angle.sin(),
        angle + twist,
        bank,
    )
}

pub(super) fn spin(p: &Placement, floor: i32, r: f64, kind: Kind) -> Ride {
    let mut ride = Ride::default();
    let deck = f64::from(floor) + 2.0;
    let (ring, n) = match kind {
        Kind::Teacups => (
            r * 0.55,
            (TAU * r * 0.55 / 4.5).floor().clamp(3.0, 8.0) as usize,
        ),
        Kind::Spinner => (r - 1.8, 6),
        _ => (
            r - 2.0,
            (TAU * (r - 2.0) / 3.3).floor().clamp(4.0, 14.0) as usize,
        ),
    };
    for k in 0..n {
        let start = k as f64 * TAU / n as f64;
        let colour = RAINBOW[(k + p.seed as usize % RAINBOW.len()) % RAINBOW.len()];
        let (model, key) = match kind {
            Kind::Teacups => (models::teacup(colour), "cup"),
            Kind::Spinner => (models::car(colour, Some(ring - 1.0)), "rocket"),
            _ => {
                let coats = [WHITE_WOOL, BROWN_TERRACOTTA, GRAY_WOOL, BLACK_WOOL];
                (models::horse(coats[k % coats.len()], colour), "horse")
            }
        };
        let item = model.item(&mut ride, key);
        let poses = path(ROUND, |i| {
            let (lap, speed) = round(i);
            let a = lap * TAU * if kind == Kind::Spinner { 3.0 } else { 2.0 };
            let (y, twist) = match kind {
                Kind::Teacups => (0.72, if k % 2 == 0 { -a * 3.0 } else { a * 2.0 }),
                Kind::Spinner => (0.66 + speed * (0.78 + 0.58 * (2.0 * a + start).sin()), 0.0),
                _ => (1.33 + 0.24 * (1.0 - (3.0 * a + k as f64 * PI).cos()), 0.0),
            };
            orbit(p.site, ring, start + a, deck + y, twist, 0.0)
        });
        part(&mut ride, &item, &poses, 4, 0, Some(seat(1.24)));
    }
    ride
}

/// Chain chairs hang from the fixed umbrella, or from the rising crown of a
/// star flyer. The top of each pair of chains stays at its suspension point.
pub(super) fn swings(p: &Placement, floor: i32, radius: f64, pivot: f64, travel: f64) -> Ride {
    let mut ride = Ride::default();
    let length = pivot - f64::from(floor) - 1.65;
    // Keep an extra gap on the small umbrella rides, where the flung-out
    // chairs stay just above the entrance fence.
    let reach = (radius * 0.25 + 1.1).min(2.35);
    let max = (reach / length).min(0.46).asin();
    let count = if travel > 0.0 {
        12
    } else {
        (TAU * radius / 2.5).floor().clamp(6.0, 14.0) as usize
    };
    // A tall tower takes longer to climb. Keep the six-second boarding pause
    // and add complete revolutions so there is no seam on the return to rest.
    let turns = 3 + (travel / 38.0).round() as usize;
    let frames = turns * 50;
    let motion = |i: usize| {
        let t = i.saturating_sub(30) as f64 / (frames - 30) as f64;
        let (lap, speed) = progress(t, 0.0, 0.18);
        let lift = (t.min(1.0 - t) * 2.5).min(1.0);
        let centre = pivot + travel * (0.5 - 0.5 * (PI * lift).cos());
        (lap * TAU * turns as f64, centre, speed * speed * max)
    };
    if travel > 0.0 {
        let item = models::flyer_hub(p.colours.0, p.colours.1).item(&mut ride, "star");
        let poses = path(frames, |i| {
            let (angle, y, _) = motion(i);
            pose(p.site.cx, y, p.site.cz, angle, 0.0)
        });
        part(&mut ride, &item, &poses, 4, 0, None);
    }
    let chairs = [p.colours.0, p.colours.1]
        .map(|colour| models::swings(length, colour).item(&mut ride, "swing"));
    for k in 0..count {
        let start = TAU * k as f64 / count as f64;
        let poses = path(frames, |i| {
            let (angle, y, bank) = motion(i);
            orbit(
                p.site,
                radius + length * bank.sin(),
                start + angle,
                y - length * bank.cos(),
                0.0,
                bank,
            )
        });
        part(&mut ride, &chairs[k % 2], &poses, 4, 0, Some(seat(1.16)));
    }
    ride
}

pub(super) fn dodgems(p: &Placement, floor: i32, long: f64, short: f64) -> Ride {
    let mut ride = Ride::default();
    let site = p.site;
    for k in 0..4 {
        let item = models::car(RAINBOW[2 * k], None).item(&mut ride, "dodgem");
        let poses = path(ROUND, |i| {
            let (lap, _) = round(i);
            let t = TAU * lap * 2.0 + FRAC_PI_2 * k as f64;
            let (a, b) = (long * t.cos(), short * t.sin());
            let (u, v) = site.axis;
            let heading = v.atan2(u) + (long * t.sin()).atan2(short * t.cos());
            pose(
                site.cx + a * u - b * v,
                f64::from(floor) + 1.56,
                site.cz + a * v + b * u,
                heading,
                0.0,
            )
        });
        part(&mut ride, &item, &poses, 4, 0, Some(seat(1.38)));
    }
    ride
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::coordinate_system::cartesian::XZBBox;
    use crate::floodfill_cache::CoordinateBitmap;
    use std::collections::HashSet;

    fn at_park(test: impl FnOnce(&Placement)) {
        let bounds = XZBBox::rect_from_min_max(-160, -160, 160, 160).unwrap();
        let mask = CoordinateBitmap::new(&bounds);
        let site = Site {
            cx: -12.5,
            cz: 28.5,
            axis: (0.6, 0.8),
            long: 0.0,
            short: 0.0,
            cells: Vec::new(),
        };
        test(&Placement {
            source: (1, 42),
            site: &site,
            own: &HashSet::new(),
            colours: (RED_CONCRETE, WHITE_CONCRETE),
            tagged: None,
            seed: 7,
            height: None,
            scale: 1.0,
            footprints: &mask,
            road_mask: &mask,
        });
    }

    #[test]
    fn gondolas_remain_upright_and_stop_at_the_platform() {
        at_park(|p| {
            for (r, hub, gap, observation) in [
                (6.0, 12.0, 2.0, false),
                (17.0, 23.0, 2.0, false),
                (60.0, 68.5, 3.0, true),
            ] {
                let ride = wheel(p, r, hub, gap, observation);
                let seats: Vec<_> = ride
                    .parts
                    .iter()
                    .filter(|part| part.seat.is_some())
                    .collect();
                let poses = &seats[0].poses;
                let phases: HashSet<_> = seats.iter().map(|s| s.phase).collect();
                assert_eq!(phases.len(), seats.len());
                assert!(seats.iter().all(|part| Arc::ptr_eq(&part.poses, poses)));
                assert!(poses[..=8].iter().all(|p| p == &poses[0]));
                assert!(
                    (poses[0].x - p.site.cx).abs() < 1e-8 && (poses[0].z - p.site.cz).abs() < 1e-8
                );
                assert!((2.9..=3.5).contains(&poses[0].y));
                let radius = r + if observation { 4.0 } else { 0.0 };
                let centre_y = poses[0].y + radius;
                for pose in poses.iter() {
                    assert_eq!(pose.rotation, poses[0].rotation);
                    let d = (pose.x - p.site.cx).hypot(pose.z - p.site.cz);
                    assert!((d.hypot(pose.y - centre_y) - radius).abs() < 1e-8);
                    assert!(pose.y >= poses[0].y - 1e-8);
                }
            }
        });
    }

    #[test]
    fn tower_brakes_before_touchdown_and_ship_stays_on_its_pivot() {
        at_park(|p| {
            let drop = tower(p, 0, 140, 2);
            let seats = &drop.parts[0].poses;
            assert_eq!(seats[0], *seats.last().unwrap());
            assert!(seats.iter().all(|p| (1.72..=137.73).contains(&p.y)));
            let fall: Vec<_> = seats
                .windows(2)
                .map(|p| p[0].y - p[1].y)
                .filter(|v| *v > 0.0)
                .collect();
            assert!(fall[0] < 0.1 && *fall.last().unwrap() < 0.2 && fall.iter().any(|v| *v > 3.0));
            let galleon = ship(p, 16.0, 3.0, 13.6, 0);
            for pose in galleon.parts[0].poses.iter() {
                let d = (pose.x - p.site.cx).hypot(pose.z - p.site.cz);
                assert!((d.hypot(13.6 - pose.y) - 10.35).abs() < 1e-8);
            }
        });
    }

    /// Walk in from outside the park fence without jumping. Ignore the display
    /// model, as Minecraft does. Require a clear ray to the middle of the hitbox
    /// within three blocks of a standing survival player's eyes.
    fn can_board(editor: &crate::world_editor::WorldEditor, part: &Part) -> bool {
        let p = part.poses[part.phase];
        let seat = part.seat.unwrap();
        let target = [p.x, p.y + seat.offset + seat.height * 0.5, p.z];
        let mut todo = vec![(-12_i32, -12_i32)];
        let mut visited = HashSet::new();
        let clear = |x, y, z| matches!(editor.get_block_absolute(x, y, z), None | Some(AIR));
        while let Some((x, z)) = todo.pop() {
            if x.abs() > 12 || z.abs() > 12 || !visited.insert((x, z)) {
                continue;
            }
            let floor = match editor.get_block_absolute(x, 1, z) {
                None | Some(AIR) => 1.0,
                Some(SMOOTH_STONE_SLAB) => 1.5,
                _ => continue,
            };
            if !clear(x, 2, z) || !clear(x, 3, z) {
                continue;
            }
            let eye = [f64::from(x) + 0.5, floor + 1.62, f64::from(z) + 0.5];
            let ray = [0, 1, 2].map(|i| target[i] - eye[i]);
            if ray[0].abs().max(ray[2].abs()) > seat.width * 0.5 + 0.3
                && ray.iter().map(|d| d * d).sum::<f64>() < 2.95 * 2.95
                && (1..=24).all(|k| {
                    let [x, y, z] =
                        [0, 1, 2].map(|i| (eye[i] + ray[i] * f64::from(k) / 24.0).floor() as i32);
                    clear(x, y, z)
                })
            {
                return true;
            }
            todo.extend([(x - 1, z), (x + 1, z), (x, z - 1), (x, z + 1)]);
        }
        false
    }

    #[test]
    fn survival_can_walk_to_and_board_the_wheels_and_swing_chairs() {
        use crate::datapack::RideMap;
        use crate::element_processing::building_test_support::test_editor;
        let area = XZBBox::rect_from_min_max(-80, -80, 80, 80).unwrap();
        let mask = CoordinateBitmap::new(&area);
        let site = Site {
            cx: 0.5,
            cz: 0.5,
            axis: (1.0, 0.0),
            long: 0.0,
            short: 0.0,
            cells: vec![],
        };
        for height in [38.0, 135.0, 12.0, 60.0] {
            let p = Placement {
                source: (1, 1),
                site: &site,
                own: &HashSet::new(),
                colours: (RED_CONCRETE, WHITE_CONCRETE),
                tagged: None,
                seed: 37,
                height: Some(height),
                scale: 1.0,
                footprints: &mask,
                road_mask: &mask,
            };
            let mut editor = test_editor(&area);
            let map = Arc::new(RideMap::new(&area));
            editor.set_rides(Arc::clone(&map));
            let ride = if height == 12.0 {
                super::super::swing_ride(&mut editor, &p);
                swings(&p, 0, 4.95, 11.08, 0.0)
            } else if height == 60.0 {
                super::super::star_flyer(&mut editor, &p);
                swings(&p, 0, 5.7, 8.15, 47.0)
            } else {
                super::super::big_wheel(&mut editor, &p);
                if height == 38.0 {
                    wheel(&p, 17.0, 23.0, 2.0, false)
                } else {
                    wheel(&p, 60.0, 68.5, 3.0, true)
                }
            };
            assert!(!map.finish(&mut Vec::new()).is_empty());
            let seats: Vec<_> = ride
                .parts
                .iter()
                .filter(|s| s.seat.is_some() && s.phase == 0)
                .collect();
            assert!(!seats.is_empty());
            for seat in seats {
                assert!(can_board(&editor, seat), "height={height}");
                // Sweep the width of the rider at seat and eye height along the
                // entire path, including past both legs and the central axle.
                for pose in seat.poses.iter() {
                    for dx in [-0.3, 0.3] {
                        for dz in [-0.3, 0.3] {
                            for dy in [0.0, 1.02] {
                                let at = [pose.x + dx, pose.y + dy, pose.z + dz]
                                    .map(|v| v.floor() as i32);
                                let block = editor.get_block_absolute(at[0], at[1], at[2]);
                                assert!(
                                    matches!(block, None | Some(AIR)),
                                    "height={height}, block={block:?} at {at:?}"
                                );
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn all_rides_board_at_rest_and_use_legal_item_geometry() {
        at_park(|p| {
            for ride in [
                wheel(p, 75.0, 83.5, 3.0, true),
                ship(p, 26.0, 3.0, 19.6, 0),
                tower(p, 0, 40, 1),
                spin(p, 0, 7.0, Kind::Carousel),
                spin(p, 0, 8.0, Kind::Teacups),
                spin(p, 0, 8.0, Kind::Spinner),
                swings(p, 0, 5.7, 8.15, 117.0),
                swings(p, 0, 5.0, 11.0, 0.0),
                dodgems(p, 0, 5.25, 2.25),
            ] {
                assert!(ride.parts.iter().any(|part| part.seat.is_some()));
                for part in &ride.parts {
                    assert!(part.scale > 0.0 && part.scale.is_finite());
                    assert!(part.phase < part.poses.len());
                    let id = part.model.strip_prefix("arnis:").unwrap();
                    for name in ["items", "models/item"] {
                        let filename = format!("assets/arnis/{name}/{id}.json");
                        assert!(ride.assets.iter().any(|(path, _)| path == &filename));
                    }
                    if part.seat.is_some() {
                        assert!(part.poses[0].y < 4.0);
                        assert_eq!(part.poses[0], part.poses[1]);
                        assert!(part.poses.iter().any(|p| *p != part.poses[0]));
                    }
                    for p in part.poses.iter() {
                        assert!(p.y >= 1.0 && p.x.is_finite() && p.z.is_finite());
                        assert!((p.rotation.iter().map(|v| v * v).sum::<f64>() - 1.0).abs() < 1e-8);
                    }
                }
                for (file, bytes) in &ride.assets {
                    if !file.contains("/models/") {
                        continue;
                    }
                    let model: serde_json::Value = serde_json::from_slice(bytes).unwrap();
                    for element in model["elements"].as_array().unwrap() {
                        for axis in 0..3 {
                            let lo = element["from"][axis].as_f64().unwrap();
                            let hi = element["to"][axis].as_f64().unwrap();
                            assert!(lo >= -16.0 && hi <= 32.0 && lo < hi, "{file}: {lo}..{hi}");
                        }
                        if let Some(a) = element["rotation"]["angle"].as_f64() {
                            assert!([-45.0, -22.5, 22.5, 45.0].contains(&a));
                        }
                    }
                }
            }
        });
    }
}
