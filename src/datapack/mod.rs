//! Optional gameplay extras, shipped as one Java data pack inside the world.
//!
//! The base layer targets 1.21.4, or 1.21.1 for a world written for it (see `legacy`). Later
//! versions renamed or added what some features need, so overlays carry those files per pack
//! format: 71 (1.21.5) the advancement background id, 80 (1.21.6) dialogs and the outbreak, 88
//! (1.21.9) mannequins, 101 (26.1) the world clock, 107 (26.2) namespaced entity predicates and
//! 121 (26.3) typed conditions. A tag that names a function which failed to load is dropped
//! whole, so every function an overlay replaces also exists, as a stub if need be, in the base
//! layer.

mod dialogs;
pub mod disasters;
pub mod discoveries;
mod resources;
pub(crate) mod rides;

use crate::args::Args;
use crate::celestial::CelestialBody;
use crate::world_editor::WorldFormat;
use discoveries::{CriteriaSchema, Place};
use serde_json::{json, Value};
use std::fs;
use std::path::Path;

pub const PACK_NAME: &str = "arnis_extras";

const BASE_FORMAT: u32 = 61;
const MAX_FORMAT: u32 = i32::MAX as u32;
/// Pack format each overlay starts at; later entries win where they overlap.
const OVERLAYS: [(u32, &str); 6] = [
    (71, "ov71"),
    (80, "ov80"),
    (88, "ov88"),
    (101, "ov101"),
    (107, "ov107"),
    (121, "ov121"),
];
const MAX_DESTINATIONS: usize = 20;
/// Above any build height, so the search starts at the top.
const TOP_SEARCH_Y: i32 = 4096;

macro_rules! static_files {
    ($($path:literal),* $(,)?) => {
        &[$(($path, include_bytes!(concat!("../../assets/minecraft/datapack_extras/", $path)) as &[u8])),*]
    };
}

mod legacy;
pub use legacy::Legacy;

const CORE: &[(&str, &[u8])] = static_files![
    "data/arnis/function/load.mcfunction",
    "data/arnis/function/util/daytime.mcfunction",
    "data/arnis/function/util/ground.mcfunction",
    "data/arnis/function/util/ground_step.mcfunction",
    "ov101/data/arnis/function/util/daytime.mcfunction",
];

const GRAVITY: &[(&str, &[u8])] = static_files![
    "data/arnis/function/gravity/load.mcfunction",
    "data/arnis/function/gravity/tick.mcfunction",
    "data/arnis/function/gravity/sweep.mcfunction",
];

const TRAFFIC: &[(&str, &[u8])] = static_files![
    "data/arnis/function/traffic/load.mcfunction",
    "data/arnis/function/traffic/tick.mcfunction",
    "data/arnis/function/traffic/car/red.mcfunction",
    "data/arnis/function/traffic/car/amber.mcfunction",
    "data/arnis/function/traffic/car/green.mcfunction",
    "data/arnis/function/traffic/car/red_amber.mcfunction",
    "data/arnis/function/traffic/walk/red.mcfunction",
    "data/arnis/function/traffic/walk/green.mcfunction",
    "data/arnis/function/traffic/catch_up.mcfunction",
    "data/arnis/function/traffic/switched.mcfunction",
    "data/arnis/function/traffic/phase/a_go.mcfunction",
    "data/arnis/function/traffic/phase/a_amber.mcfunction",
    "data/arnis/function/traffic/phase/a_stop.mcfunction",
    "data/arnis/function/traffic/phase/a_ready.mcfunction",
    "data/arnis/function/traffic/phase/a_walk_end.mcfunction",
    "data/arnis/function/traffic/phase/b_go.mcfunction",
    "data/arnis/function/traffic/phase/b_amber.mcfunction",
    "data/arnis/function/traffic/phase/b_stop.mcfunction",
    "data/arnis/function/traffic/phase/b_ready.mcfunction",
    "data/arnis/function/traffic/phase/b_walk_end.mcfunction",
];

const MENU: &[(&str, &[u8])] = static_files![
    "data/arnis/function/menu/load.mcfunction",
    "data/arnis/function/menu/tick.mcfunction",
    "data/arnis/function/menu/second.mcfunction",
    "data/arnis/function/menu/travel.mcfunction",
    "data/arnis/function/menu/go.mcfunction",
];

const CARS: &[(&str, &[u8])] = static_files![
    "data/arnis/function/cars/load.mcfunction",
    "data/arnis/function/cars/tick.mcfunction",
    "data/arnis/function/cars/drive.mcfunction",
    "data/arnis/function/cars/step.mcfunction",
    "data/arnis/function/cars/start.mcfunction",
    "data/arnis/function/cars/probe.mcfunction",
    "data/arnis/function/cars/sweep.mcfunction",
    "data/arnis/function/cars/fall.mcfunction",
    "data/arnis/function/cars/down.mcfunction",
    "data/arnis/function/cars/carry.mcfunction",
    "data/arnis/function/cars/claim.mcfunction",
    "data/arnis/function/cars/wheel/parking.mcfunction",
    "data/arnis/function/cars/wheel/face.mcfunction",
    "data/arnis/function/cars/wheel/open.mcfunction",
    "data/arnis/function/cars/wheel/unpark.mcfunction",
    "data/arnis/function/cars/move.mcfunction",
    "data/arnis/function/cars/arrive.mcfunction",
    "data/arnis/function/cars/target.mcfunction",
    "data/arnis/function/cars/turn.mcfunction",
    "data/arnis/function/cars/pick.mcfunction",
    "data/arnis/function/cars/despawn.mcfunction",
    "data/arnis/function/cars/cap.mcfunction",
    "data/arnis/function/cars/light.mcfunction",
    "data/arnis/function/cars/crossing.mcfunction",
    "data/arnis/function/cars/gate.mcfunction",
    "data/arnis/function/cars/gate_crossing.mcfunction",
    "data/arnis/function/cars/gated.mcfunction",
    "data/arnis/function/cars/brake_lights.mcfunction",
    "data/arnis/function/cars/brake_switch.mcfunction",
    "data/arnis/function/cars/enter.mcfunction",
    "data/arnis/function/cars/respawn.mcfunction",
    "data/arnis/function/cars/respawn_near.mcfunction",
    "data/arnis/function/cars/respawn_try.mcfunction",
    "data/arnis/function/cars/respawn_cell.mcfunction",
    "data/arnis/function/cars/respawn_spot.mcfunction",
    "data/arnis/function/cars/respawn_lane.mcfunction",
    "data/arnis/function/cars/respawn_at.mcfunction",
    "data/arnis/function/cars/respawn_count.mcfunction",
    "data/arnis/function/cars/respawn_colour.mcfunction",
    "data/arnis/function/cars/respawn_body.mcfunction",
    "data/arnis/function/cars/respawn_settle.mcfunction",
    "data/arnis/function/cars/board.mcfunction",
    "data/arnis/function/cars/board_car.mcfunction",
    "data/arnis/function/cars/seat_take.mcfunction",
    "data/arnis/function/cars/seat_new.mcfunction",
    "data/arnis/function/cars/seat_move.mcfunction",
    "data/arnis/function/cars/seat_free.mcfunction",
    "data/arnis/function/cars/seat_check.mcfunction",
    "data/arnis/function/cars/watch.mcfunction",
    "data/arnis/advancement/cars/board.json",
];

const TRAINS: &[(&str, &[u8])] = static_files![
    "data/arnis/function/trains/load.mcfunction",
    "data/arnis/function/trains/tick.mcfunction",
    "data/arnis/function/trains/drive.mcfunction",
    "data/arnis/function/trains/when.mcfunction",
    "data/arnis/function/trains/near.mcfunction",
    "data/arnis/function/trains/near_at.mcfunction",
    "data/arnis/function/trains/near_test.mcfunction",
    "data/arnis/function/trains/wrap.mcfunction",
    "data/arnis/function/trains/car.mcfunction",
    "data/arnis/function/trains/at.mcfunction",
    "data/arnis/function/trains/put.mcfunction",
    "data/arnis/function/trains/part.mcfunction",
    "data/arnis/function/trains/gone_low.mcfunction",
    "data/arnis/function/trains/gone_high.mcfunction",
    "data/arnis/function/trains/gone.mcfunction",
    "data/arnis/function/trains/gone_at.mcfunction",
    "data/arnis/function/trains/sweep.mcfunction",
    "data/arnis/function/trains/board.mcfunction",
    "data/arnis/function/trains/board_plane.mcfunction",
    "data/arnis/function/trains/park.mcfunction",
    "data/arnis/function/trains/return.mcfunction",
    "data/arnis/tags/block/airspace.json",
    "data/arnis/function/trains/flight/bank.mcfunction",
    "data/arnis/function/trains/flight/blocked.mcfunction",
    "data/arnis/function/trains/flight/check.mcfunction",
    "data/arnis/function/trains/flight/clear.mcfunction",
    "data/arnis/function/trains/flight/find.mcfunction",
    "data/arnis/function/trains/flight/fly.mcfunction",
    "data/arnis/function/trains/flight/hud.mcfunction",
    "data/arnis/function/trains/flight/leave.mcfunction",
    "data/arnis/function/trains/flight/load.mcfunction",
    "data/arnis/function/trains/flight/move.mcfunction",
    "data/arnis/function/trains/flight/parachute.mcfunction",
    "data/arnis/function/trains/flight/pilot.mcfunction",
    "data/arnis/function/trains/flight/place.mcfunction",
    "data/arnis/function/trains/flight/power.mcfunction",
    "data/arnis/function/trains/flight/roll.mcfunction",
    "data/arnis/function/trains/flight/seat.mcfunction",
    "data/arnis/function/trains/flight/start.mcfunction",
    "data/arnis/function/trains/flight/steer.mcfunction",
    "data/arnis/function/trains/flight/step.mcfunction",
    "data/arnis/function/trains/flight/tick.mcfunction",
    "data/arnis/function/trains/flight/touch.mcfunction",
    "data/arnis/function/trains/air.mcfunction",
    "data/arnis/function/trains/air_at.mcfunction",
    "data/arnis/function/trains/air_put.mcfunction",
    "data/arnis/function/trains/air_part.mcfunction",
    "data/arnis/function/trains/air_gear0.mcfunction",
    "data/arnis/function/trains/air_gear1.mcfunction",
    "data/arnis/function/trains/watch.mcfunction",
    "data/arnis/function/trains/watch_at.mcfunction",
];

