//! Per-aircraft data for the player controls in `function/trains/flight`.
//! A pilot steers the existing display and seats. The rest of the timetable keeps
//! running, so an unmanned field needs no extra entities, chunk tickets or simulation.

use super::plane_bodies::Airframe;
use crate::coordinate_system::cartesian::XZBBoxRect;
use serde_json::json;
use std::fmt::Write;

/// The pilot refreshes a claim every tick. A timetable step consumes it every second
/// tick. A missed refresh (including a disconnect or a chunk unloading) hands the
/// aircraft back without leaving a permanent hole in the schedule.
pub(super) fn pause(c: usize) -> String {
    format!(
        "execute if score #f{c} arnis.train matches 1 run return run scoreboard players set #f{c} arnis.train 2\n\
         execute if score #f{c} arnis.train matches 2 run function arnis:trains/return {{c:{c}}}\n\
         execute if score #f{c} arnis.train matches 2 run return 0\n"
    )
}

/// Speed in cm/s, plus the distance in blocks each cm/s covers in one collision
/// check. Split the fastest move into checks less than a block apart, even at 3:1.
fn step(frame: Airframe, size: f64) -> (u32, f64) {
    let count = (frame.handling().max_mps * size / 20.0 / 0.95).ceil() as u32;
    (count, size / (2000.0 * f64::from(count)))
}

/// Keep the gear down and wings level until the low wingtip can clear a full bank.
fn clearance(frame: Airframe, size: f64) -> i32 {
    let span = frame.size_m().1 * size;
    (span * 0.5 * 20.0_f64.to_radians().sin()).ceil().max(3.0) as i32
}

/// Keep the same model field as the timetable. The legacy layer maps both to
/// the two custom model numbers that the 1.21.2–3 gear functions need.
pub(super) fn write_plane(
    network: &mut String,
    c: usize,
    frame: Airframe,
    door: &str,
    model: &str,
    size: f64,
) {
    let h = frame.handling();
    let (steps, distance) = step(frame, size);
    let (seats, eye) = frame.seats_m();
    // Keep the low probe above the runway on the last 6.5 degrees of the
    // approach. On the ground the cockpit can reach a one-block rise before
    // the main wheels do, particularly on the light plane and business jet.
    let foot = (eye * size - 1.0).max(0.4);
    let taxi = foot.max(1.05);
    let _ = writeln!(
        network,
        "data modify storage arnis:flight p{c} set value {{c:{c},d:\"{door}\"{model},takeoff:{},stall:{},glide:{},max:{},gas:{},brake:{},turn:{},steps:{steps},distance:{distance:.10}d,scale:{},seat:{:.3}d,eye:{:.3}d,foot:{foot:.3}d,taxi:{taxi:.3}d,flare:{:.3}d,tail:{:.3}d,wing:{:.3}d,clearance:{}}}",
        (h.takeoff_mps * 100.0).round() as i32,
        (h.takeoff_mps * 75.0).round() as i32,
        (h.takeoff_mps * 50.0).round() as i32,
        (h.max_mps * 100.0).round() as i32,
        (h.accel_mps2 * 5.0).round() as i32,
        (h.brake_mps2 * 5.0).round() as i32,
        h.turn_dps.round() as i32,
        (size * 1000.0).round() as i32,
        f64::from(seats[0]) * size,
        (eye * size).max(1.62),
        (f64::from(seats[0]) * size * 0.25).max(6.0),
        -frame.reach_m().1 * size * 0.9,
        frame.size_m().1 * size * 0.40,
        clearance(frame, size),
    );
}

pub(super) fn install(
    network: &mut String,
    out: &mut Vec<(String, String)>,
    world: XZBBoxRect,
    has_planes: bool,
) {
    if has_planes {
        // Smoothly bank up to 20° about the fuselage. Only the model rolls, keeping
        // the rider's view level. Steering input ranges from -5 through 5.
        let roll = (-5..=5)
            .map(|bank| {
                let half = (f64::from(bank) * 2.0).to_radians();
                format!("[0f,0f,{:.6}f,{:.6}f]", half.sin(), half.cos())
            })
            .collect::<Vec<_>>()
            .join(",");
        let _ = writeln!(
            network,
            "data modify storage arnis:flight roll set value [{roll}]\n\
             scoreboard players set #planes arnis.train 1"
        );
    }
    // A location check tests the prospective position. An entity selector would
    // test the position before the move and could strand a plane beyond the edge.
    // The game resolves predicates at load even when the network has no planes.
    for (overlay, field) in [("", "condition"), ("ov121/", "type")] {
        out.push((
            format!("{overlay}data/arnis/predicate/flight/inside.json"),
            json!({
                (field): "minecraft:location_check",
                "predicate": { "position": {
                    "x": {"min":world.min().x, "max":f64::from(world.max().x) + 0.999},
                    "y": {"min":crate::world_editor::min_y() + 1, "max":crate::world_editor::world_max_y() - 1},
                    "z": {"min":world.min().z, "max":f64::from(world.max().z) + 0.999}
                }}
            })
            .to_string(),
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::element_processing::plane_bodies::ALL;

    #[test]
    fn the_cockpit_clears_a_step_before_the_wheels_but_still_checks_low_in_flight() {
        let clear = include_str!(
            "../../assets/minecraft/datapack_extras/data/arnis/function/trains/flight/clear.mcfunction"
        );
        assert!(clear.contains("if score #ground arnis.train matches 1 positioned ^ ^$(taxi)"));
        assert!(clear.contains("unless score #ground arnis.train matches 1 positioned ^ ^$(foot)"));
        for frame in ALL {
            for size in [0.4, 1.0, 3.0] {
                let mut network = String::new();
                write_plane(&mut network, 0, frame, "test", "", size);
                let height = |key: &str| {
                    network
                        .split_once(key)
                        .unwrap()
                        .1
                        .split_once('d')
                        .unwrap()
                        .0
                        .parse::<f64>()
                        .unwrap()
                };
                let foot = height(",foot:");
                let taxi = height(",taxi:");
                assert!(height(",seat:") > 0.0);
                assert!(taxi > 1.0 && taxi < height(",eye:"));
                assert_eq!(taxi, foot.max(1.05));
                assert!((foot - (frame.seats_m().1 * size - 1.0).max(0.4)).abs() < 0.001);
            }
        }
    }

    #[test]
    fn every_plane_can_rotate_and_stop_with_room_to_spare() {
        for frame in ALL {
            let h = frame.handling();
            assert!(h.max_mps > h.takeoff_mps);
            let acceleration = h.takeoff_mps.powi(2) / (2.0 * h.accel_mps2);
            let braking = h.max_mps.powi(2) / (2.0 * h.brake_mps2);
            assert!(acceleration + braking < frame.runway_m().0);
            for size in [0.4, 1.0, 3.0] {
                let wing_drop = frame.size_m().1 * size * 0.5 * 20.0_f64.to_radians().sin();
                assert!(f64::from(clearance(frame, size)) >= wing_drop.max(3.0));
                let (steps, distance) = step(frame, size);
                let check = distance * h.max_mps * 100.0;
                assert!((1..=9).contains(&steps) && check < 1.0);
                assert!((check * f64::from(steps) * 20.0 - h.max_mps * size).abs() < 1e-8);
            }
        }
    }
}