/// The level crossings' functions; `check`, `boom` and one per crossing are generated.
const CROSSINGS: &[(&str, &[u8])] = static_files![
    "data/arnis/function/xing/load.mcfunction",
    "data/arnis/function/xing/tick.mcfunction",
    "data/arnis/function/xing/drive.mcfunction",
    "data/arnis/function/xing/catch_up.mcfunction",
    "data/arnis/function/xing/changed.mcfunction",
    "data/arnis/function/xing/apply.mcfunction",
    "data/arnis/function/xing/dark.mcfunction",
    "data/arnis/function/xing/flash.mcfunction",
];

const WALK: &[(&str, &[u8])] = static_files![
    "data/arnis/function/walk/aim.mcfunction",
    "data/arnis/function/walk/aim_at.mcfunction",
    "data/arnis/function/walk/along.mcfunction",
    "data/arnis/function/walk/arrive.mcfunction",
    "data/arnis/function/walk/blocked.mcfunction",
    "data/arnis/function/walk/body.mcfunction",
    "data/arnis/function/walk/carry.mcfunction",
    "data/arnis/function/walk/cell.mcfunction",
    "data/arnis/function/walk/chance.mcfunction",
    "data/arnis/function/walk/company.mcfunction",
    "data/arnis/function/walk/dress.mcfunction",
    "data/arnis/function/walk/drive.mcfunction",
    "data/arnis/function/walk/enter.mcfunction",
    "data/arnis/function/walk/enter_at.mcfunction",
    "data/arnis/function/walk/face.mcfunction",
    "data/arnis/function/walk/go.mcfunction",
    "data/arnis/function/walk/gone.mcfunction",
    "data/arnis/function/walk/hold.mcfunction",
    "data/arnis/function/walk/kerb.mcfunction",
    "data/arnis/function/walk/lead.mcfunction",
    "data/arnis/function/walk/legs.mcfunction",
    "data/arnis/function/walk/light.mcfunction",
    "data/arnis/function/walk/linger.mcfunction",
    "data/arnis/function/walk/load.mcfunction",
    "data/arnis/function/walk/look.mcfunction",
    "data/arnis/function/walk/near.mcfunction",
    "data/arnis/function/walk/next.mcfunction",
    "data/arnis/function/walk/octagon.mcfunction",
    "data/arnis/function/walk/onto.mcfunction",
    "data/arnis/function/walk/pace.mcfunction",
    "data/arnis/function/walk/pick.mcfunction",
    "data/arnis/function/walk/pick_at.mcfunction",
    "data/arnis/function/walk/place.mcfunction",
    "data/arnis/function/walk/rail.mcfunction",
    "data/arnis/function/walk/rail_hold.mcfunction",
    "data/arnis/function/walk/rail_open.mcfunction",
    "data/arnis/function/walk/reach.mcfunction",
    "data/arnis/function/walk/respawn.mcfunction",
    "data/arnis/function/walk/settle.mcfunction",
    "data/arnis/function/walk/slow.mcfunction",
    "data/arnis/function/walk/snap.mcfunction",
    "data/arnis/function/walk/spot.mcfunction",
    "data/arnis/function/walk/spot_at.mcfunction",
    "data/arnis/function/walk/step.mcfunction",
    "data/arnis/function/walk/tick.mcfunction",
    "data/arnis/function/walk/try.mcfunction",
    "data/arnis/function/walk/turn.mcfunction",
    "data/arnis/function/walk/turn_at.mcfunction",
    "data/arnis/function/walk/turn_back.mcfunction",
    "data/arnis/function/walk/turn_back_at.mcfunction",
    "data/arnis/function/walk/turn_back_to.mcfunction",
    "data/arnis/function/walk/wear.mcfunction",
    "ov88/data/arnis/function/walk/body.mcfunction",
    "ov88/data/arnis/function/walk/dress.mcfunction",
];

const OUTBREAK: &[(&str, &[u8])] = static_files![
    "data/arnis/function/outbreak/load.mcfunction",
    "data/arnis/function/outbreak/tick.mcfunction",
    "data/arnis/function/outbreak/unsupported.mcfunction",
    "ov80/data/arnis/function/outbreak/load.mcfunction",
    "ov80/data/arnis/function/outbreak/tick.mcfunction",
    "ov80/data/arnis/function/outbreak/second.mcfunction",
    "ov80/data/arnis/function/outbreak/running.mcfunction",
    "ov80/data/arnis/function/outbreak/start.mcfunction",
    "ov80/data/arnis/function/outbreak/stop.mcfunction",
    "ov80/data/arnis/function/outbreak/clear.mcfunction",
    "ov80/data/arnis/function/outbreak/control.mcfunction",
    "ov80/data/arnis/function/outbreak/intro.mcfunction",
    "ov80/data/arnis/function/outbreak/night_start.mcfunction",
    "ov80/data/arnis/function/outbreak/dawn.mcfunction",
    "ov80/data/arnis/function/outbreak/dawn_check.mcfunction",
    "ov80/data/arnis/function/outbreak/no_sleep.mcfunction",
    "ov80/data/arnis/function/outbreak/time_set.mcfunction",
    "ov80/data/arnis/function/outbreak/sweep.mcfunction",
    "ov80/data/arnis/function/outbreak/infect.mcfunction",
    "ov80/data/arnis/function/outbreak/infect_at.mcfunction",
    "ov80/data/arnis/function/outbreak/victory.mcfunction",
    "ov80/data/arnis/function/outbreak/fireworks.mcfunction",
    "ov80/data/arnis/function/outbreak/wave/budget.mcfunction",
    "ov80/data/arnis/function/outbreak/wave/budget_set.mcfunction",
    "ov80/data/arnis/function/outbreak/wave/budget_endless.mcfunction",
    "ov80/data/arnis/function/outbreak/wave/second.mcfunction",
    "ov80/data/arnis/function/outbreak/wave/spawn_batch.mcfunction",
    "ov80/data/arnis/function/outbreak/wave/spawn_one.mcfunction",
    "ov80/data/arnis/function/outbreak/wave/spot.mcfunction",
    "ov80/data/arnis/function/outbreak/wave/pick.mcfunction",
    "ov80/data/arnis/function/outbreak/wave/pick_2.mcfunction",
    "ov80/data/arnis/function/outbreak/wave/pick_3.mcfunction",
    "ov80/data/arnis/function/outbreak/wave/pick_4.mcfunction",
    "ov80/data/arnis/function/outbreak/wave/pick_5.mcfunction",
    "ov80/data/arnis/function/outbreak/wave/summon.mcfunction",
    "ov80/data/arnis/function/outbreak/wave/cleared.mcfunction",
    "ov80/data/arnis/function/outbreak/mob/setup.mcfunction",
    "ov80/data/arnis/function/outbreak/mob/brute.mcfunction",
    "ov80/data/arnis/function/outbreak/mob/turned.mcfunction",
    "ov80/data/arnis/function/outbreak/drop/spawn.mcfunction",
    "ov80/data/arnis/function/outbreak/drop/place.mcfunction",
    "ov80/data/arnis/function/outbreak/drop/land.mcfunction",
    "ov80/data/arnis/function/outbreak/drop/beacon.mcfunction",
    "ov80/data/arnis/function/outbreak/drop/remove.mcfunction",
    "ov80/data/arnis/function/outbreak/boss/spawn.mcfunction",
    "ov80/data/arnis/function/outbreak/boss/place.mcfunction",
    "ov80/data/arnis/function/outbreak/boss/spot.mcfunction",
    "ov80/data/arnis/function/outbreak/boss/rise.mcfunction",
    "ov80/data/arnis/function/outbreak/boss/setup.mcfunction",
    "ov80/data/arnis/function/outbreak/boss/second.mcfunction",
    "ov80/data/arnis/function/outbreak/boss/minions.mcfunction",
    "ov80/data/arnis/function/outbreak/boss/heart.mcfunction",
    "ov80/data/arnis/function/outbreak/hud/update.mcfunction",
    "ov80/data/arnis/function/outbreak/hud/day.mcfunction",
    "ov80/data/arnis/function/outbreak/hud/night.mcfunction",
    "ov80/data/arnis/loot_table/outbreak/infected_head.json",
    "ov80/data/arnis/loot_table/outbreak/supply_drop.json",
    "ov121/data/arnis/loot_table/outbreak/infected_head.json",
    "ov121/data/arnis/loot_table/outbreak/supply_drop.json",
];

const DISASTERS: &[(&str, &[u8])] = static_files![
    "data/arnis/function/disaster/load.mcfunction",
    "data/arnis/function/disaster/tick.mcfunction",
    "data/arnis/function/disaster/unsupported.mcfunction",
    "ov80/data/arnis/function/disaster/active.mcfunction",
    "ov80/data/arnis/function/disaster/active_tick.mcfunction",
    "ov80/data/arnis/function/disaster/bag/refill.mcfunction",
    "ov80/data/arnis/function/disaster/bag/roll.mcfunction",
    "ov80/data/arnis/function/disaster/bag/take.mcfunction",
    "ov80/data/arnis/function/disaster/bag/text.mcfunction",
    "ov80/data/arnis/function/disaster/begin.mcfunction",
    "ov80/data/arnis/function/disaster/calm.mcfunction",
    "ov80/data/arnis/function/disaster/clear.mcfunction",
    "ov80/data/arnis/function/disaster/control.mcfunction",
    "ov80/data/arnis/function/disaster/end.mcfunction",
    "ov80/data/arnis/function/disaster/fireworks.mcfunction",
    "ov80/data/arnis/function/disaster/flood/boat.mcfunction",
    "ov80/data/arnis/function/disaster/flood/drowned.mcfunction",
    "ov80/data/arnis/function/disaster/flood/drowned_spot.mcfunction",
    "ov80/data/arnis/function/disaster/flood/level.mcfunction",
    "ov80/data/arnis/function/disaster/flood/second.mcfunction",
    "ov80/data/arnis/function/disaster/flood/start.mcfunction",
    "ov80/data/arnis/function/disaster/flood/stop.mcfunction",
    "ov80/data/arnis/function/disaster/flood/warn.mcfunction",
    "ov80/data/arnis/function/disaster/hail/fall.mcfunction",
    "ov80/data/arnis/function/disaster/hail/hit.mcfunction",
    "ov80/data/arnis/function/disaster/hail/rattle.mcfunction",
    "ov80/data/arnis/function/disaster/hail/second.mcfunction",
    "ov80/data/arnis/function/disaster/hail/start.mcfunction",
    "ov80/data/arnis/function/disaster/hail/stone.mcfunction",
    "ov80/data/arnis/function/disaster/hail/stone_z.mcfunction",
    "ov80/data/arnis/function/disaster/hail/stop.mcfunction",
    "ov80/data/arnis/function/disaster/hail/tick.mcfunction",
    "ov80/data/arnis/function/disaster/hud/active.mcfunction",
    "ov80/data/arnis/function/disaster/hud/calm.mcfunction",
    "ov80/data/arnis/function/disaster/hud/clock.mcfunction",
    "ov80/data/arnis/function/disaster/hud/status.mcfunction",
    "ov80/data/arnis/function/disaster/hud/timed.mcfunction",
    "ov80/data/arnis/function/disaster/hud/update.mcfunction",
    "ov80/data/arnis/function/disaster/hud/warn.mcfunction",
    "ov80/data/arnis/function/disaster/intro.mcfunction",
    "ov80/data/arnis/function/disaster/kaiju/act.mcfunction",
    "ov80/data/arnis/function/disaster/kaiju/aim.mcfunction",
    "ov80/data/arnis/function/disaster/kaiju/anywhere.mcfunction",
    "ov80/data/arnis/function/disaster/kaiju/attempt.mcfunction",
    "ov80/data/arnis/function/disaster/kaiju/beam.mcfunction",
    "ov80/data/arnis/function/disaster/kaiju/blast.mcfunction",
    "ov80/data/arnis/function/disaster/kaiju/charge.mcfunction",
    "ov80/data/arnis/function/disaster/kaiju/crash.mcfunction",
    "ov80/data/arnis/function/disaster/kaiju/gone.mcfunction",
    "ov80/data/arnis/function/disaster/kaiju/heartbeat.mcfunction",
    "ov80/data/arnis/function/disaster/kaiju/leave.mcfunction",
    "ov80/data/arnis/function/disaster/kaiju/look.mcfunction",
    "ov80/data/arnis/function/disaster/kaiju/mark.mcfunction",
    "ov80/data/arnis/function/disaster/kaiju/place.mcfunction",
    "ov80/data/arnis/function/disaster/kaiju/probe.mcfunction",
    "ov80/data/arnis/function/disaster/kaiju/rise.mcfunction",
    "ov80/data/arnis/function/disaster/kaiju/risen.mcfunction",
    "ov80/data/arnis/function/disaster/kaiju/second.mcfunction",
    "ov80/data/arnis/function/disaster/kaiju/seek.mcfunction",
    "ov80/data/arnis/function/disaster/kaiju/setup.mcfunction",
    "ov80/data/arnis/function/disaster/kaiju/sink.mcfunction",
    "ov80/data/arnis/function/disaster/kaiju/smash.mcfunction",
    "ov80/data/arnis/function/disaster/kaiju/spawn.mcfunction",
    "ov80/data/arnis/function/disaster/kaiju/start.mcfunction",
    "ov80/data/arnis/function/disaster/kaiju/steer.mcfunction",
    "ov80/data/arnis/function/disaster/kaiju/step.mcfunction",
    "ov80/data/arnis/function/disaster/kaiju/stop.mcfunction",
    "ov80/data/arnis/function/disaster/kaiju/tick.mcfunction",
    "ov80/data/arnis/function/disaster/kaiju/turn.mcfunction",
    "ov80/data/arnis/function/disaster/kaiju/walk.mcfunction",
    "ov80/data/arnis/function/disaster/load.mcfunction",
    "ov80/data/arnis/function/disaster/meteor/aim.mcfunction",
    "ov80/data/arnis/function/disaster/meteor/fly.mcfunction",
    "ov80/data/arnis/function/disaster/meteor/impact.mcfunction",
    "ov80/data/arnis/function/disaster/meteor/launch.mcfunction",
    "ov80/data/arnis/function/disaster/meteor/mark.mcfunction",
    "ov80/data/arnis/function/disaster/meteor/remains.mcfunction",
    "ov80/data/arnis/function/disaster/meteor/rock.mcfunction",
    "ov80/data/arnis/function/disaster/meteor/settle.mcfunction",
    "ov80/data/arnis/function/disaster/meteor/start.mcfunction",
    "ov80/data/arnis/function/disaster/meteor/stop.mcfunction",
    "ov80/data/arnis/function/disaster/meteor/tick.mcfunction",
    "ov80/data/arnis/function/disaster/meteor/volley.mcfunction",
    "ov80/data/arnis/function/disaster/next.mcfunction",
    "ov80/data/arnis/function/disaster/quake/branch.mcfunction",
    "ov80/data/arnis/function/disaster/quake/cave_in.mcfunction",
    "ov80/data/arnis/function/disaster/quake/crack.mcfunction",
    "ov80/data/arnis/function/disaster/quake/damage.mcfunction",
    "ov80/data/arnis/function/disaster/quake/debris.mcfunction",
    "ov80/data/arnis/function/disaster/quake/falling.mcfunction",
    "ov80/data/arnis/function/disaster/quake/fissure.mcfunction",
    "ov80/data/arnis/function/disaster/quake/fissure_at.mcfunction",
    "ov80/data/arnis/function/disaster/quake/fissures.mcfunction",
    "ov80/data/arnis/function/disaster/quake/foreshock.mcfunction",
    "ov80/data/arnis/function/disaster/quake/hit.mcfunction",
    "ov80/data/arnis/function/disaster/quake/sag.mcfunction",
    "ov80/data/arnis/function/disaster/quake/sag_at.mcfunction",
    "ov80/data/arnis/function/disaster/quake/second.mcfunction",
    "ov80/data/arnis/function/disaster/quake/shake.mcfunction",
    "ov80/data/arnis/function/disaster/quake/shatter.mcfunction",
    "ov80/data/arnis/function/disaster/quake/split.mcfunction",
    "ov80/data/arnis/function/disaster/quake/start.mcfunction",
    "ov80/data/arnis/function/disaster/quake/stop.mcfunction",
    "ov80/data/arnis/function/disaster/quake/tick.mcfunction",
    "ov80/data/arnis/function/disaster/quake/tremor.mcfunction",
    "ov80/data/arnis/function/disaster/quake/twig.mcfunction",
    "ov80/data/arnis/function/disaster/quake/veer.mcfunction",
    "ov80/data/arnis/function/disaster/running.mcfunction",
    "ov80/data/arnis/function/disaster/second.mcfunction",
    "ov80/data/arnis/function/disaster/sinkhole/aim.mcfunction",
    "ov80/data/arnis/function/disaster/sinkhole/arm.mcfunction",
    "ov80/data/arnis/function/disaster/sinkhole/attempt.mcfunction",
    "ov80/data/arnis/function/disaster/sinkhole/crack.mcfunction",
    "ov80/data/arnis/function/disaster/sinkhole/depth.mcfunction",
    "ov80/data/arnis/function/disaster/sinkhole/disc.mcfunction",
    "ov80/data/arnis/function/disaster/sinkhole/drop.mcfunction",
    "ov80/data/arnis/function/disaster/sinkhole/dust.mcfunction",
    "ov80/data/arnis/function/disaster/sinkhole/edge.mcfunction",
    "ov80/data/arnis/function/disaster/sinkhole/grow.mcfunction",
    "ov80/data/arnis/function/disaster/sinkhole/ring_n.mcfunction",
    "ov80/data/arnis/function/disaster/sinkhole/second.mcfunction",
    "ov80/data/arnis/function/disaster/sinkhole/seek.mcfunction",
    "ov80/data/arnis/function/disaster/sinkhole/start.mcfunction",
    "ov80/data/arnis/function/disaster/sinkhole/stop.mcfunction",
    "ov80/data/arnis/function/disaster/sinkhole/tick.mcfunction",
    "ov80/data/arnis/function/disaster/sinkhole/volley.mcfunction",
    "ov80/data/arnis/function/disaster/snow/ask.mcfunction",
    "ov80/data/arnis/function/disaster/snow/cold.mcfunction",
    "ov80/data/arnis/function/disaster/snow/drift.mcfunction",
    "ov80/data/arnis/function/disaster/snow/fall.mcfunction",
    "ov80/data/arnis/function/disaster/snow/flurry.mcfunction",
    "ov80/data/arnis/function/disaster/snow/narrow.mcfunction",
    "ov80/data/arnis/function/disaster/snow/near.mcfunction",
    "ov80/data/arnis/function/disaster/snow/need.mcfunction",
    "ov80/data/arnis/function/disaster/snow/pulse.mcfunction",
    "ov80/data/arnis/function/disaster/snow/second.mcfunction",
    "ov80/data/arnis/function/disaster/snow/settle.mcfunction",
    "ov80/data/arnis/function/disaster/snow/start.mcfunction",
    "ov80/data/arnis/function/disaster/snow/stop.mcfunction",
    "ov80/data/arnis/function/disaster/snow/tick.mcfunction",
    "ov80/data/arnis/function/disaster/snow/try.mcfunction",
    "ov80/data/arnis/function/disaster/snow/warn.mcfunction",
    "ov80/data/arnis/function/disaster/snow/widen.mcfunction",
    "ov80/data/arnis/function/disaster/start.mcfunction",
    "ov80/data/arnis/function/disaster/stop.mcfunction",
    "ov80/data/arnis/function/disaster/storm/arm.mcfunction",
    "ov80/data/arnis/function/disaster/storm/bolt.mcfunction",
    "ov80/data/arnis/function/disaster/storm/start.mcfunction",
    "ov80/data/arnis/function/disaster/storm/stop.mcfunction",
    "ov80/data/arnis/function/disaster/storm/strike.mcfunction",
    "ov80/data/arnis/function/disaster/storm/tick.mcfunction",
    "ov80/data/arnis/function/disaster/storm/try.mcfunction",
    "ov80/data/arnis/function/disaster/storm/volley.mcfunction",
    "ov80/data/arnis/function/disaster/sweep.mcfunction",
    "ov80/data/arnis/function/disaster/tick.mcfunction",
    "ov80/data/arnis/function/disaster/tornado/caught.mcfunction",
    "ov80/data/arnis/function/disaster/tornado/core.mcfunction",
    "ov80/data/arnis/function/disaster/tornado/debris.mcfunction",
    "ov80/data/arnis/function/disaster/tornado/debris_end.mcfunction",
    "ov80/data/arnis/function/disaster/tornado/debris_spawn.mcfunction",
    "ov80/data/arnis/function/disaster/tornado/fling.mcfunction",
    "ov80/data/arnis/function/disaster/tornado/goal.mcfunction",
    "ov80/data/arnis/function/disaster/tornado/lost.mcfunction",
    "ov80/data/arnis/function/disaster/tornado/place.mcfunction",
    "ov80/data/arnis/function/disaster/tornado/pull.mcfunction",
    "ov80/data/arnis/function/disaster/tornado/regoal.mcfunction",
    "ov80/data/arnis/function/disaster/tornado/spawn.mcfunction",
    "ov80/data/arnis/function/disaster/tornado/start.mcfunction",
    "ov80/data/arnis/function/disaster/tornado/stop.mcfunction",
    "ov80/data/arnis/function/disaster/tornado/swirl.mcfunction",
    "ov80/data/arnis/function/disaster/tornado/throw.mcfunction",
    "ov80/data/arnis/function/disaster/tornado/tick.mcfunction",
    "ov80/data/arnis/function/disaster/tsunami/level.mcfunction",
    "ov80/data/arnis/function/disaster/tsunami/roar.mcfunction",
    "ov80/data/arnis/function/disaster/tsunami/second.mcfunction",
    "ov80/data/arnis/function/disaster/tsunami/start.mcfunction",
    "ov80/data/arnis/function/disaster/tsunami/stop.mcfunction",
    "ov80/data/arnis/function/disaster/tsunami/warn.mcfunction",
    "ov80/data/arnis/function/disaster/util/follow_ground.mcfunction",
    "ov80/data/arnis/function/disaster/util/forward.mcfunction",
    "ov80/data/arnis/function/disaster/util/gust.mcfunction",
    "ov80/data/arnis/function/disaster/util/gust_end.mcfunction",
    "ov80/data/arnis/function/disaster/util/gust_floor.mcfunction",
    "ov80/data/arnis/function/disaster/util/gust_tick.mcfunction",
    "ov80/data/arnis/function/disaster/util/outdoors.mcfunction",
    "ov80/data/arnis/function/disaster/util/probe.mcfunction",
    "ov80/data/arnis/function/disaster/util/scatter.mcfunction",
    "ov80/data/arnis/function/disaster/util/scatter_by.mcfunction",
    "ov80/data/arnis/function/disaster/util/wind_blow.mcfunction",
    "ov80/data/arnis/function/disaster/util/wind_gust.mcfunction",
    "ov80/data/arnis/function/disaster/util/wind_gusts.mcfunction",
    "ov80/data/arnis/function/disaster/util/wind_push.mcfunction",
    "ov80/data/arnis/function/disaster/util/wind_start.mcfunction",
    "ov80/data/arnis/function/disaster/util/wind_stop.mcfunction",
    "ov80/data/arnis/function/disaster/util/wind_tick.mcfunction",
    "ov80/data/arnis/function/disaster/victory.mcfunction",
    "ov80/data/arnis/function/disaster/warn.mcfunction",
    "ov80/data/arnis/function/disaster/warn_tick.mcfunction",
    "ov80/data/arnis/function/disaster/warning.mcfunction",
    "ov80/data/arnis/function/disaster/water/around.mcfunction",
    "ov80/data/arnis/function/disaster/water/ask.mcfunction",
    "ov80/data/arnis/function/disaster/water/begin.mcfunction",
    "ov80/data/arnis/function/disaster/water/cell.mcfunction",
    "ov80/data/arnis/function/disaster/water/down.mcfunction",
    "ov80/data/arnis/function/disaster/water/hold.mcfunction",
    "ov80/data/arnis/function/disaster/water/need.mcfunction",
    "ov80/data/arnis/function/disaster/water/pulse.mcfunction",
    "ov80/data/arnis/function/disaster/water/release.mcfunction",
    "ov80/data/arnis/function/disaster/water/rest.mcfunction",
    "ov80/data/arnis/function/disaster/water/ring.mcfunction",
    "ov80/data/arnis/function/disaster/water/rule.mcfunction",
    "ov80/data/arnis/function/disaster/water/second.mcfunction",
    "ov80/data/arnis/function/disaster/water/step.mcfunction",
    "ov80/data/arnis/function/disaster/water/tick.mcfunction",
    "ov80/data/arnis/function/disaster/water/try.mcfunction",
    "ov80/data/arnis/function/disaster/water/turn.mcfunction",
    "ov80/data/arnis/function/disaster/water/up.mcfunction",
    "ov80/data/arnis/function/disaster/wildfire/ash.mcfunction",
    "ov80/data/arnis/function/disaster/wildfire/burn.mcfunction",
    "ov80/data/arnis/function/disaster/wildfire/ember.mcfunction",
    "ov80/data/arnis/function/disaster/wildfire/embers.mcfunction",
    "ov80/data/arnis/function/disaster/wildfire/front.mcfunction",
    "ov80/data/arnis/function/disaster/wildfire/more.mcfunction",
    "ov80/data/arnis/function/disaster/wildfire/place.mcfunction",
    "ov80/data/arnis/function/disaster/wildfire/seed.mcfunction",
    "ov80/data/arnis/function/disaster/wildfire/smoke.mcfunction",
    "ov80/data/arnis/function/disaster/wildfire/spark.mcfunction",
    "ov80/data/arnis/function/disaster/wildfire/spark_at.mcfunction",
    "ov80/data/arnis/function/disaster/wildfire/start.mcfunction",
    "ov80/data/arnis/function/disaster/wildfire/stop.mcfunction",
    "ov80/data/arnis/function/disaster/wildfire/tick.mcfunction",
    "ov80/data/arnis/function/disaster/wildfire/warn.mcfunction",
    "ov80/data/arnis/tags/block/floodable.json",
    "ov80/data/arnis/tags/block/kindling.json",
    "ov80/data/arnis/tags/block/no_snow.json",
    "ov80/data/arnis/tags/block/shatters.json",
    "ov80/data/arnis/tags/block/stained_glass.json",
    "ov80/data/arnis/tags/block/windblown.json",
    "ov80/data/arnis/tags/entity_type/tornado_proof.json",
    "ov121/data/arnis/function/disaster/kaiju/crash.mcfunction",
    "ov121/data/arnis/function/disaster/meteor/rock.mcfunction",
    "ov121/data/arnis/function/disaster/quake/debris.mcfunction",
    "ov121/data/arnis/function/disaster/tornado/debris_spawn.mcfunction",
    "ov121/data/arnis/function/disaster/tornado/throw.mcfunction",
];

/// Which extras a world gets. All of them are opt-in.
#[derive(Clone, Copy, Debug, Default)]
pub struct Extras {
    pub gravity: bool,
    pub traffic_lights: bool,
    pub discoveries: bool,
    pub pause_menu: bool,
    pub outbreak: bool,
    pub disasters: bool,
    pub cars: bool,
    /// The police chase, with the cars.
    pub police: bool,
    /// Set once the rail network turns out to have trains on it.
    pub trains: bool,
    /// Set once a level crossing turns out to have trains to close for.
    pub crossings: bool,
    pub pedestrians: bool,
    pub rides: bool,
}

impl Extras {
    pub fn from_args(args: &Args) -> Self {
        // Each One World area would write its pack over the last one's.
        if args.one_world {
            return Self::default();
        }
        Self {
            gravity: args.body_gravity && gravity_ratio(args.body).is_some(),
            traffic_lights: args.traffic_lights,
            discoveries: args.discoveries,
            pause_menu: args.pause_menu,
            outbreak: args.zombie_outbreak,
            disasters: args.disasters,
            cars: args.moving_vehicles,
            police: args.moving_vehicles && args.police_chase,
            trains: false,
            crossings: false,
            pedestrians: args.pedestrians,
            rides: args.rides && args.body.is_earth() && args.mc_version.item_models(),
        }
    }

    /// Those a world of `format` runs: Bedrock has an add-on for the vehicles alone, and
    /// Luanti and Hytale none at all.
    pub fn for_format(self, format: WorldFormat) -> Self {
        match format {
            WorldFormat::JavaAnvil => self,
            WorldFormat::BedrockMcWorld => Self {
                cars: self.cars,
                police: self.police,
                ..Self::default()
            },
            WorldFormat::LuantiWorld | WorldFormat::HytaleWorld => Self::default(),
        }
    }

    pub fn any(&self) -> bool {
        self.gravity
            || self.traffic_lights
            || self.discoveries
            || self.pause_menu
            || self.outbreak
            || self.disasters
            || self.cars
            || self.trains
            || self.pedestrians
            || self.rides
    }

    /// Whether the area's name and places are needed at all.
    pub fn wants_places(&self) -> bool {
        self.discoveries || self.pause_menu || self.outbreak
    }
}

/// Surface gravity relative to Earth's.
fn gravity_ratio(body: CelestialBody) -> Option<f64> {
    match body {
        CelestialBody::Earth => None,
        CelestialBody::Moon => Some(1.62 / 9.81),
        CelestialBody::Mars => Some(3.721 / 9.81),
    }
}

/// Which data sources the credits name.
#[derive(Clone, Copy, Debug)]
pub struct Credits {
    pub body_earth: bool,
    pub overture: bool,
    pub canopy: bool,
    pub mapillary: bool,
}

impl Credits {
    pub fn from_args(args: &Args) -> Self {
        Self {
            body_earth: args.body.is_earth(),
            overture: args.overture && !args.skip_objects(),
            canopy: args.canopy_height,
            mapillary: args.mapillary_facades_on(),
        }
    }
}

#[derive(Clone, Debug)]
pub struct Destination {
    pub name: String,
    pub label: String,
    pub x: i32,
    pub z: i32,
    /// Ground height there; unknown sends the player to the highest block instead.
    pub ground_y: Option<i32>,
}

/// The same way can be drawn by several tile editors. Keep a single animation
/// and assign the same part numbers regardless of the order the tiles finish.
pub(crate) struct RideMap {
    pub area: crate::coordinate_system::cartesian::XZBBox,
    entries: std::sync::Mutex<std::collections::BTreeMap<(u8, u64), rides::Ride>>,
}

impl RideMap {
    pub fn new(area: &crate::coordinate_system::cartesian::XZBBox) -> Self {
        Self {
            area: area.clone(),
            entries: Default::default(),
        }
    }

    pub fn insert(&self, kind: u8, id: u64, ride: rides::Ride) {
        self.entries
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entry((kind, id))
            .or_insert(ride);
    }

    pub fn finish(&self, pack: &mut Vec<(String, Vec<u8>)>) -> Vec<(String, String)> {
        let map = std::mem::take(&mut *self.entries.lock().unwrap_or_else(|e| e.into_inner()));
        if map.is_empty() {
            return Vec::new();
        }
        let files = rides::functions(&map.values().collect::<Vec<_>>());
        let mut assets = std::collections::BTreeMap::new();
        for ride in map.into_values() {
            for (file, bytes) in ride.assets {
                assets.entry(file).or_insert(bytes);
            }
        }
        pack.extend(assets);
        files
    }
}

/// Everything the pack is written from.
pub struct PackContext {
    pub extras: Extras,
    pub area: String,
    pub body: CelestialBody,
    pub places: Vec<Place>,
    pub destinations: Vec<Destination>,
    pub credits: Credits,
    /// Traffic shows red and amber together before green.
    pub red_amber: bool,
    /// The functions that load the car lanes and set what drivers check ahead, as
    /// (path in the pack, text).
    pub car_functions: Vec<(String, String)>,
    /// The functions that hold the routes and timetables, run each train and summon its
    /// carriages.
    pub train_functions: Vec<(String, String)>,
    /// The functions that close each level crossing for its trains.
    pub crossing_functions: Vec<(String, String)>,
    /// The functions that hold the footways and move the walkers at the world's scale.
    pub walk_functions: Vec<(String, String)>,
    pub ride_functions: Vec<(String, String)>,
    /// Which disasters the area gets and the water maps they rise by.
    pub disasters: Option<disasters::Plan>,
    /// Vehicle and ride models and sounds, as (path, bytes).
    pub vehicle_pack: Vec<(String, Vec<u8>)>,
    /// Set for a world written for 1.21.1.
    pub legacy: Option<Legacy>,
}

impl PackContext {
    /// Whether there is a discoveries tab, which an area without named places lacks.
    pub fn has_discoveries(&self) -> bool {
        self.extras.discoveries && !self.places.is_empty()
    }

    /// Spawn first, then the best places.
    pub fn destinations_from(
        places: &[Place],
        spawn: Option<(i32, i32, Option<i32>)>,
    ) -> Vec<Destination> {
        let mut out = Vec::new();
        if let Some((x, z, ground_y)) = spawn {
            out.push(Destination {
                name: "Spawn".to_string(),
                label: "Where you started".to_string(),
                x,
                z,
                ground_y,
            });
        }
        out.extend(places.iter().take(MAX_DESTINATIONS).map(|p| Destination {
            name: p.name.clone(),
            label: p.label.clone(),
            x: p.anchor.0,
            z: p.anchor.1,
            ground_y: p.ground_y,
        }));
        out
    }
}

/// Writes the pack into the world and enables it in `level.dat`.
/// A coordinate for a macro to pass on, to the centimetre and never whole: a macro writes
/// 48.0 as 48, and Minecraft puts a whole x or z in the middle of its block, half a block off.
pub(crate) fn macro_coord(v: f64) -> f64 {
    let r = (v * 100.0).round() / 100.0;
    if r.fract() == 0.0 {
        r + 0.01
    } else {
        r
    }
}

pub fn install(world: &Path, ctx: &PackContext) -> Result<(), String> {
    let root = world.join("datapacks").join(PACK_NAME);
    let mut numbers = ctx.legacy.as_ref().map(|l| l.numbers.clone());
    for (path, bytes) in numbered_files(ctx, numbers.as_mut()) {
        let dest = root.join(&path);
        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent).map_err(|e| format!("Failed to create {parent:?}: {e}"))?;
        }
        fs::write(&dest, bytes).map_err(|e| format!("Failed to write {dest:?}: {e}"))?;
    }
    crate::world_utils::enable_datapack_in_level_dat(world, PACK_NAME)?;
    if ctx.extras.pause_menu || !ctx.vehicle_pack.is_empty() {
        // The logo, vehicles and rides share the world's resource pack.
        // Numbered once the functions have taken theirs, so every number a display can carry
        // that the pack defines a model for gets drawn.
        let (format, numbered) = match numbers.as_mut() {
            Some(n) => (
                ctx.legacy
                    .as_ref()
                    .map_or(crate::java_version::JavaVersion::V1_21_1, |l| l.version)
                    .resource_pack_format(),
                crate::vehicle_models::numbered_models(&ctx.vehicle_pack, n),
            ),
            None => (crate::mapillary::displays::RESOURCEPACK_FORMAT, Vec::new()),
        };
        let pack: Vec<&(String, Vec<u8>)> = ctx.vehicle_pack.iter().chain(&numbered).collect();
        if let Err(e) = resources::install(world, ctx.extras.pause_menu, &pack, format) {
            let what = match (ctx.extras.pause_menu, ctx.vehicle_pack.is_empty()) {
                (true, false) => "the pause menu logo and the custom models",
                (true, true) => "the pause menu logo",
                _ => "the custom models",
            };
            eprintln!("Warning: resources.zip was not written, so it lacks {what}: {e}");
        }
    }
    if ctx.extras.outbreak || ctx.extras.disasters {
        crate::world_utils::start_in_survival(world)?;
    }
    Ok(())
}

fn json_text(value: &Value) -> String {
    serde_json::to_string(value).expect("JSON values always serialise")
}

fn pretty(value: &Value) -> Vec<u8> {
    serde_json::to_vec_pretty(value).expect("JSON values always serialise")
}

/// Every file of the pack, as (path in the pack, contents).
#[cfg(test)]
fn files(ctx: &PackContext) -> Vec<(String, Vec<u8>)> {
    let mut numbers = ctx.legacy.as_ref().map(|l| l.numbers.clone());
    numbered_files(ctx, numbers.as_mut())
}

/// Every file of the pack; a 1.21.1 pack numbers its models in `numbers`.
fn numbered_files(
    ctx: &PackContext,
    numbers: Option<&mut crate::java_version::ModelNumbers>,
) -> Vec<(String, Vec<u8>)> {
    let files = current_files(ctx);
    match (&ctx.legacy, numbers) {
        (Some(l), Some(n)) => legacy::layer(files, l, n),
        _ => files,
    }
}

/// The files as 1.21.4 and later run them.
fn current_files(ctx: &PackContext) -> Vec<(String, Vec<u8>)> {
    let ex = ctx.extras;
    // Planned from the world as it was written; without that, only what needs no map of it.
    let unplanned;
    let disaster_plan = match ctx.disasters.as_ref() {
        Some(plan) => Some(plan),
        None if ex.disasters => {
            unplanned = disasters::Plan::without_maps(ctx.body);
            Some(&unplanned)
        }
        None => None,
    };
    let mut out: Vec<(String, Vec<u8>)> = Vec::new();
    let mut add_static = |set: &[(&str, &[u8])]| {
        out.extend(set.iter().map(|(p, b)| (p.to_string(), b.to_vec())));
    };
    add_static(CORE);
    if ex.gravity {
        add_static(GRAVITY);
    }
    if ex.traffic_lights {
        add_static(TRAFFIC);
    }
    if ex.pause_menu {
        add_static(MENU);
    }
    if ex.outbreak {
        add_static(OUTBREAK);
    }
    if ex.disasters {
        add_static(DISASTERS);
    }
    if ex.cars {
        add_static(CARS);
    }
    if ex.trains {
        add_static(TRAINS);
    }
    if ex.crossings {
        add_static(CROSSINGS);
    }
    if ex.pedestrians {
        add_static(WALK);
    }

    out.push((
        "pack.mcmeta".to_string(),
        pretty(&pack_mcmeta(ex, ctx.legacy.as_ref().map(|l| l.version))),
    ));
    out.push((
        "pack.png".to_string(),
        include_bytes!("../../assets/minecraft/icon.png").to_vec(),
    ));

    // Each ticking feature keeps its functions in a folder of its own name.
    let ticking: Vec<&str> = [
        (ex.gravity, "gravity"),
        (ex.traffic_lights, "traffic"),
        (ex.pause_menu, "menu"),
        (ex.outbreak, "outbreak"),
        (ex.disasters, "disaster"),
        (ex.cars, "cars"),
        (ex.trains, "trains"),
        // After the trains, whose clock the crossings read.
        (ex.crossings, "xing"),
        (ex.pedestrians, "walk"),
        (!ctx.ride_functions.is_empty(), "rides"),
    ]
    .into_iter()
    .filter_map(|(on, name)| on.then_some(name))
    .collect();
    let mut load = vec!["arnis:load".to_string()];
    load.extend(ticking.iter().map(|f| format!("arnis:{f}/load")));
    let tick: Vec<String> = ticking.iter().map(|f| format!("arnis:{f}/tick")).collect();
    out.push((
        "data/minecraft/tags/function/load.json".to_string(),
        pretty(&json!({ "values": load })),
    ));
    out.push((
        "data/minecraft/tags/function/tick.json".to_string(),
        pretty(&json!({ "values": tick })),
    ));

    let mut config = format!(
        "data modify storage arnis:world area set value {}\n",
        json_text(&json!(ctx.area))
    );
    config.push_str(&format!(
        "scoreboard players set #red_amber arnis {}\n",
        u8::from(ctx.red_amber)
    ));
    out.push((
        "data/arnis/function/config.mcfunction".to_string(),
        config.into_bytes(),
    ));

    if ex.cars {
        // Traffic and player-driven cars both read the road, including on 1.21.1
        // where only traffic runs.
        out.extend(
            crate::element_processing::driving::block_tags()
                .into_iter()
                .map(|(path, text)| (path, text.into_bytes())),
        );
        out.extend(
            ctx.car_functions
                .iter()
                .map(|(path, text)| (path.clone(), text.clone().into_bytes())),
        );
    }
    if ex.trains {
        // The cockpit shares the wheel's input predicates. These get resolved
        // when functions load, even for an airport without road traffic.
        if !ex.cars {
            out.extend(
                crate::element_processing::driving::predicates()
                    .into_iter()
                    .map(|(path, text)| (path, text.into_bytes())),
            );
        }
        out.extend(
            ctx.train_functions
                .iter()
                .map(|(path, text)| (path.clone(), text.clone().into_bytes())),
        );
    }
    if ex.crossings {
        out.extend(
            ctx.crossing_functions
                .iter()
                .map(|(path, text)| (path.clone(), text.clone().into_bytes())),
        );
    }
    if ex.pedestrians {
        out.extend(
            ctx.walk_functions
                .iter()
                .map(|(path, text)| (path.clone(), text.clone().into_bytes())),
        );
    }

    out.extend(
        ctx.ride_functions
            .iter()
            .map(|(path, text)| (path.clone(), text.as_bytes().to_vec())),
    );
    if ex.gravity {
        if let Some(r) = gravity_ratio(ctx.body) {
            out.push((
                "data/arnis/function/gravity/apply.mcfunction".to_string(),
                gravity_apply(r).into_bytes(),
            ));
        }
    }

    if ex.pause_menu {
        out.push((
            "data/arnis/function/menu/destinations.mcfunction".to_string(),
            destinations(&ctx.destinations).into_bytes(),
        ));
        out.push((
            "data/arnis/function/menu/welcome.mcfunction".to_string(),
            welcome(ctx, false).into_bytes(),
        ));
        out.push((
            "ov80/data/arnis/function/menu/welcome.mcfunction".to_string(),
            welcome(ctx, true).into_bytes(),
        ));
    }

    if ctx.has_discoveries() {
        let dir = format!("data/arnis/advancement/discoveries/{}", discoveries::FOLDER);
        out.push((
            format!("{dir}/root.json"),
            pretty(&discoveries::root(&ctx.area, ctx.places.len(), false)),
        ));
        out.push((
            format!("ov71/{dir}/root.json"),
            pretty(&discoveries::root(&ctx.area, ctx.places.len(), true)),
        ));
        for (prefix, schema) in [
            ("", CriteriaSchema::Legacy),
            ("ov107/", CriteriaSchema::Namespaced),
            ("ov121/", CriteriaSchema::Typed),
        ] {
            for (path, adv) in discoveries::tree(&ctx.area, &ctx.places, schema) {
                out.push((format!("{prefix}{dir}/{path}.json"), pretty(&adv)));
            }
        }
    }

    if ex.pause_menu || ex.outbreak || ex.disasters {
        let ov = "ov80/data/arnis/dialog";
        // The menu leads to the game modes; without it each gets a pause button of its own.
        let pause: Vec<&str> = if ex.pause_menu {
            vec!["arnis:menu"]
        } else {
            [
                (ex.outbreak, "arnis:outbreak"),
                (ex.disasters, "arnis:disasters"),
            ]
            .into_iter()
            .filter_map(|(on, id)| on.then_some(id))
            .collect()
        };
        out.push((
            "ov80/data/minecraft/tags/dialog/pause_screen_additions.json".to_string(),
            pretty(&json!({ "values": pause })),
        ));
        if ex.pause_menu {
            out.push((format!("{ov}/menu.json"), pretty(&dialogs::menu(ctx))));
            out.push((format!("{ov}/credits.json"), pretty(&dialogs::credits(ctx))));
            if !ctx.destinations.is_empty() {
                out.push((format!("{ov}/travel.json"), pretty(&dialogs::travel(ctx))));
            }
            if ctx.has_discoveries() {
                out.push((
                    format!("{ov}/discoveries.json"),
                    pretty(&dialogs::discoveries(ctx)),
                ));
            }
        }
        if ex.outbreak {
            out.push((
                format!("{ov}/outbreak.json"),
                pretty(&dialogs::outbreak(ctx)),
            ));
        }
        if let Some(plan) = disaster_plan.filter(|_| ex.disasters) {
            out.push((
                format!("{ov}/disasters.json"),
                pretty(&dialogs::disasters(ctx, plan)),
            ));
        }
    }

    if let Some(plan) = disaster_plan.filter(|_| ex.disasters) {
        out.extend(plan.files(&ctx.area));
    }

    if ex.outbreak {
        let subtitle = |target: &str, text: String, color: &str| {
            format!(
                "title {target} subtitle {}\n",
                json_text(&json!({ "text": text, "color": color }))
            )
            .into_bytes()
        };
        out.push((
            "ov80/data/arnis/function/outbreak/text/intro.mcfunction".to_string(),
            subtitle("@s", format!("Survive five nights in {}", ctx.area), "gray"),
        ));
        out.push((
            "ov80/data/arnis/function/outbreak/text/victory.mcfunction".to_string(),
            subtitle("@a", format!("{} survived", ctx.area), "yellow"),
        ));
    }
    out
}

fn pack_mcmeta(ex: Extras, legacy: Option<crate::java_version::JavaVersion>) -> Value {
    let mut features = Vec::new();
    for (on, name) in [
        (ex.gravity, "gravity"),
        (ex.traffic_lights, "traffic lights"),
        (ex.discoveries, "discoveries"),
        (ex.pause_menu, "pause menu"),
        (ex.outbreak, "zombie outbreak"),
        (ex.disasters, "disasters"),
        (ex.cars, "moving cars"),
        (ex.trains, "trains"),
        (ex.crossings, "level crossings"),
        (ex.pedestrians, "pedestrians"),
        (ex.rides, "rides"),
    ] {
        if on {
            features.push(name);
        }
    }
    // Every overlay names `formats` too: 1.21.9+ requires it of all overlays as soon as one
    // reaches below format 82, which these do.
    let base = legacy.map_or(BASE_FORMAT, |v| v.data_pack_format());
    // An older world's own overlays come first, the oldest first, each over a closed range
    // or from its first format on, as (first, last, directory).
    let mut ranges: Vec<(u32, u32, &str)> = Vec::new();
    if legacy == Some(crate::java_version::JavaVersion::V1_20_1) {
        ranges.push(legacy::COMPONENT_OVERLAY);
    }
    if legacy.is_some() {
        ranges.push(legacy::OVERLAY_1_21_2);
        ranges.push((legacy::OVERLAY.0, MAX_FORMAT, legacy::OVERLAY.1));
    }
    ranges.extend(OVERLAYS.iter().map(|&(min, dir)| (min, MAX_FORMAT, dir)));
    let overlays: Vec<Value> = ranges
        .into_iter()
        .map(|(min, max, dir)| {
            json!({
                "formats": { "min_inclusive": min, "max_inclusive": max },
                "min_format": [min, 0],
                "max_format": [max, MAX_FORMAT],
                "directory": dir,
            })
        })
        .collect();
    json!({
        "pack": {
            "description": format!("Arnis extras: {}", features.join(", ")),
            "pack_format": base,
            "supported_formats": { "min_inclusive": base, "max_inclusive": MAX_FORMAT },
            "min_format": [base, 0],
            "max_format": [MAX_FORMAT, MAX_FORMAT],
        },
        "overlays": { "entries": overlays },
    })
}

/// Scales gravity by `r` and fall damage with it, so a fall hurts as it would on Earth from
/// `r` of the height.
fn gravity_apply(r: f64) -> String {
    let lower = r - 1.0;
    let safe = 1.0 / r - 1.0;
    format!(
        "tag @s add arnis.gravity\n\
         attribute @s minecraft:gravity modifier add arnis:body_gravity {lower:.4} add_multiplied_base\n\
         attribute @s minecraft:safe_fall_distance modifier add arnis:body_gravity {safe:.4} add_multiplied_base\n\
         attribute @s minecraft:fall_damage_multiplier modifier add arnis:body_gravity {lower:.4} add_multiplied_base\n"
    )
}

fn destinations(list: &[Destination]) -> String {
    let mut out = String::new();
    for (i, d) in list.iter().enumerate() {
        let id = i + 1;
        // A little above the ground, so the search down lands in the street and not on
        // anything built over it.
        let y = d.ground_y.map_or(TOP_SEARCH_Y, |g| g + 4);
        out.push_str(&format!(
            "execute if score @s arnis.tp matches {id} run function arnis:menu/go {{x:{},y:{y},z:{}}}\n",
            d.x, d.z
        ));
        out.push_str(&format!(
            "execute if score @s arnis.tp matches {id} run title @s actionbar {}\n",
            json_text(&json!({ "text": d.name, "color": "gold" }))
        ));
    }
    out
}

fn welcome(ctx: &PackContext, dialogs: bool) -> String {
    let line = |v: Value| format!("tellraw @s {}\n", json_text(&v));
    let mut out = String::from("scoreboard players set @s arnis.seen 1\n");
    out.push_str(&line(json!([
        "",
        { "text": "Welcome to ", "color": "gray" },
        { "text": ctx.area, "color": "gold" },
        { "text": ". This world was generated by Arnis from real map data.", "color": "gray" },
    ])));
    if dialogs {
        out.push_str(&line(json!({
            "text": "Open the pause menu and choose Arnis for travel, discoveries and credits.",
            "color": "gray",
        })));
    } else if ctx.has_discoveries() {
        out.push_str(&line(json!({
            "text": format!("Your discoveries are in the Advancements screen (L), under {}.", ctx.area),
            "color": "gray",
        })));
    }
    if dialogs {
        out.push_str(&line(json!({
            "text": "Map data © OpenStreetMap contributors (ODbL).",
            "color": "dark_gray",
        })));
    } else {
        // Older versions have no dialogs, so the credits go to chat.
        for credit in ctx.credits.lines() {
            out.push_str(&line(json!({ "text": credit, "color": "dark_gray" })));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx(extras: Extras) -> PackContext {
        PackContext {
            extras,
            area: "Kreuzberg \"Süd\"".to_string(),
            body: CelestialBody::Moon,
            places: Vec::new(),
            destinations: vec![Destination {
                name: "Spawn".into(),
                label: "Start".into(),
                x: 1,
                z: 2,
                ground_y: Some(70),
            }],
            credits: Credits {
                body_earth: true,
                overture: false,
                canopy: false,
                mapillary: false,
            },
            red_amber: true,
            car_functions: Vec::new(),
            train_functions: Vec::new(),
            crossing_functions: Vec::new(),
            walk_functions: Vec::new(),
            ride_functions: if extras.rides {
                rides::functions(&[])
            } else {
                Vec::new()
            },
            disasters: extras
                .disasters
                .then(|| disasters::Plan::for_tests(CelestialBody::Moon)),
            vehicle_pack: Vec::new(),
            legacy: None,
        }
    }

    fn all() -> Extras {
        Extras {
            gravity: true,
            traffic_lights: true,
            discoveries: true,
            pause_menu: true,
            outbreak: true,
            disasters: true,
            cars: true,
            police: true,
            trains: true,
            crossings: true,
            pedestrians: true,
            rides: true,
        }
    }

    #[test]
    fn every_function_a_tag_names_exists_in_the_base_layer() {
        let files = files(&ctx(all()));
        let has = |p: &str| files.iter().any(|(f, _)| f == p);
        for tag in ["load", "tick"] {
            let (_, bytes) = files
                .iter()
                .find(|(f, _)| *f == format!("data/minecraft/tags/function/{tag}.json"))
                .unwrap();
            let v: Value = serde_json::from_slice(bytes).unwrap();
            for id in v["values"].as_array().unwrap() {
                let path = id.as_str().unwrap().replace("arnis:", "");
                assert!(
                    has(&format!("data/arnis/function/{path}.mcfunction")),
                    "{path}"
                );
            }
        }
    }

    #[test]
    fn rides_share_the_load_and_tick_tags_with_traffic_and_pedestrians() {
        let files = files(&ctx(all()));
        for tag in ["load", "tick"] {
            let path = format!("data/minecraft/tags/function/{tag}.json");
            let (_, bytes) = files.iter().find(|(p, _)| p == &path).unwrap();
            let values: Value = serde_json::from_slice(bytes).unwrap();
            for name in ["cars", "trains", "walk", "rides"] {
                let id = format!("arnis:{name}/{tag}");
                assert!(
                    values["values"].as_array().unwrap().contains(&json!(id)),
                    "{id}"
                );
            }
        }
    }

    #[test]
    fn the_clock_and_mannequin_overlays_only_replace_base_functions() {
        let files = files(&ctx(all()));
        for overlay in ["ov88/", "ov101/"] {
            for (path, _) in files.iter().filter(|(p, _)| p.starts_with(overlay)) {
                let base = path.trim_start_matches(overlay);
                assert!(files.iter().any(|(p, _)| p == base), "{path}");
            }
        }
    }

    #[test]
    fn every_bundled_file_is_shipped_by_some_feature() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/minecraft/datapack_extras");
        let listed: std::collections::HashSet<&str> = [
            CORE,
            GRAVITY,
            TRAFFIC,
            MENU,
            OUTBREAK,
            DISASTERS,
            CARS,
            TRAINS,
            CROSSINGS,
            WALK,
            legacy::BASE,
            legacy::BASE_1_20_1,
        ]
        .iter()
        .flat_map(|set| set.iter().map(|(p, _)| *p))
        .collect();
        let mut stack = vec![root.clone()];
        while let Some(dir) = stack.pop() {
            for entry in fs::read_dir(&dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    stack.push(path);
                    continue;
                }
                let rel = path
                    .strip_prefix(&root)
                    .unwrap()
                    .to_string_lossy()
                    .replace('\\', "/");
                assert!(listed.contains(rel.as_str()), "{rel} is never shipped");
            }
        }
    }

    /// The overlay a file sits in, by the pack format it starts at; 0 for the base layer.
    fn layer(path: &str) -> (u32, &str) {
        match path.strip_prefix("ov").and_then(|p| p.split_once('/')) {
            Some((n, rest)) => (n.parse().unwrap(), rest),
            None => (0, path),
        }
    }

    #[test]
    fn every_function_and_tag_a_function_names_exists_where_it_runs() {
        let files = files(&ctx(all()));
        let mut have: Vec<(u32, String)> = Vec::new();
        for (path, _) in &files {
            let (from, rest) = layer(path);
            if let Some(f) = rest
                .strip_prefix("data/arnis/function/")
                .and_then(|f| f.strip_suffix(".mcfunction"))
            {
                have.push((from, format!("arnis:{f}")));
            }
            if let Some(t) = rest
                .strip_prefix("data/arnis/tags/")
                .and_then(|t| t.strip_suffix(".json"))
                .and_then(|t| t.split_once('/'))
            {
                have.push((from, format!("#arnis:{}", t.1)));
            }
        }
        for (path, bytes) in files.iter().filter(|(p, _)| p.ends_with(".mcfunction")) {
            let (from, _) = layer(path);
            let text = String::from_utf8_lossy(bytes);
            for line in text.lines().filter(|l| !l.starts_with('#')) {
                let names = line
                    .match_indices("function arnis:")
                    .map(|(i, _)| &line[i + "function ".len()..])
                    .chain(line.match_indices("#arnis:").map(|(i, _)| &line[i..]));
                for name in names {
                    let name = name.split([' ', '{', ']']).next().unwrap();
                    // Built by a macro at run time, or written from a road or rail
                    // network, which the test has none of.
                    let networked = [
                        "clear",
                        "conflict",
                        "gate_at",
                        "gate_queue",
                        "path/",
                        "ease",
                        "look",
                        "network",
                        "body/",
                        "all",
                        "respawn_kind",
                        "seat_kind",
                        "wheel/",
                    ]
                    .iter()
                    .any(|f| {
                        name.starts_with(&format!("arnis:cars/{f}"))
                            || name.starts_with(&format!("arnis:trains/{f}"))
                    }) || ["network", "move", "ahead", "gap", "behind", "aside"]
                        .iter()
                        .any(|f| name == format!("arnis:walk/{f}"))
                        || ["check", "boom"]
                            .iter()
                            .any(|f| name == format!("arnis:xing/{f}"));
                    if name.contains("$(") || networked {
                        continue;
                    }
                    assert!(
                        have.iter().any(|(at, n)| n == name && *at <= from),
                        "{path} calls {name}, which is not there for it"
                    );
                }
            }
        }
    }

    #[test]
    fn block_states_are_named_bare_from_26_3_on() {
        // 26.3 reads {id,properties} or a bare id, so a {Name:..} state loads as air or sand.
        let files = files(&ctx(all()));
        for (path, bytes) in &files {
            if !String::from_utf8_lossy(bytes).contains("{Name:") {
                continue;
            }
            let (from, rest) = layer(path);
            let copy = format!("ov121/{rest}");
            assert!(
                from < 121 && files.iter().any(|(p, _)| *p == copy),
                "{path}"
            );
        }
    }

    #[test]
    fn macro_lines_and_only_they_use_variables() {
        for (path, bytes) in files(&ctx(all()))
            .iter()
            .filter(|(p, _)| p.ends_with(".mcfunction"))
        {
            for line in String::from_utf8_lossy(bytes)
                .lines()
                .filter(|l| !l.starts_with('#'))
            {
                assert_eq!(line.starts_with('$'), line.contains("$("), "{path}: {line}");
            }
        }
    }

    #[test]
    fn json_files_parse_and_area_names_are_escaped() {
        for (path, bytes) in files(&ctx(all())) {
            if path.ends_with(".json") || path.ends_with(".mcmeta") {
                serde_json::from_slice::<Value>(&bytes).unwrap_or_else(|e| panic!("{path}: {e}"));
            }
            if path.ends_with("config.mcfunction") {
                let text = String::from_utf8(bytes).unwrap();
                assert!(text.contains(r#""Kreuzberg \"Süd\"""#), "{text}");
            }
        }
    }

    #[test]
    fn a_train_pack_without_cars_or_planes_still_resolves_its_cockpit_inputs() {
        use crate::coordinate_system::cartesian::XZBBox;
        use crate::element_processing::trains::TrainNetwork;
        let world = XZBBox::rect_from_min_max(-50, -80, 110, 150).unwrap();
        let mut c = ctx(Extras {
            trains: true,
            ..Extras::default()
        });
        c.train_functions =
            TrainNetwork::build(&[], 1.0, &world, &|_| true).pack_functions(|_, _, _| None);
        c.legacy = Some(Legacy {
            version: crate::java_version::JavaVersion::V1_21_1,
            numbers: Default::default(),
            car_numbers: None,
        });
        let files = files(&c);
        let get = |path: &str| {
            files
                .iter()
                .find(|(p, _)| p == path)
                .map(|(_, b)| String::from_utf8_lossy(b))
        };
        assert!(!get("data/arnis/function/trains/network.mcfunction")
            .unwrap()
            .contains("#planes"));
        assert!(!get("data/arnis/function/trains/flight/tick.mcfunction")
            .unwrap()
            .contains("function arnis:"));
        for path in [
            "data/arnis/predicate/wheel/forward.json",
            "data/arnis/function/trains/flight/pilot.mcfunction",
        ] {
            assert!(get(path).is_none());
            assert!(get(&format!("ov57/{path}")).is_some());
            assert!(get(&format!("ov61/{path}")).is_some());
        }
        for (overlay, field) in [("", "condition"), ("ov121/", "type")] {
            let path = format!("{overlay}data/arnis/predicate/flight/inside.json");
            let check: Value = serde_json::from_str(&get(&path).unwrap()).unwrap();
            assert_eq!(check[field], "minecraft:location_check");
            assert_eq!(check["predicate"]["position"]["z"]["min"], -80);
        }
    }

    #[test]
    fn a_1_21_1_pack_runs_its_own_base_layer_and_later_versions_theirs() {
        let mut c = ctx(all());
        let current = files(&c);
        c.legacy = Some(Legacy {
            version: crate::java_version::JavaVersion::V1_21_1,
            numbers: crate::java_version::ModelNumbers::default(),
            car_numbers: Some("data modify storage arnis:cars numbers set value {}\n".into()),
        });
        let legacy = files(&c);
        let get = |set: &[(String, Vec<u8>)], p: &str| {
            set.iter().find(|(f, _)| f == p).map(|(_, b)| b.clone())
        };
        let meta: Value = serde_json::from_slice(&get(&legacy, "pack.mcmeta").unwrap()).unwrap();
        assert_eq!(meta["pack"]["pack_format"], 48);
        assert_eq!(meta["pack"]["supported_formats"]["min_inclusive"], 48);
        // 1.21.2 and 1.21.3 first, which take the new attribute ids and numbered models.
        let entries = &meta["overlays"]["entries"];
        assert_eq!(entries[0]["directory"], "ov57");
        assert_eq!(
            entries[0]["formats"],
            json!({ "min_inclusive": 57, "max_inclusive": 60 })
        );
        assert_eq!(entries[0]["max_format"][0], 60);
        assert_eq!(entries[1]["directory"], "ov61");
        assert_eq!(entries[1]["formats"]["min_inclusive"], 61);
        assert_eq!(entries[2]["directory"], "ov71");
        let renamed = |p: &str| {
            get(&legacy, &format!("ov57/{p}")).map(|b| String::from_utf8_lossy(&b).into_owned())
        };
        let walker = renamed("data/arnis/function/walk/body.mcfunction").unwrap();
        assert!(walker.contains("{id:\"minecraft:scale\""), "{walker}");
        let body = renamed("data/arnis/function/cars/body/sedan.mcfunction");
        assert!(
            body.is_none(),
            "a file with no attributes stays in the base layer"
        );

        let mut moved = 0;
        for (path, bytes) in &current {
            if path == "pack.mcmeta" {
                continue;
            }
            if path.starts_with("ov") {
                assert_eq!(get(&legacy, path).as_ref(), Some(bytes), "{path}");
                continue;
            }
            // 1.21.4 and later see what they saw before, from the overlay where it moved.
            let seen = get(&legacy, &format!("ov61/{path}")).or_else(|| get(&legacy, path));
            assert_eq!(seen.as_ref(), Some(bytes), "{path}");
            moved += usize::from(get(&legacy, &format!("ov61/{path}")).is_some());
        }
        assert!(moved >= 10, "{moved}");
        for (path, bytes) in &legacy {
            if path.starts_with("ov") || path == "pack.mcmeta" {
                continue;
            }
            assert!(
                get(&current, path).is_some(),
                "{path} is new in the 1.21.1 layer"
            );
            if !path.ends_with(".mcfunction") {
                continue;
            }
            let text = String::from_utf8_lossy(bytes);
            assert!(!text.contains("minecraft:item_model"), "{path}: {text}");
            assert_eq!(
                legacy::function(&text, &mut Default::default()),
                text,
                "{path} keeps something 1.21.1 does not know"
            );
        }
        let gravity = get(&legacy, "data/arnis/function/gravity/apply.mcfunction").unwrap();
        assert!(String::from_utf8_lossy(&gravity).contains("minecraft:generic.gravity modifier"));
        let body = get(&legacy, "data/arnis/function/walk/body.mcfunction").unwrap();
        assert!(String::from_utf8_lossy(&body).contains("{id:\"minecraft:generic.scale\""));
    }

    #[test]
    fn a_1_20_1_pack_holds_a_copy_under_the_folder_names_1_20_1_reads() {
        use crate::java_version::JavaVersion;
        let extras = Extras {
            traffic_lights: true,
            discoveries: true,
            pause_menu: true,
            ..Extras::default()
        };
        let mut c = ctx(extras);
        c.legacy = Some(Legacy {
            version: JavaVersion::V1_21_1,
            numbers: crate::java_version::ModelNumbers::default(),
            car_numbers: None,
        });
        let newer = files(&c);
        c.legacy.as_mut().unwrap().version = JavaVersion::V1_20_1;
        let old = files(&c);
        let text = |set: &[(String, Vec<u8>)], p: &str| {
            set.iter()
                .find(|(f, _)| f == p)
                .map(|(_, b)| String::from_utf8_lossy(b).into_owned())
        };
        let meta: Value = serde_json::from_str(&text(&old, "pack.mcmeta").unwrap()).unwrap();
        assert_eq!(meta["pack"]["pack_format"], 15);
        let entries = &meta["overlays"]["entries"];
        assert_eq!(entries[0]["directory"], "ov41");
        assert_eq!(
            entries[0]["formats"],
            json!({ "min_inclusive": 41, "max_inclusive": 47 })
        );
        assert_eq!(entries[1]["directory"], "ov57");
        assert_eq!(entries[2]["directory"], "ov61");
        // What 1.21 and later read is the 1.21.1 pack, and each base file has its twin, and
        // the 1.21.1 one again for 1.20.5 and 1.20.6 under the same old name.
        for (p, b) in &newer {
            if p == "pack.mcmeta" {
                continue;
            }
            assert!(old.contains(&(p.clone(), b.clone())), "{p}");
            if let Some(twin) = legacy::path_before_1_21(p) {
                assert!(old.iter().any(|(q, _)| *q == twin), "{twin}");
                assert!(old.contains(&(format!("ov41/{twin}"), b.clone())), "{twin}");
            }
        }
        let twins: Vec<&(String, Vec<u8>)> = old
            .iter()
            .filter(|(p, _)| !newer.iter().any(|(q, _)| q == p) && !p.starts_with("ov41/"))
            .collect();
        assert!(twins
            .iter()
            .any(|(p, _)| p == "data/minecraft/tags/functions/tick.json"));
        for (p, b) in &twins {
            assert!(
                ["/functions/", "/advancements/", "/tags/functions/"]
                    .iter()
                    .any(|d| p.contains(d)),
                "{p}"
            );
            let t = String::from_utf8_lossy(b);
            if p.ends_with(".mcfunction") {
                // Nothing 1.20.1 cannot parse.
                for line in t.lines() {
                    assert!(!line.starts_with('$'), "{p}: {line}");
                    // A call with arguments left as it was.
                    let call = line.find("function ").map(|i| &line[i + 9..]);
                    assert!(!call.is_some_and(|c| c.contains(" {")), "{p}: {line}");
                    for later in [
                        "return run",
                        " random ",
                        " with storage",
                        " with entity",
                        "components",
                        "item_model",
                    ] {
                        assert!(!line.contains(later), "{p}: {line}");
                    }
                }
            }
            if p.contains("/advancements/") {
                let a: Value = serde_json::from_str(&t).unwrap();
                if let Some(icon) = a.pointer("/display/icon") {
                    assert!(
                        icon.get("item").is_some() && icon.get("id").is_none(),
                        "{p}"
                    );
                }
            }
        }
        // A trip with fixed arguments runs written out, under the same condition.
        // A trip with fixed arguments calls a copy with them filled in, under its condition once.
        let trips = text(&old, "data/arnis/functions/menu/destinations.mcfunction").unwrap();
        assert!(
            trips.contains("matches 1 run function arnis:menu/go_1\n"),
            "{trips}"
        );
        let go = text(&old, "data/arnis/functions/menu/go_1.mcfunction").unwrap();
        assert!(go.contains("execute in minecraft:overworld store success score #ok arnis run spreadplayers 1 2 0 1 under "), "{go}");
        assert!(go.contains("execute if score #ok arnis matches 0 in minecraft:overworld run spreadplayers 1 2 0 3 false @s"), "{go}");
        let catch_up = text(&old, "data/arnis/functions/traffic/catch_up.mcfunction").unwrap();
        assert!(catch_up.contains("matches 0 run function arnis:traffic/car/green"));
        assert_eq!(
            text(&old, "data/arnis/functions/util/ground_step.mcfunction").unwrap(),
            String::from_utf8_lossy(legacy::BASE_1_20_1[1].1)
        );
    }

    #[test]
    fn each_1_21_1_function_replaces_one_the_pack_ships() {
        let shipped = files(&ctx(all()));
        for (path, _) in legacy::BASE {
            let base = path.strip_prefix("v48/").unwrap();
            assert!(shipped.iter().any(|(p, _)| p == base), "{path}");
        }
        for (path, _) in legacy::BASE_1_20_1 {
            let base = path.strip_prefix("v15/").unwrap();
            assert!(shipped.iter().any(|(p, _)| p == base), "{path}");
        }
    }

    #[test]
    fn moon_gravity_keeps_a_fall_as_harmful_as_on_earth_from_a_sixth_of_the_height() {
        let text = gravity_apply(1.62 / 9.81);
        assert!(text.contains("minecraft:gravity modifier add arnis:body_gravity -0.8349"));
        assert!(text.contains("safe_fall_distance modifier add arnis:body_gravity 5.0556"));
    }

    #[test]
    fn bedrock_keeps_only_the_vehicles_and_luanti_nothing() {
        let bedrock = all().for_format(WorldFormat::BedrockMcWorld);
        assert!(bedrock.cars);
        assert!(!bedrock.traffic_lights && !bedrock.disasters && !bedrock.pause_menu);
        assert!(!bedrock.pedestrians);
        assert!(!bedrock.trains && !bedrock.wants_places());
        assert!(!all().for_format(WorldFormat::LuantiWorld).any());
        assert!(all().for_format(WorldFormat::JavaAnvil).disasters);
    }

    #[test]
    fn disabled_features_ship_nothing_but_the_core() {
        let only = Extras {
            traffic_lights: true,
            ..Extras::default()
        };
        let files = files(&ctx(only));
        assert!(files.iter().any(|(p, _)| p.contains("traffic/tick")));
        assert!(!files
            .iter()
            .any(|(p, _)| p.contains("outbreak") || p.contains("dialog")));
    }
}
