//! Cars a player drives on Java. Whoever sits in a car and presses W or S takes the wheel: the
//! pack reads the keys the game reports from 1.21.2 on and moves the car every tick, with
//! speed, steering and grip. It keeps the car on the ground and out of walls, other cars and
//! people, and parks it where the driver gets out.

use std::f64::consts::PI;
use std::fmt::Write as _;

/// Top speed and reverse, in metres a second.
const TOP_MPS: f64 = 27.0;
const REVERSE_MPS: f64 = 6.0;
/// Pulling away, braking, reversing and the handbrake, in metres a second squared. Gas fades
/// towards top speed, down to a tenth of what it is at a standstill.
const GAS: f64 = 4.0;
const BRAKE: f64 = 8.0;
const REVERSE_GAS: f64 = 2.5;
const HANDBRAKE: f64 = 9.0;
/// What tyres and air take off a rolling car, in metres a second squared: the air at top speed.
const ROLLING: f64 = 0.3;
const AIR_AT_TOP: f64 = 0.7;
/// Lateral grip, in metres a second squared. A car can corner harder than a bus or truck.
/// The chase keeps its own steering rate and the grip it plans its route with.
const GRIP: f64 = 8.0;
const CAR_GRIP: f64 = 10.0;
/// Circuit cars reach 100 km/h in about five seconds. At the maximum scale,
/// 42 m/s is 6.3 blocks a tick, still within Bedrock's wheel speed property.
const RACE_TOP_MPS: f64 = 42.0;
const RACE_GAS: f64 = 9.0;
const RACE_BRAKE: f64 = 15.0;
const RACE_GRIP: f64 = 18.0;
/// Hundredths of full lock per tick. Steering unwinds faster than it winds on. When the
/// driver switches direction, both happen in the same tick, with no pause at centre.
const STEER_RATE: i32 = 16;
const STEER_BACK: i32 = 24;
/// The handbrake swings the tail out above this speed, in metres a second.
const SLIDE_MPS: f64 = 4.0;
/// A wall knocks above this speed, in metres a second.
const KNOCK_MPS: f64 = 2.0;
/// Above this speed, in ten-thousandths of a block a tick, the way is checked half way too.
const SWEEP_FROM: i32 = 4000;
/// Along and across the bumper sweep, in ten-thousandths of a block.
/// A 0.70 × 0.70 grid has a diagonal shorter than one block. Larger gaps
/// let the centre of a one-block post pass between probes on a diagonal.
const SWEEP_STEP: i32 = 7000;
/// Up a step, in thousandths of a block a tick, and gravity in thousandths a tick squared.
const CLIMB: i32 = 250;
const GRAVITY: i32 = 80;
/// Seconds the keys are shown after taking the wheel.
const HINT_SECONDS: i32 = 5;
/// A parked car is removed after this many seconds with nobody within this many blocks.
const TOW_AFTER: i32 = 120;
const TOW_NEAR: i32 = 32;

/// A car's speed is in ten-thousandths of a block a tick, its steering in hundredths of full
/// lock and its turn in hundredths of a degree a tick.
const SPEED_UNIT: f64 = 10_000.0;
/// Hundredths of a degree in a radian.
const CDEG: f64 = 18_000.0 / PI;

/// How much of its length and width a car someone drives runs into things by: a little less
/// than its model, so it scrapes past a post or through a tight gap rather than stopping
/// dead at it, the model clipping a few pixels at most.
const PROBE_ALONG: f64 = 0.9;
const PROBE_ACROSS: f64 = 0.75;

/// Another car's body as circles along it, as (distances from its middle, radius) in metres
/// at 1:1, for a car and for a bus or a truck.
const BODY: (&[f64], f64) = (&[-1.8, -0.9, 0.0, 0.9, 1.8], 1.0);
const LONG_BODY: (&[f64], f64) = (&[-3.6, -2.4, -1.2, 0.0, 1.2, 2.4, 3.6], 1.3);

/// The keys a driver uses, by their name in the game's player input, and the score each sets.
const KEYS: [(&str, &str); 6] = [
    ("forward", "kf"),
    ("backward", "kb"),
    ("left", "kl"),
    ("right", "kr"),
    ("jump", "kj"),
    ("sprint", "kh"),
];

/// A kind of car as driving needs it, with dimensions and turning radius in metres at 1:1.
pub struct Body {
    pub name: &'static str,
    pub length: f64,
    pub width: f64,
    pub radius: f64,
}

/// Render the player's own key bindings, including a remapped perspective key.
/// Keep each line short enough for the action bar at larger GUI scales.
fn controls(bindings: &[(&str, &str)]) -> String {
    let mut parts = Vec::new();
    for &(key, label) in bindings {
        parts.push(serde_json::json!({"keybind": format!("key.{key}"), "color": "white"}));
        parts.push(serde_json::json!({"text": label, "color": "gray"}));
    }
    serde_json::Value::Array(parts).to_string()
}

/// Every file driving adds to the pack, as (path, text), for cars of `kinds` built `size`
/// blocks to the metre on a world of `scale` blocks to the metre. With `police`, the driving
/// calls the police chase (`police.rs`): its police cars drive with it, and it hears of
/// cars taken, crashes and speeding.
pub fn pack_files(kinds: &[Body], size: f64, scale: f64, police: bool) -> Vec<(String, String)> {
    let mut out = functions(kinds, size, scale.clamp(0.05, 3.0), police);
    out.extend(predicates());
    out.extend(block_tags());
    out
}

fn f(name: &str, text: impl Into<String>) -> (String, String) {
    (
        format!("data/arnis/function/cars/wheel/{name}.mcfunction"),
        text.into(),
    )
}

/// A speed in metres a second, in the pack's units.
pub(crate) fn speed(mps: f64, scale: f64) -> i32 {
    (mps * scale / 20.0 * SPEED_UNIT).round() as i32
}

/// A change of speed in metres a second squared, per tick, in the pack's units.
fn accel(mps2: f64, scale: f64) -> i32 {
    ((mps2 * scale / 400.0 * SPEED_UNIT).round() as i32).max(1)
}

/// What a kind of car steers and stands on: half its length and width, its axles from its
/// middle, its wheelbase in thousandths of a block, and how fast it turns at full lock for
/// its speed. All `size` blocks to the metre.
pub(crate) fn geometry(body: &Body, size: f64) -> String {
    let axle = 0.3 * body.length * size;
    let radius = body.radius * size;
    format!(
        "{{l:{:.3}d,w:{:.3}d,a:{axle:.3}d,b:{},t:{}}}",
        body.length / 2.0 * size * PROBE_ALONG,
        body.width / 2.0 * size * PROBE_ACROSS,
        (2.0 * axle * 1000.0).round() as i32,
        (CDEG / radius).round() as i32,
    )
}

fn functions(kinds: &[Body], size: f64, scale: f64, police: bool) -> Vec<(String, String)> {
    // A line only the chase has.
    let chase = |line: &'static str| if police { line } else { "" };
    let top = speed(TOP_MPS, scale);
    let gas = accel(GAS, scale);
    let race_gas = accel(RACE_GAS, scale);
    let d = |m: f64| format!("{:.2}", m * size);
    let mut out = Vec::new();

    out.push(f(
        "load",
        format!(
            "# A driven car's speed, steering, fall, speedometer and hint timers.\n\
             scoreboard objectives add arnis.wv dummy\n\
             scoreboard objectives add arnis.ws dummy\n\
             scoreboard objectives add arnis.wy dummy\n\
             scoreboard objectives add arnis.wh dummy\n\
             scoreboard objectives add arnis.wt dummy\n\
             scoreboard players set #wheel_t arnis 0\n\
             scoreboard players set #w_top arnis.car {top}\n\
             scoreboard players set #w_rev arnis.car {rev}\n\
             scoreboard players set #w_gas arnis.car {gas}\n\
             scoreboard players set #w_gas_min arnis.car {gas_min}\n\
             scoreboard players set #w_brake arnis.car {brake}\n\
             scoreboard players set #w_rgas arnis.car {rgas}\n\
             scoreboard players set #w_hand arnis.car {hand}\n\
             scoreboard players set #w_roll arnis.car {roll}\n\
             scoreboard players set #w_air arnis.car {air}\n\
             scoreboard players set #w_grip arnis.car {grip}\n\
             scoreboard players set #w_car_grip arnis.car {car_grip}\n\
             scoreboard players set #w_race_top arnis.car {race_top}\n\
             scoreboard players set #w_race_gas arnis.car {race_gas}\n\
             scoreboard players set #w_race_gas_min arnis.car {race_gas_min}\n\
             scoreboard players set #w_race_brake arnis.car {race_brake}\n\
             scoreboard players set #w_race_grip arnis.car {race_grip}\n\
             scoreboard players set #w_slide arnis.car {slide}\n\
             scoreboard players set #w_knock arnis.car {knock}\n\
             scoreboard players set #w_sweep arnis.car {SWEEP_FROM}\n\
             scoreboard players set #w_climb arnis.car {CLIMB}\n\
             scoreboard players set #w_g arnis.car {GRAVITY}\n\
             scoreboard players set #w_kmh arnis.car {kmh}\n\
             scoreboard players set #zero arnis.car 0\n\
             scoreboard players set #neg1 arnis.car -1\n\
             scoreboard players set #3 arnis.car 3\n\
             scoreboard players set #10 arnis.car 10\n\
             scoreboard players set #17 arnis.car 17\n\
             scoreboard players set #100 arnis.car 100\n\
             scoreboard players set #5730 arnis.car 5730\n\
             scoreboard players set #10000 arnis.car 10000\n\
             scoreboard players set #1e7 arnis.car 10000000\n\
             {police_load}",
            police_load = chase("function arnis:cars/police/load\n"),
            rev = -speed(REVERSE_MPS, scale),
            gas_min = (gas / 10).max(1),
            brake = accel(BRAKE, scale),
            rgas = accel(REVERSE_GAS, scale),
            hand = accel(HANDBRAKE, scale),
            roll = accel(ROLLING, scale),
            air = (i64::from(top) * i64::from(top) / i64::from(accel(AIR_AT_TOP, scale))).max(1),
            grip = (GRIP * scale / 400.0 * SPEED_UNIT * CDEG).round() as i64,
            car_grip = (CAR_GRIP * scale / 400.0 * SPEED_UNIT * CDEG).round() as i64,
            race_top = speed(RACE_TOP_MPS, scale),
            race_gas_min = (race_gas / 10).max(1),
            race_brake = accel(RACE_BRAKE, scale),
            race_grip = (RACE_GRIP * scale / 400.0 * SPEED_UNIT * CDEG).round() as i64,
            slide = speed(SLIDE_MPS, scale),
            knock = speed(KNOCK_MPS, scale),
            kmh = (3.6 * 20.0 / scale * 1000.0).round() as i64,
        ),
    ));

    out.push(f(
        "tick",
        String::from("# Who sits in a car, which a driven car does not stop for, kept to the tick.\n\
         execute as @a[tag=arnis.riding] run function arnis:cars/wheel/riding\n\
         # A rider who presses W or S takes the wheel of the car they sit in. Cars being driven\n\
         # move every tick.\n\
         execute as @a[tag=arnis.riding,tag=!arnis.driving,predicate=arnis:wheel/forward] on vehicle if entity @s[type=block_display,tag=arnis.car.seat] run function arnis:cars/wheel/take\n\
         execute as @a[tag=arnis.riding,tag=!arnis.driving,predicate=arnis:wheel/backward] on vehicle if entity @s[type=block_display,tag=arnis.car.seat] run function arnis:cars/wheel/take\n\
         tag @a[tag=arnis.driving] remove arnis.driving\n\
         execute as @e[type=marker,tag=arnis.car.driven] at @s run function arnis:cars/wheel/drive\n\
         # Someone who gets in learns the keys.\n\
         execute as @a[tag=arnis.riding,tag=!arnis.wheel_hint] run function arnis:cars/wheel/hint\n\
         tag @a[tag=arnis.wheel_hint,tag=!arnis.riding] remove arnis.wheel_hint\n\
         scoreboard players add #wheel_t arnis 1\n\
         execute if score #wheel_t arnis matches 20.. run function arnis:cars/wheel/second\n",
        ) + chase("function arnis:cars/police/tick\n"),
    ));
    out.push(f(
        "riding",
        "tag @s remove arnis.riding\n\
         execute on vehicle if entity @s[type=block_display,tag=arnis.car.seat] on passengers run tag @s add arnis.riding\n",
    ));
    out.push(f(
        "hint",
        format!(
            "tag @s add arnis.wheel_hint\n\
             execute on vehicle if entity @s[type=block_display,tag=arnis.car.seat] on passengers run title @s actionbar {}\n",
            controls(&[("forward", " Drive   "), ("togglePerspective", " View   "), ("sneak", " Exit")])
        ),
    ));
    out.push(f(
        "take",
        format!(
            "# Run as the seat: its car leaves the traffic, if nobody drives it yet.\n\
             {thief}scoreboard players operation #id arnis.car = @s arnis.car\n\
             execute at @s as @e[type=marker,tag=arnis.car,tag=!arnis.car.driven,distance=..14] if score @s arnis.car = #id arnis.car at @s run function arnis:cars/wheel/start\n\
             {done}",
            thief = chase("execute on passengers run tag @s add arnis.thief\n"),
            done = chase("tag @a[tag=arnis.thief] remove arnis.thief\n"),
        ),
    ));
    out.push(f(
        "start",
        format!(
            "{stolen}tag @s add arnis.car.driven\n\
             tag @s remove arnis.car.parked\n\
             tag @s remove arnis.car.home\n\
             tag @s remove arnis.car.gate\n\
             tag @s remove arnis.car.held\n\
             tag @s remove arnis.car.cross\n\
             tag @s remove arnis.car.still\n\
             # A car from the traffic keeps its speed, which the traffic counts per two-tick step.\n\
             execute store result score @s arnis.wv run data get entity @s data.c 5\n\
             execute unless entity @s[tag=arnis.car.race] run scoreboard players operation @s arnis.wv < #w_top arnis.car\n\
             execute if entity @s[tag=arnis.car.race] run scoreboard players operation @s arnis.wv < #w_race_top arnis.car\n\
             scoreboard players set @s arnis.ws 0\n\
             scoreboard players set @s arnis.wy 0\n\
             scoreboard players set @s arnis.wh 0\n\
             scoreboard players set @s arnis.wt {hint}\n\
             # Its size, from its kind.\n\
             data modify storage arnis:wheel g set value {default}\n\
             execute as @e[type=interaction,tag=arnis.car.part,distance=..1.1] if score @s arnis.car = #id arnis.car run function arnis:cars/wheel/kind\n\
             data modify entity @s data.wg set from storage arnis:wheel g\n\
             # It moves every tick now, so its parts glide over one tick.\n\
             execute as @e[type=!interaction,tag=arnis.car.part,distance=..14] if score @s arnis.car = #id arnis.car run data merge entity @s {{teleport_duration:1}}\n",
            stolen = chase("# A car taken from the traffic is stolen; one left parked is not. One pulling over\n\
                             # for the police stops doing so.\n\
                             execute unless entity @s[tag=arnis.car.parked] as @a[tag=arnis.thief] run function arnis:cars/police/stolen\n\
                             tag @s remove arnis.car.yield\n\
                             scoreboard players reset @s arnis.yt\n\
                             scoreboard players reset @s arnis.yo\n\
                             scoreboard players reset @s arnis.ys\n\
                             scoreboard players reset @s arnis.yl\n"),
            hint = HINT_SECONDS * 20,
            default = geometry(&kinds[0], size),
        ),
    ));
    let mut kind = String::from("# Run as the car's box, which knows its kind.\n");
    for body in kinds {
        let _ = writeln!(
            kind,
            "execute if entity @s[tag=arnis.k_{}] run data modify storage arnis:wheel g set value {}",
            body.name,
            geometry(body, size)
        );
        // A parking bay uses a full-size model even on a scaled world.
        if size != 1.0 {
            let _ = writeln!(
                kind,
                "execute if entity @s[tag=arnis.k_park_{}] run data modify storage arnis:wheel g set value {}",
                body.name,
                geometry(body, 1.0)
            );
        }
    }
    out.push(f("kind", kind));

    out.push(f(
        "drive",
        format!("# A car someone drives, each tick: what they press, then its speed, steering and way, its\n\
         # lights and the speedometer.\n\
         scoreboard players operation #id arnis.car = @s arnis.car\n\
         tag @s add arnis.car.me\n\
         scoreboard players set #rider arnis.car 0\n\
         scoreboard players set #kf arnis.car 0\n\
         scoreboard players set #kb arnis.car 0\n\
         scoreboard players set #kl arnis.car 0\n\
         scoreboard players set #kr arnis.car 0\n\
         scoreboard players set #kj arnis.car 0\n\
         scoreboard players set #kh arnis.car 0\n\
         execute as @e[type=block_display,tag=arnis.car.seat,distance=..14] if score @s arnis.car = #id arnis.car on passengers run function arnis:cars/wheel/keys\n\
         {brain}# Nobody at the wheel: the handbrake holds it, and it parks once it stands on the ground.\n\
         execute if score #rider arnis.car matches 0 run scoreboard players set #kj arnis.car 1\n\
         scoreboard players operation #v arnis.car = @s arnis.wv\n\
         scoreboard players operation #s arnis.car = @s arnis.ws\n\
         function arnis:cars/wheel/pedals\n\
         {steer}\
         function arnis:cars/wheel/turn\n\
         function arnis:cars/wheel/go\n\
         {after}{brush}scoreboard players operation @s arnis.wv = #v arnis.car\n\
         scoreboard players operation @s arnis.ws = #s arnis.car\n\
         execute if score #rider arnis.car matches 0 if score #v arnis.car matches 0 if score #y arnis.car = #gt arnis.car at @s run return run function arnis:cars/wheel/leave\n\
         execute at @s run function arnis:cars/wheel/lights\n\
         execute if score #kh arnis.car matches 1 if score @s arnis.wh matches 0 at @s run function arnis:cars/wheel/horn\n\
         scoreboard players add @s arnis.wh 1\n\
         execute if score @s arnis.wh matches 4.. run function arnis:cars/wheel/speedo\n\
         tag @a[tag=arnis.at_wheel] add arnis.driving\n\
         tag @a[tag=arnis.at_wheel] remove arnis.at_wheel\n\
         tag @s remove arnis.car.me\n",
            brain = chase("execute if entity @s[tag=arnis.police] run function arnis:cars/police/brain\n"),
            steer = if police {
                "execute unless entity @s[tag=arnis.police] run function arnis:cars/wheel/steer\n\
                 execute if entity @s[tag=arnis.police] run function arnis:cars/police/wheel\n"
            } else {
                "function arnis:cars/wheel/steer\n"
            },
            after = chase("execute if entity @s[tag=arnis.police] run function arnis:cars/police/after\n"),
            brush = chase("execute if score #walk arnis.car matches 1 unless entity @s[tag=arnis.police] run function arnis:cars/police/brush\n"),
        ),
    ));
    let mut keys = String::from(
        "# Run as the driver: what they hold down this tick.\n\
         scoreboard players set #rider arnis.car 1\n\
         tag @s add arnis.at_wheel\n\
         scoreboard players operation @s arnis.car = #id arnis.car\n",
    );
    for (key, score) in KEYS {
        let _ = writeln!(
            keys,
            "execute if predicate arnis:wheel/{key} run scoreboard players set #{score} arnis.car 1"
        );
    }
    out.push(f("keys", keys));

    out.push(f(
        "pedals",
        "scoreboard players operation #was arnis.car = #v arnis.car\n\
         execute if score #kf arnis.car matches 1 if score #kb arnis.car matches 0 run function arnis:cars/wheel/gas\n\
         execute if score #kb arnis.car matches 1 if score #kf arnis.car matches 0 run function arnis:cars/wheel/back\n\
         execute if score #kf arnis.car = #kb arnis.car run function arnis:cars/wheel/coast\n\
         execute if score #kj arnis.car matches 1 run function arnis:cars/wheel/handbrake\n",
    ));
    // Keep the tuned constants local to each throttle function. A race car
    // and a normal car can be driven by two players on the same tick.
    let gas_function = |prefix: &str, top: &str| {
        format!(
            "# Rolling back, W brakes first.\n\
         scoreboard players operation #d arnis.car = #{prefix}_brake arnis.car\n\
         execute if score #v arnis.car matches ..-1 run return run function arnis:cars/wheel/slow\n\
         # Strong from a standstill, fading towards top speed.\n\
         scoreboard players operation #a arnis.car = #{top} arnis.car\n\
         scoreboard players operation #a arnis.car -= #v arnis.car\n\
         scoreboard players operation #a arnis.car *= #{prefix}_gas arnis.car\n\
         scoreboard players operation #a arnis.car /= #{top} arnis.car\n\
         scoreboard players operation #a arnis.car > #{prefix}_gas_min arnis.car\n\
         scoreboard players operation #v arnis.car += #a arnis.car\n\
         scoreboard players operation #v arnis.car < #{top} arnis.car\n"
        )
    };
    out.push(f(
        "gas",
        String::from("execute if entity @s[tag=arnis.car.race] run return run function arnis:cars/wheel/race_gas\n")
            + chase("execute if entity @s[tag=arnis.police] run return run function arnis:cars/wheel/police_gas\n")
            + &gas_function("w", "w_top"),
    ));
    out.push(f("race_gas", gas_function("w_race", "w_race_top")));
    if police {
        // Same engine as the traffic, with the pursuit controller's higher speed limit.
        out.push(f("police_gas", gas_function("w", "w_ptop")));
    }
    out.push(f(
        "back",
        "# Going forward, S brakes first. Standing, it reverses, slowly.\n\
         scoreboard players operation #d arnis.car = #w_brake arnis.car\n\
         execute if entity @s[tag=arnis.car.race] run scoreboard players operation #d arnis.car = #w_race_brake arnis.car\n\
         execute if score #v arnis.car matches 1.. run return run function arnis:cars/wheel/slow\n\
         scoreboard players operation #v arnis.car -= #w_rgas arnis.car\n\
         scoreboard players operation #v arnis.car > #w_rev arnis.car\n",
    ));
    out.push(f(
        "coast",
        "# No pedal: tyres and air slow the car, the air the more the faster it goes.\n\
         # Above 46340, halve one factor before squaring to stay in signed 32-bit scores.\n\
         scoreboard players operation #d arnis.car = #v arnis.car\n\
         execute if score #v arnis.car matches 46341.. run scoreboard players operation #d arnis.car /= #2 arnis\n\
         scoreboard players operation #d arnis.car *= #v arnis.car\n\
         scoreboard players operation #d arnis.car /= #w_air arnis.car\n\
         execute if score #v arnis.car matches 46341.. run scoreboard players operation #d arnis.car *= #2 arnis\n\
         scoreboard players operation #d arnis.car += #w_roll arnis.car\n\
         function arnis:cars/wheel/slow\n",
    ));
    out.push(f(
        "handbrake",
        "scoreboard players operation #d arnis.car = #w_hand arnis.car\n\
         execute if entity @s[tag=arnis.car.race] run scoreboard players operation #d arnis.car = #w_race_brake arnis.car\n\
         function arnis:cars/wheel/slow\n",
    ));
    out.push(f(
        "slow",
        "# The speed #d nearer a standstill, and no further.\n\
         execute if score #v arnis.car matches 1.. run return run function arnis:cars/wheel/slow_ahead\n\
         execute if score #v arnis.car matches ..-1 run function arnis:cars/wheel/slow_back\n",
    ));
    out.push(f(
        "slow_ahead",
        "scoreboard players operation #v arnis.car -= #d arnis.car\n\
         scoreboard players operation #v arnis.car > #zero arnis.car\n",
    ));
    out.push(f(
        "slow_back",
        "scoreboard players operation #v arnis.car += #d arnis.car\n\
         scoreboard players operation #v arnis.car < #zero arnis.car\n",
    ));
    out.push(f(
        "steer",
        format!(
            "# Unwind towards centre when released, both held or switching direction. Then apply\n\
             # this tick's input, so switching can cross centre by at most a normal tap.\n\
             execute if score #kl arnis.car >= #kr arnis.car if score #s arnis.car matches 1..{STEER_BACK} run scoreboard players set #s arnis.car 0\n\
             execute if score #kl arnis.car >= #kr arnis.car if score #s arnis.car matches 1.. run scoreboard players remove #s arnis.car {STEER_BACK}\n\
             execute if score #kr arnis.car >= #kl arnis.car if score #s arnis.car matches -{STEER_BACK}..-1 run scoreboard players set #s arnis.car 0\n\
             execute if score #kr arnis.car >= #kl arnis.car if score #s arnis.car matches ..-1 run scoreboard players add #s arnis.car {STEER_BACK}\n\
             execute if score #kl arnis.car > #kr arnis.car run scoreboard players remove #s arnis.car {STEER_RATE}\n\
             execute if score #kr arnis.car > #kl arnis.car run scoreboard players add #s arnis.car {STEER_RATE}\n\
             execute if score #s arnis.car matches 101.. run scoreboard players set #s arnis.car 100\n\
             execute if score #s arnis.car matches ..-101 run scoreboard players set #s arnis.car -100\n"
        ),
    ));
    out.push(f(
        "turn",
        "# How fast the car turns, in hundredths of a degree a tick: with its speed round the\n\
         # tightest circle it makes, and at speed no faster than its tyres grip.\n\
         # Round the stored float back to centidegrees so rounding down does not accumulate.\n\
         execute store result score #yaw_was arnis.car run data get entity @s Rotation[0] 10000\n\
         scoreboard players add #yaw_was arnis.car 50\n\
         scoreboard players operation #yaw_was arnis.car /= #100 arnis.car\n\
         scoreboard players operation #av arnis.car = #v arnis.car\n\
         execute if score #av arnis.car matches ..-1 run scoreboard players operation #av arnis.car *= #neg1 arnis.car\n\
         scoreboard players set #dyaw arnis.car 0\n\
         execute if score #av arnis.car matches 0 run return 0\n\
         execute if score #s arnis.car matches 0 run return 0\n\
         execute store result score #t arnis.car run data get entity @s data.wg.t\n\
         scoreboard players operation #t arnis.car *= #av arnis.car\n\
         scoreboard players operation #t arnis.car /= #10000 arnis.car\n\
         scoreboard players operation #g arnis.car = #w_grip arnis.car\n\
         execute if entity @s[tag=!arnis.car.long,tag=!arnis.police] run scoreboard players operation #g arnis.car = #w_car_grip arnis.car\n\
         execute if entity @s[tag=arnis.car.race] run scoreboard players operation #g arnis.car = #w_race_grip arnis.car\n\
         scoreboard players operation #g arnis.car /= #av arnis.car\n\
         scoreboard players operation #t arnis.car < #g arnis.car\n\
         scoreboard players operation #t arnis.car *= #s arnis.car\n\
         # Scoreboard division rounds down. Work in magnitudes to keep both directions equal.\n\
         execute if score #s arnis.car matches ..-1 run scoreboard players operation #t arnis.car *= #neg1 arnis.car\n\
         scoreboard players add #t arnis.car 50\n\
         scoreboard players operation #t arnis.car /= #100 arnis.car\n\
         # The handbrake swings the tail out.\n\
         execute if score #kj arnis.car matches 1 if score #av arnis.car >= #w_slide arnis.car run scoreboard players operation #t arnis.car *= #17 arnis.car\n\
         execute if score #kj arnis.car matches 1 if score #av arnis.car >= #w_slide arnis.car run scoreboard players operation #t arnis.car /= #10 arnis.car\n\
         # Left turns and backing up each reverse the swing.\n\
         execute if score #s arnis.car matches ..-1 run scoreboard players operation #t arnis.car *= #neg1 arnis.car\n\
         execute if score #v arnis.car matches ..-1 run scoreboard players operation #t arnis.car *= #neg1 arnis.car\n\
         scoreboard players operation #dyaw arnis.car = #t arnis.car\n\
         scoreboard players operation #yaw arnis.car = #yaw_was arnis.car\n\
         scoreboard players operation #yaw arnis.car += #dyaw arnis.car\n\
         execute if score #yaw arnis.car matches 18000.. run scoreboard players remove #yaw arnis.car 36000\n\
         execute if score #yaw arnis.car matches ..-18001 run scoreboard players add #yaw arnis.car 36000\n\
         execute store result entity @s Rotation[0] float 0.01 run scoreboard players get #yaw arnis.car\n",
    ));
    out.push(f(
        "go",
        "# Where the car would be after this tick, from its speed and its size.\n\
         scoreboard players set #hit arnis.car 0\n\
         scoreboard players set #walk arnis.car 0\n\
         execute store result storage arnis:wheel m.d double 0.0001 run scoreboard players get #v arnis.car\n\
         execute store result storage arnis:wheel m.h double 0.00005 run scoreboard players get #v arnis.car\n\
         data modify storage arnis:wheel m merge from entity @s data.wg\n\
         execute store result score #half_width arnis.car run data get storage arnis:wheel m.w 10000\n\
         execute store result score #y arnis.car run data get entity @s Pos[1] 1000\n\
         scoreboard players operation #y0 arnis.car = #y arnis.car\n\
         scoreboard players operation #y0 arnis.car /= #1000 arnis\n\
         scoreboard players operation #y0 arnis.car *= #1000 arnis\n\
         # In water it wades.\n\
         execute if block ~ ~0.5 ~ minecraft:water run scoreboard players operation #v arnis.car *= #8 arnis\n\
         execute if block ~ ~0.5 ~ minecraft:water run scoreboard players operation #v arnis.car /= #10 arnis.car\n\
         function arnis:cars/wheel/move with storage arnis:wheel m\n",
    ));
    out.push(f(
        "move",
        "# Check where it would stand and, at speed, sweep the bumper along the way.\n\
         $execute rotated as @s rotated ~ 0 positioned ^ ^ ^$(d) run function arnis:cars/wheel/probe with storage arnis:wheel m\n\
         $execute if score #hit arnis.car matches 0 if score #av arnis.car >= #w_sweep arnis.car rotated as @s rotated ~ 0 positioned ^ ^ ^$(h) run function arnis:cars/wheel/sweep\n\
         execute if score #hit arnis.car matches 1.. run function arnis:cars/wheel/crash\n\
         execute as @e[type=!marker,tag=arnis.car.part,tag=!arnis.car.seat,distance=..1.1] if score @s arnis.car = #id arnis.car run tag @s add arnis.car.go\n\
         $execute if score #hit arnis.car matches 0 rotated as @s rotated ~ 0 run tp @s ^ ^ ^$(d)\n\
         function arnis:cars/wheel/height\n\
         function arnis:cars/wheel/carry\n",
    ));
    // Work outwards from the midpoint in either direction. A pair of extra probes covers
    // another 1.4 blocks per tick. Four pairs cover a race car at 3:1.
    let mut sweep = String::from("function arnis:cars/wheel/ends with storage arnis:wheel m\n");
    for pair in 1..=4 {
        let offset = pair * SWEEP_STEP;
        let _ = writeln!(
            sweep,
            "execute if score #av arnis.car matches ..{} run return 0",
            2 * offset,
        );
        for side in [-offset, offset] {
            let _ = writeln!(
                sweep,
                "execute if score #hit arnis.car matches 0 positioned ^ ^ ^{:.2} run function arnis:cars/wheel/ends with storage arnis:wheel m",
                f64::from(side) / SPEED_UNIT,
            );
        }
    }
    out.push(f("sweep", sweep));
    out.push(f(
        "probe",
        "# The ground under the axles, and the end the car goes towards: a wall there, another car, a\n\
         # train or someone on foot stops it.\n\
         function arnis:cars/wheel/axles with storage arnis:wheel m\n\
         execute if score #v arnis.car matches 0.. if score #sf arnis.car matches 2147483647 run scoreboard players set #hit arnis.car 1\n\
         execute if score #v arnis.car matches ..-1 if score #sr arnis.car matches 2147483647 run scoreboard players set #hit arnis.car 1\n\
         function arnis:cars/wheel/rest\n\
         function arnis:cars/wheel/ends with storage arnis:wheel m\n",
    ));
    out.push(f(
        "axles",
        "$execute positioned ^ ^ ^$(a) run function arnis:cars/wheel/column\n\
         scoreboard players operation #sf arnis.car = #g arnis.car\n\
         $execute positioned ^ ^ ^-$(a) run function arnis:cars/wheel/column\n\
         scoreboard players operation #sr arnis.car = #g arnis.car\n",
    ));
    out.push(f(
        "rest",
        "# An axle over a wall it backs out of rests as the other does, and a car in a wall where\n\
         # it stands stays at its height.\n\
         execute if score #sf arnis.car matches 2147483647 run scoreboard players operation #sf arnis.car = #sr arnis.car\n\
         execute if score #sr arnis.car matches 2147483647 run scoreboard players operation #sr arnis.car = #sf arnis.car\n\
         execute if score #sf arnis.car matches 2147483647 run scoreboard players operation #sf arnis.car = #y arnis.car\n\
         execute if score #sr arnis.car matches 2147483647 run scoreboard players operation #sr arnis.car = #y arnis.car\n",
    ));
    out.push(f(
        "ends",
        "$execute if score #v arnis.car matches 1.. positioned ^ ^ ^$(l) run function arnis:cars/wheel/edge with storage arnis:wheel m\n\
         $execute if score #v arnis.car matches ..-1 positioned ^ ^ ^-$(l) run function arnis:cars/wheel/edge with storage arnis:wheel m\n",
    ));
    let mut edge = String::from(
        "# Run at the middle of a bumper: there and at both its corners.\n\
         function arnis:cars/wheel/corner\n\
         $execute positioned ^$(w) ^ ^ run function arnis:cars/wheel/corner\n\
         $execute positioned ^-$(w) ^ ^ run function arnis:cars/wheel/corner\n",
    );
    // At small scales a car from an ordinary parking bay still has its 1:1 width.
    let widest = kinds
        .iter()
        .map(|body| body.width / 2.0 * size.max(1.0) * PROBE_ACROSS)
        .fold(0.0, f64::max);
    let mut limit = SWEEP_STEP;
    while f64::from(limit) < widest * SPEED_UNIT {
        let _ = writeln!(
            edge,
            "execute if score #half_width arnis.car matches ..{limit} run return 0"
        );
        let offset = f64::from(limit) / SPEED_UNIT;
        limit += SWEEP_STEP;
        for side in [-offset, offset] {
            let _ = writeln!(
                edge,
                "execute if score #hit arnis.car matches 0 positioned ^{side:.2} ^ ^ run function arnis:cars/wheel/obstacle"
            );
        }
    }
    out.push(f("edge", edge));
    let obstacle = "function arnis:cars/wheel/column\n\
                    execute if score #g arnis.car matches 2147483647 run scoreboard players set #hit arnis.car 1\n";
    out.push(f("obstacle", obstacle));
    out.push(f(
        "corner",
        format!("{obstacle}execute if score #hit arnis.car matches 0 run function arnis:cars/wheel/ahead\n"),
    ));
    // At small scales an ordinary bay car is larger than the traffic. Include
    // it in both proximity searches, then use its own unscaled circle tests.
    let car_reach = reach(BODY) * size.max(1.0);
    let any_reach = (reach(LONG_BODY) * size).max(car_reach);
    out.push(f(
        "ahead",
        format!(
            "scoreboard players set #cn arnis.car 0\n\
             execute if entity @e[type=marker,tag=arnis.car,tag=!arnis.car.me,distance=..{any_reach:.2}] run scoreboard players set #cn arnis.car 1\n\
             execute if entity @e[type=item_display,tag=arnis.parked,distance=..{car_reach:.2}] run scoreboard players set #cn arnis.car 1\n\
             execute if score #cn arnis.car matches 1 run function arnis:cars/wheel/cars\n\
             execute if entity @e[type=interaction,tag=arnis.tp,distance=..{train}] run scoreboard players set #hit arnis.car 1\n\
             # A driver goes through people walking, who come to no harm; the police stop for them.\n\
             execute if score #hit arnis.car matches 0 if entity @s[tag=arnis.police] if entity @e[tag=arnis.walker,distance=..{person}] run scoreboard players set #hit arnis.car 2\n\
             execute unless entity @s[tag=arnis.police] if entity @e[tag=arnis.walker,distance=..{person}] run scoreboard players set #walk arnis.car 1\n\
             execute if score #hit arnis.car matches 0 if entity @a[gamemode=!spectator,tag=!arnis.riding,distance=..{person}] run scoreboard players set #hit arnis.car 2\n",
            train = d(1.6),
            person = d(0.8),
        ),
    ));
    out.push(f(
        "cars",
        format!(
            "# Another car close by, moving or parked: whether this spot is inside its body, turned\n\
             # as it is. The car is moved here for that a moment; it is put where it goes after.\n\
             tp @s ~ ~ ~\n\
             execute as @e[type=marker,tag=arnis.car,tag=!arnis.car.long,tag=!arnis.car.me,distance=..{car_reach:.2}] at @s rotated as @s rotated ~ 0 run function arnis:cars/wheel/body\n\
             execute as @e[type=marker,tag=arnis.car.long,tag=!arnis.car.me,distance=..{long}] at @s rotated as @s rotated ~ 0 run function arnis:cars/wheel/body_long\n\
             # The cars still standing in their original bays.\n\
             execute as @e[type=item_display,tag=arnis.parked,distance=..{car_reach:.2}] at @s rotated as @s rotated ~ 0 run function arnis:cars/wheel/body\n",
            long = d(reach(LONG_BODY)),
        ),
    ));
    let mut body = String::new();
    if size != 1.0 {
        body.push_str("execute if entity @s[tag=arnis.car.full] run return run function arnis:cars/wheel/body_full\n");
        out.push(f(
            "body_full",
            circles(BODY, &|v| format!("{v:.2}"), police),
        ));
    }
    body.push_str(&circles(BODY, &d, police));
    out.push(f("body", body));
    out.push(f("body_long", circles(LONG_BODY, &d, police)));
    out.push(f(
        "column",
        "# The ground at a spot, in thousandths of a block, from the layer the wheels are in down\n\
         # to three below, a bottom slab as half. A wall there, or no room over it, is no ground.\n\
         scoreboard players set #g arnis.car 2147483647\n\
         execute unless loaded ~ ~ ~ run return 0\n\
         execute align y run function arnis:cars/wheel/layers\n",
    ));
    out.push(f(
        "layers",
        "execute if block ~ ~1 ~ #arnis:car_wall run return 0\n\
         execute unless block ~ ~1 ~ #arnis:car_pass run return 0\n\
         execute if block ~ ~ ~ #arnis:car_wall run return 0\n\
         scoreboard players operation #g arnis.car = #y0 arnis.car\n\
         execute if block ~ ~ ~ #minecraft:slabs[type=bottom] run return run scoreboard players add #g arnis.car 500\n\
         execute unless block ~ ~ ~ #arnis:car_pass run return run scoreboard players add #g arnis.car 1000\n\
         execute if block ~ ~-1 ~ #minecraft:slabs[type=bottom] run return run scoreboard players remove #g arnis.car 500\n\
         execute unless block ~ ~-1 ~ #arnis:car_pass run return 0\n\
         execute if block ~ ~-2 ~ #minecraft:slabs[type=bottom] run return run scoreboard players remove #g arnis.car 1500\n\
         execute unless block ~ ~-2 ~ #arnis:car_pass run return run scoreboard players remove #g arnis.car 1000\n\
         execute if block ~ ~-3 ~ #minecraft:slabs[type=bottom] run return run scoreboard players remove #g arnis.car 2500\n\
         execute unless block ~ ~-3 ~ #arnis:car_pass run return run scoreboard players remove #g arnis.car 2000\n\
         scoreboard players remove #g arnis.car 4000\n",
    ));
    out.push(f(
        "crash",
        String::from("# Stopped where it stood, as it was turned, and still coming down if it was falling. Into\n\
         # a wall, a train or another car it knocks.\n\
         tp @s ~ ~ ~\n\
         execute unless score #dyaw arnis.car matches 0 store result entity @s Rotation[0] float 0.01 run scoreboard players get #yaw_was arnis.car\n\
         scoreboard players set #dyaw arnis.car 0\n\
         execute if score #hit arnis.car matches 1 if score #av arnis.car >= #w_knock arnis.car run playsound minecraft:entity.zombie.attack_iron_door neutral @a ~ ~ ~ 0.8 0.8\n\
         scoreboard players set #v arnis.car 0\n\
         execute rotated as @s rotated ~ 0 run function arnis:cars/wheel/axles with storage arnis:wheel m\n\
         function arnis:cars/wheel/rest\n",
        ) + chase(
            "function arnis:cars/police/bump\n\
             tag @e[tag=arnis.car.bumped] remove arnis.car.bumped\n",
        ),
    ));
    out.push(f(
        "height",
        "# Resting on both axles: between them, or on the higher one over a drop. Up a step\n\
         # quickly, down by falling.\n\
         scoreboard players operation #dh arnis.car = #sf arnis.car\n\
         scoreboard players operation #dh arnis.car -= #sr arnis.car\n\
         scoreboard players operation #gt arnis.car = #sf arnis.car\n\
         scoreboard players operation #gt arnis.car += #sr arnis.car\n\
         scoreboard players operation #gt arnis.car /= #2 arnis\n\
         execute if score #dh arnis.car matches 1201.. run scoreboard players operation #gt arnis.car = #sf arnis.car\n\
         execute if score #dh arnis.car matches ..-1201 run scoreboard players operation #gt arnis.car = #sr arnis.car\n\
         execute if score #dh arnis.car matches 1201.. run scoreboard players set #dh arnis.car 1200\n\
         execute if score #dh arnis.car matches ..-1201 run scoreboard players set #dh arnis.car -1200\n\
         scoreboard players operation #dy arnis.car = #gt arnis.car\n\
         scoreboard players operation #dy arnis.car -= #y arnis.car\n\
         execute if score #dy arnis.car matches 0.. run function arnis:cars/wheel/climb\n\
         execute if score #dy arnis.car matches ..-1 run function arnis:cars/wheel/fall\n\
         execute store result entity @s Pos[1] double 0.001 run scoreboard players get #y arnis.car\n\
         # Nose up or down with the ground, eased in.\n\
         execute store result score #wb arnis.car run data get entity @s data.wg.b\n\
         scoreboard players operation #p arnis.car = #dh arnis.car\n\
         scoreboard players operation #p arnis.car *= #5730 arnis.car\n\
         scoreboard players operation #p arnis.car /= #wb arnis.car\n\
         scoreboard players operation #p arnis.car *= #neg1 arnis.car\n\
         execute store result score #was_p arnis.car run data get entity @s Rotation[1] 100\n\
         scoreboard players operation #p arnis.car -= #was_p arnis.car\n\
         scoreboard players operation #p arnis.car /= #3 arnis.car\n\
         scoreboard players operation #p arnis.car += #was_p arnis.car\n\
         execute store result entity @s Rotation[1] float 0.01 run scoreboard players get #p arnis.car\n",
    ));
    out.push(f(
        "climb",
        "scoreboard players operation #dy arnis.car < #w_climb arnis.car\n\
         scoreboard players operation #y arnis.car += #dy arnis.car\n\
         scoreboard players set @s arnis.wy 0\n",
    ));
    out.push(f(
        "fall",
        "scoreboard players operation @s arnis.wy -= #w_g arnis.car\n\
         scoreboard players operation #y arnis.car += @s arnis.wy\n\
         execute if score #y arnis.car <= #gt arnis.car run scoreboard players set @s arnis.wy 0\n\
         scoreboard players operation #y arnis.car > #gt arnis.car\n",
    ));
    out.push(f(
        "carry",
        "# Run where the car stood: its parts follow it, the model a block up, and the seat with its\n\
         # rider where it sits.\n\
         tp @e[tag=arnis.car.go,distance=..1.1] @s\n\
         execute at @s run tp @e[tag=arnis.car.go,tag=arnis.car.lift,distance=..0.1] ~ ~1 ~\n\
         execute at @s run tag @e[tag=arnis.car.go,distance=..1.1] remove arnis.car.go\n\
         execute at @s run function arnis:cars/seat_move with entity @s data\n",
    ));
    out.push(f(
        "lights",
        "# Brake lights while braking and standing. Walkers at a kerb wait only for cars that move.\n\
         scoreboard players set #b arnis.car 0\n\
         execute if score #v arnis.car matches 0 run scoreboard players set #b arnis.car 1\n\
         execute if score #kb arnis.car matches 1 if score #was arnis.car matches 1.. run scoreboard players set #b arnis.car 1\n\
         execute if score #kf arnis.car matches 1 if score #was arnis.car matches ..-1 run scoreboard players set #b arnis.car 1\n\
         execute if score #kj arnis.car matches 1 run scoreboard players set #b arnis.car 1\n\
         execute store result score #bw arnis.car run data get entity @s data.b\n\
         execute unless score #b arnis.car = #bw arnis.car run function arnis:cars/brake_switch\n\
         execute if score #v arnis.car matches 0 run tag @s add arnis.car.still\n\
         execute unless score #v arnis.car matches 0 run tag @s remove arnis.car.still\n",
    ));
    out.push(f(
        "horn",
        "playsound minecraft:block.note_block.bit neutral @a ~ ~1 ~ 1.5 0.71\n\
         playsound minecraft:block.note_block.bit neutral @a ~ ~1 ~ 1.5 0.89\n",
    ));
    let mut speedo = format!(
        "scoreboard players set @s arnis.wh 0\n\
         scoreboard players operation #kmh arnis.car = #av arnis.car\n\
         scoreboard players operation #kmh arnis.car *= #w_kmh arnis.car\n\
         scoreboard players operation #kmh arnis.car /= #1e7 arnis.car\n\
         execute if score @s arnis.wt matches 1.. run scoreboard players remove @s arnis.wt 4\n\
         execute if score @s arnis.wt matches {second_half}.. run return run title @a[tag=arnis.at_wheel] actionbar {motion}\n\
         execute if score @s arnis.wt matches 1.. run return run title @a[tag=arnis.at_wheel] actionbar {extras}\n",
        second_half = HINT_SECONDS * 20 / 2,
        motion = controls(&[("forward", " Gas   "), ("back", " Brake / reverse   "), ("left", " "), ("right", " Steer")]),
        extras = controls(&[("jump", " Handbrake   "), ("sprint", " Horn   "), ("togglePerspective", " View")]),
    );
    // With the chase on, its speedometer shows the stars too.
    if police {
        speedo
            .push_str("execute as @a[tag=arnis.at_wheel] run function arnis:cars/police/speedo\n");
    } else {
        speedo.push_str(
            "execute if score #v arnis.car matches 0.. run title @a[tag=arnis.at_wheel] actionbar [{\"color\":\"white\",\"score\":{\"name\":\"#kmh\",\"objective\":\"arnis.car\"}},{\"color\":\"gray\",\"text\":\" km/h\"}]\n\
             execute if score #v arnis.car matches ..-1 run title @a[tag=arnis.at_wheel] actionbar [{\"color\":\"gold\",\"text\":\"R  \"},{\"color\":\"white\",\"score\":{\"name\":\"#kmh\",\"objective\":\"arnis.car\"}},{\"color\":\"gray\",\"text\":\" km/h\"}]\n",
        );
    }
    out.push(f("speedo", speedo));
    out.push(f(
        "leave",
        "# Nobody at the wheel any more: the car stands where it was left, level and lights off,\n\
         # until someone drives it again or everyone has gone.\n\
         tag @s remove arnis.car.driven\n\
         tag @s remove arnis.car.me\n\
         tag @s add arnis.car.parked\n\
         tag @s add arnis.car.still\n\
         data modify entity @s data.c set value 0\n\
         data modify entity @s data.q set value 0\n\
         data modify entity @s Rotation[1] set value 0.0f\n\
         scoreboard players reset @s arnis.wv\n\
         scoreboard players reset @s arnis.ws\n\
         scoreboard players reset @s arnis.wy\n\
         scoreboard players reset @s arnis.wh\n\
         scoreboard players reset @s arnis.wt\n\
         execute as @e[type=!interaction,tag=arnis.car.part,distance=..14] if score @s arnis.car = #id arnis.car run data merge entity @s {teleport_duration:2}\n\
         execute as @e[type=!marker,tag=arnis.car.part,tag=!arnis.car.seat,distance=..1.1] if score @s arnis.car = #id arnis.car run tag @s add arnis.car.go\n\
         function arnis:cars/wheel/carry\n\
         scoreboard players set #b arnis.car 0\n\
         function arnis:cars/brake_switch\n\
         execute as @a[scores={arnis.car=1..}] if score @s arnis.car = #id arnis.car run function arnis:cars/wheel/out\n",
    ));
    out.push(f(
        "out",
        "scoreboard players reset @s arnis.car\n\
         title @s actionbar \"\"\n",
    ));
    out.push(f(
        "second",
        "scoreboard players set #wheel_t arnis 0\n\
         # A parked car someone got into and out of again without driving has its seat cleared,\n\
         # so it can be got into again.\n\
         execute as @e[type=marker,tag=arnis.car.parked,tag=arnis.car.ridden] at @s run function arnis:cars/wheel/vacant\n\
         execute as @e[type=marker,tag=arnis.car.parked,tag=!arnis.car.home,tag=!arnis.car.race] at @s run function arnis:cars/wheel/tow\n",
    ));
    out.push(f(
        "vacant",
        "scoreboard players operation #id arnis.car = @s arnis.car\n\
         function arnis:cars/seat_check\n",
    ));
    out.push(f(
        "tow",
        format!(
            "# A car left standing where nobody has been near it for a while is removed, so a lane\n\
             # it stands in does not stay blocked.\n\
             execute if entity @a[distance=..{TOW_NEAR}] run return run data modify entity @s data.q set value 0\n\
             execute store result score #q arnis.car run data get entity @s data.q\n\
             scoreboard players add #q arnis.car 1\n\
             execute store result entity @s data.q int 1 run scoreboard players get #q arnis.car\n\
             execute if score #q arnis.car matches {TOW_AFTER}.. run function arnis:cars/despawn\n"
        ),
    ));
    out
}

/// The same driving for the Bedrock script, in blocks and ticks: speeds in blocks a tick,
/// changes of speed in blocks a tick squared, steering in fractions of full lock a tick.
pub fn bedrock_rules(scale: f64) -> serde_json::Value {
    let s = scale.clamp(0.05, 3.0);
    // Speed follows the map. Collision distances follow the rendered models,
    // which CarNetwork keeps at least 0.4 blocks to the metre, as on Java.
    let size = s.max(0.4);
    let v = |mps: f64| mps * s / 20.0;
    let a = |mps2: f64| mps2 * s / 400.0;
    serde_json::json!({
        "top": v(TOP_MPS),
        "reverse": v(REVERSE_MPS),
        "gas": a(GAS),
        "brake": a(BRAKE),
        "rgas": a(REVERSE_GAS),
        "hand": a(HANDBRAKE),
        "roll": a(ROLLING),
        "air": a(AIR_AT_TOP),
        "grip": a(GRIP),
        "car_grip": a(CAR_GRIP),
        "race": {
            "top": v(RACE_TOP_MPS),
            "gas": a(RACE_GAS),
            "brake": a(RACE_BRAKE),
            "hand": a(RACE_BRAKE),
            "car_grip": a(RACE_GRIP),
        },
        "slide": v(SLIDE_MPS),
        "knock": v(KNOCK_MPS),
        "sweep_from": f64::from(SWEEP_FROM) / SPEED_UNIT,
        "sweep_step": f64::from(SWEEP_STEP) / SPEED_UNIT,
        "steer_rate": f64::from(STEER_RATE) / 100.0,
        "steer_back": f64::from(STEER_BACK) / 100.0,
        "climb": f64::from(CLIMB) / 1000.0,
        "gravity": f64::from(GRAVITY) / 1000.0,
        "hint": HINT_SECONDS,
        "tow_after": TOW_AFTER,
        "tow_near": TOW_NEAR,
        "kmh": 3.6 * 20.0 / s,
        "body": BODY.0.iter().map(|m| m * size).collect::<Vec<_>>(),
        "body_r": BODY.1 * size,
        "full_body": BODY.0,
        "full_body_r": BODY.1,
        "long_body": LONG_BODY.0.iter().map(|m| m * size).collect::<Vec<_>>(),
        "long_body_r": LONG_BODY.1 * size,
        "person": 0.8 * size,
    })
}

/// A kind of car as the Bedrock script drives it, `size` blocks to the metre: half its
/// length and width, its axles from its middle, and the radius it turns round, in blocks.
pub fn bedrock_kind(body: &Body, size: f64) -> serde_json::Value {
    serde_json::json!([
        body.length / 2.0 * size * PROBE_ALONG,
        body.width / 2.0 * size * PROBE_ACROSS,
        0.3 * body.length * size,
        body.radius * size,
    ])
}

/// How far from a spot the middle of a car with this body can be while the spot is inside it.
fn reach((along, radius): (&[f64], f64)) -> f64 {
    along.iter().fold(0.0f64, |m, a| m.max(a.abs())) + radius + 0.1
}

/// Run as another car: whether the driven car, moved to the spot checked, is in its body.
/// With `bumped`, a car hit is tagged so, for the police chase to tell what was hit.
fn circles((along, radius): (&[f64], f64), d: &impl Fn(f64) -> String, bumped: bool) -> String {
    let mut out = String::new();
    let hit = if bumped { "#in" } else { "#hit" };
    if bumped {
        out.push_str("scoreboard players set #in arnis.car 0\n");
    }
    for a in along {
        let _ = writeln!(
            out,
            "execute positioned ^ ^ ^{} if entity @e[type=marker,tag=arnis.car.me,distance=..{}] run scoreboard players set {hit} arnis.car 1",
            d(*a),
            d(radius),
        );
    }
    if bumped {
        out.push_str(
            "execute if score #in arnis.car matches 1 run scoreboard players set #hit arnis.car 1\n\
             execute if score #in arnis.car matches 1 run tag @s add arnis.car.bumped\n",
        );
    }
    out
}

/// What a driver holds down, from the input the game reports: in the base layer's form, in
/// 26.2's and in 26.3's.
pub(crate) fn predicates() -> Vec<(String, String)> {
    let mut out = Vec::new();
    for (key, _) in KEYS {
        let path = format!("data/arnis/predicate/wheel/{key}.json");
        out.push((
            path.clone(),
            format!(
                "{{\"condition\":\"minecraft:entity_properties\",\"entity\":\"this\",\"predicate\":{{\"type_specific\":{{\"type\":\"minecraft:player\",\"input\":{{\"{key}\":true}}}}}}}}\n"
            ),
        ));
        out.push((
            format!("ov107/{path}"),
            format!(
                "{{\"condition\":\"minecraft:entity_properties\",\"entity\":\"this\",\"predicate\":{{\"minecraft:type_specific/player\":{{\"input\":{{\"{key}\":true}}}}}}}}\n"
            ),
        ));
        out.push((
            format!("ov121/{path}"),
            format!(
                "{{\"type\":\"minecraft:entity_properties\",\"entity\":\"this\",\"predicate\":{{\"minecraft:type_specific/player\":{{\"input\":{{\"{key}\":true}}}}}}}}\n"
            ),
        ));
    }
    out
}

/// Blocks a car drives through, and blocks it never climbs however low they are. None is
/// required, so a block or tag a version lacks leaves the rest working.
fn block_tags() -> Vec<(String, String)> {
    let tag = |values: &[&str]| {
        let entries: Vec<String> = values
            .iter()
            .map(|id| format!("{{\"id\":\"{id}\",\"required\":false}}"))
            .collect();
        format!("{{\"values\":[{}]}}\n", entries.join(","))
    };
    let pass = [
        "#minecraft:replaceable",
        "#minecraft:small_flowers",
        "#minecraft:saplings",
        "#minecraft:rails",
        "#minecraft:wool_carpets",
        "#minecraft:all_signs",
        "#minecraft:banners",
        "#minecraft:buttons",
        "#minecraft:pressure_plates",
        "#minecraft:crops",
        "minecraft:sunflower",
        "minecraft:lilac",
        "minecraft:peony",
        "minecraft:rose_bush",
        "minecraft:pitcher_plant",
        "minecraft:moss_carpet",
        "minecraft:pale_moss_carpet",
        "minecraft:pink_petals",
        "minecraft:wildflowers",
        "minecraft:leaf_litter",
        "minecraft:bush",
        "minecraft:firefly_bush",
        "minecraft:cactus_flower",
        "minecraft:torch",
        "minecraft:wall_torch",
        "minecraft:soul_torch",
        "minecraft:soul_wall_torch",
        "minecraft:redstone_torch",
        "minecraft:redstone_wall_torch",
        "minecraft:redstone_wire",
        "minecraft:lever",
        "minecraft:tripwire",
        "minecraft:tripwire_hook",
        "minecraft:sugar_cane",
        "minecraft:sweet_berry_bush",
        "minecraft:ladder",
        "minecraft:lily_pad",
    ];
    let wall = [
        "#minecraft:fences",
        "#minecraft:walls",
        "#minecraft:fence_gates",
        "#minecraft:leaves",
        "#minecraft:bars",
        "#minecraft:chains",
        "minecraft:iron_bars",
        "minecraft:chain",
        "minecraft:glass_pane",
        "minecraft:white_stained_glass_pane",
        "minecraft:orange_stained_glass_pane",
        "minecraft:magenta_stained_glass_pane",
        "minecraft:light_blue_stained_glass_pane",
        "minecraft:yellow_stained_glass_pane",
        "minecraft:lime_stained_glass_pane",
        "minecraft:pink_stained_glass_pane",
        "minecraft:gray_stained_glass_pane",
        "minecraft:light_gray_stained_glass_pane",
        "minecraft:cyan_stained_glass_pane",
        "minecraft:purple_stained_glass_pane",
        "minecraft:blue_stained_glass_pane",
        "minecraft:brown_stained_glass_pane",
        "minecraft:green_stained_glass_pane",
        "minecraft:red_stained_glass_pane",
        "minecraft:black_stained_glass_pane",
        "minecraft:cactus",
        "minecraft:bamboo",
        "minecraft:barrier",
        "minecraft:bell",
        "minecraft:end_rod",
        "minecraft:lightning_rod",
    ];
    vec![
        (
            "data/arnis/tags/block/car_pass.json".to_string(),
            tag(&pass),
        ),
        (
            "data/arnis/tags/block/car_wall.json".to_string(),
            tag(&wall),
        ),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kinds() -> Vec<Body> {
        vec![
            Body {
                name: "sedan",
                length: 4.6,
                width: 1.82,
                radius: 4.83,
            },
            Body {
                name: "bus",
                length: 10.0,
                width: 2.5,
                radius: 12.0,
            },
        ]
    }

    fn file<'a>(files: &'a [(String, String)], name: &str) -> &'a str {
        &files
            .iter()
            .find(|(p, _)| p.ends_with(&format!("/wheel/{name}.mcfunction")))
            .unwrap()
            .1
    }

    fn load_number(files: &[(String, String)], name: &str) -> i64 {
        file(files, "load")
            .lines()
            .find(|l| l.contains(&format!(" #{name} arnis.car ")))
            .and_then(|l| l.rsplit(' ').next())
            .unwrap()
            .parse()
            .unwrap()
    }

    #[test]
    fn the_numbers_come_out_as_a_car_drives() {
        // At 1:1, 27 m/s is 1.35 blocks a tick, and from a standstill the gas adds 0.01 blocks
        // a tick each tick.
        assert_eq!(speed(TOP_MPS, 1.0), 13_500);
        assert_eq!(accel(GAS, 1.0), 100);
        assert_eq!(accel(BRAKE, 1.0), 200);
        let files = pack_files(&kinds(), 1.0, 1.0, false);
        let kmh = |v: i64| v * load_number(&files, "w_kmh") / 10_000_000;
        assert_eq!(kmh(13_500), 97);
        // Up to 50 km/h in four to six and a half seconds, by the pack's own arithmetic.
        let (top, gas) = (load_number(&files, "w_top"), load_number(&files, "w_gas"));
        let (mut v, mut ticks) = (0i64, 0);
        while kmh(v) < 50 {
            v += ((top - v) * gas / top).max(load_number(&files, "w_gas_min"));
            ticks += 1;
        }
        assert!((80..130).contains(&ticks), "{ticks}");
        // No score overflows at the largest world scale.
        let files = pack_files(&kinds(), 3.0, 3.0, false);
        let top = load_number(&files, "w_top");
        assert!(top * top < i64::from(i32::MAX));
        assert!(top * load_number(&files, "w_kmh") < i64::from(i32::MAX));
        assert!(load_number(&files, "w_grip") < i64::from(i32::MAX));
        assert!(load_number(&files, "w_car_grip") < i64::from(i32::MAX));
    }

    #[test]
    fn a_race_tune_matches_bedrock_and_stays_within_the_scoreboard() {
        for scale in [0.05_f64, 0.4, 1.0, 2.2, 2.25, 3.0] {
            let java = pack_files(&kinds(), scale.max(0.4), scale, true);
            let rules = bedrock_rules(scale);
            let racing = &rules["race"];
            let score = |name| load_number(&java, name);
            let top = score("w_race_top");
            let gas = score("w_race_gas");
            let brake = score("w_race_brake");
            let grip = score("w_race_grip");
            for (key, n) in [
                ("top", top),
                ("gas", gas),
                ("brake", brake),
                ("hand", brake),
            ] {
                assert_eq!(
                    n,
                    (racing[key].as_f64().unwrap() * SPEED_UNIT).round() as i64
                );
            }
            assert_eq!(
                grip,
                (racing["car_grip"].as_f64().unwrap() * SPEED_UNIT * CDEG).round() as i64
            );
            assert!(top > score("w_top") && gas > score("w_gas"));
            assert!(brake > score("w_brake") && grip > score("w_car_grip"));
            assert!(file(&java, "gas").contains("if entity @s[tag=arnis.car.race] run return run function arnis:cars/wheel/race_gas"));
            assert!(file(&java, "race_gas").contains("#w_race_top"));
            assert!(file(&java, "coast")
                .contains("matches 46341.. run scoreboard players operation #d arnis.car /= #2"));
            let square = if top > 46_340 {
                top / 2 * top
            } else {
                top * top
            };
            for largest in [square, top * gas, top * score("w_kmh"), grip] {
                assert!(largest > 0 && largest <= i64::from(i32::MAX));
            }
            assert!(top * 40 <= 255 * SPEED_UNIT as i64);
            let mut v = 0;
            let mut ticks = 0;
            while ticks < 120 && v < i64::from(speed(100.0 / 3.6, scale)) {
                v += ((top - v) * gas / top).max(score("w_race_gas_min"));
                ticks += 1;
            }
            assert!(
                (90..120).contains(&ticks),
                "0–100 at {scale}: {ticks} ticks"
            );
        }
    }

    #[test]
    fn pursuit_throttle_keeps_the_police_limit_separate_from_drivers() {
        let files = pack_files(&kinds(), 1.0, 1.0, true);
        let gas = file(&files, "gas");
        assert!(gas.contains(
            "if entity @s[tag=arnis.police] run return run function arnis:cars/wheel/police_gas"
        ));
        let police = file(&files, "police_gas");
        // The falloff, divisor and final clamp must all use the same top speed.
        for (text, top) in [
            (gas, "#w_top"),
            (police, "#w_ptop"),
            (file(&files, "race_gas"), "#w_race_top"),
        ] {
            assert_eq!(text.matches(top).count(), 3);
        }
        assert!(police.contains("#w_gas ") && !police.contains("#w_race"));
        let without = pack_files(&kinds(), 1.0, 1.0, false);
        assert!(!without
            .iter()
            .any(|(path, text)| path.contains("police_gas")
                || text.contains("police_gas")
                || text.contains("#w_ptop")));
    }

    #[test]
    fn small_bedrock_worlds_keep_the_rendered_collision_size_and_scaled_speed() {
        let minimum = bedrock_rules(0.4);
        assert_eq!(minimum["body_r"], BODY.1 * 0.4);
        assert_eq!(minimum["long_body_r"], LONG_BODY.1 * 0.4);
        for scale in [0.05, 0.2, 0.39] {
            let rules = bedrock_rules(scale);
            for key in ["body", "body_r", "long_body", "long_body_r", "person"] {
                assert_eq!(rules[key], minimum[key], "{key} at {scale}");
            }
            assert_eq!(rules["top"], TOP_MPS * scale / 20.);
            assert_eq!(rules["race"]["top"], RACE_TOP_MPS * scale / 20.);
        }
    }

    #[test]
    fn a_car_in_its_original_bay_is_not_towed_and_drives_at_its_model_size() {
        for scale in [0.4, 1.0, 3.0] {
            let cars = kinds();
            let java = pack_files(&cars, scale, scale, false);
            let sizes = file(&java, "kind");
            let park = format!(
                "tag=arnis.k_park_sedan] run data modify storage arnis:wheel g set value {}",
                geometry(&cars[0], 1.0)
            );
            assert_eq!(sizes.contains(&park), scale != 1.0);
            let body = file(&java, "body");
            let unit = pack_files(&cars, 1.0, 1.0, false);
            let rules = bedrock_rules(scale);
            assert_eq!(rules["full_body"], bedrock_rules(1.0)["body"]);
            assert_eq!(rules["full_body_r"], bedrock_rules(1.0)["body_r"]);
            if scale != 1.0 {
                assert!(body.starts_with("execute if entity @s[tag=arnis.car.full] run return run function arnis:cars/wheel/body_full\n"));
                assert_eq!(file(&java, "body_full"), file(&unit, "body"));
            } else {
                assert!(!body.contains("body_full"));
            }
            if scale < 1.0 {
                // A full-size parked car is longer than even a scaled bus.
                for function in ["ahead", "cars"] {
                    let code = file(&java, function);
                    assert!(code.contains("tag=!arnis.car.me,distance=..2.90]"));
                    assert!(code.contains("tag=arnis.parked,distance=..2.90]"));
                }
            }
            assert!(file(&java, "start").contains("tag @s remove arnis.car.home"));
            assert!(file(&java, "second").contains(
                "tag=arnis.car.parked,tag=!arnis.car.home,tag=!arnis.car.race] at @s run function arnis:cars/wheel/tow"
            ));
        }
    }

    #[test]
    fn turning_is_tight_when_slow_and_held_by_grip_when_fast() {
        let files = pack_files(&kinds(), 1.0, 1.0, false);
        let grip = load_number(&files, "w_grip");
        let bus = file(&files, "kind").lines().next_back().unwrap();
        let tight: i64 = bus
            .rsplit(",t:")
            .next()
            .unwrap()
            .trim_end_matches('}')
            .parse()
            .unwrap();
        let turn = |v: i64| (v * tight / 10_000).min(grip / v);
        let radius = |v: i64| (v as f64 / SPEED_UNIT) / (turn(v) as f64 / CDEG);
        // A bus at walking pace goes round a circle of 12 m.
        let slow = i64::from(speed(2.0, 1.0));
        assert!((radius(slow) - 12.0).abs() < 0.5, "{}", radius(slow));
        // At top speed the tyres hold it: no tighter than 8 m/s² sideways allows.
        let top = i64::from(speed(TOP_MPS, 1.0));
        assert!(radius(top) > TOP_MPS * TOP_MPS / GRIP * 0.95);
    }

    #[test]
    fn a_wide_bumper_checks_for_posts_without_more_entity_searches() {
        let files = pack_files(&kinds(), 3.0, 3.0, true);
        assert!(file(&files, "go")
            .contains("#half_width arnis.car run data get storage arnis:wheel m.w 10000"));
        let edge = file(&files, "edge");
        assert_eq!(
            edge.matches("run function arnis:cars/wheel/corner").count(),
            2
        );
        assert!(!file(&files, "obstacle").contains("wheel/ahead"));
        assert_eq!(bedrock_rules(3.0)["sweep_step"], 0.7);
        // The widest bus is 2.5 m, at up to three blocks per metre. Check
        // each milliblock, including the cutoffs and full-size parked cars.
        let max = (2.5_f64 * 3.0 / 2.0 * PROBE_ACROSS * 1000.0).round() as i32;
        for half in 1..=max {
            let w = f64::from(half) / 1000.0;
            let mut probes = vec![-w, 0.0, w];
            for line in edge.lines() {
                if let Some((_, limit)) = line.split_once("#half_width arnis.car matches ..") {
                    if half * 10
                        <= limit
                            .split_whitespace()
                            .next()
                            .unwrap()
                            .parse::<i32>()
                            .unwrap()
                    {
                        break;
                    }
                }
                if line.ends_with("/obstacle") {
                    let (_, at) = line.split_once("positioned ^").unwrap();
                    probes.push(at.split_whitespace().next().unwrap().parse().unwrap());
                }
            }
            probes.sort_by(f64::total_cmp);
            assert_eq!(
                probes.len(),
                3 + 2 * ((half - 1) * 10 / SWEEP_STEP) as usize
            );
            assert_eq!((probes[0], probes[probes.len() - 1]), (-w, w));
            assert!(
                probes.windows(2).all(|p| p[1] - p[0] <= 0.70001),
                "{probes:?}"
            );
        }
    }

    #[test]
    fn a_fast_bumper_cannot_skip_a_block_between_probes() {
        let files = pack_files(&kinds(), 3.0, 3.0, true);
        assert!(file(&files, "move")
            .contains("positioned ^ ^ ^$(h) run function arnis:cars/wheel/sweep"));
        let sweep = file(&files, "sweep");
        // Read the generated offsets, including at the transitions to additional probes.
        let race = f64::from(speed(RACE_TOP_MPS, 3.0)) / SPEED_UNIT;
        for v in [
            0.4, 1.35, 1.4, 1.4001, 2.8, 2.8001, 4.05, 4.2, 4.2001, 4.65, 5.6, 5.6001, race,
        ] {
            let mut probes = vec![0.0, v / 2.0, v];
            for line in sweep.lines() {
                if let Some((_, limit)) = line.split_once("#av arnis.car matches ..") {
                    let limit = limit
                        .split_whitespace()
                        .next()
                        .unwrap()
                        .parse::<f64>()
                        .unwrap();
                    if v * SPEED_UNIT <= limit {
                        break;
                    }
                }
                if let Some((_, d)) = line.split_once("positioned ^ ^ ^") {
                    probes.push(
                        v / 2.0 + d.split_whitespace().next().unwrap().parse::<f64>().unwrap(),
                    );
                }
            }
            probes.sort_by(f64::total_cmp);
            assert!(
                probes.windows(2).all(|p| p[1] - p[0] <= 0.70001),
                "{probes:?}"
            );
        }
    }

    #[test]
    fn both_editions_have_the_same_steering_and_grip_at_each_scale() {
        for scale in [0.05_f64, 0.4, 1.0, 3.0] {
            let size = scale.max(0.4);
            let kinds = kinds();
            let java = pack_files(&kinds, size, scale, true);
            let rules = bedrock_rules(scale);
            let steer = file(&java, "steer");
            let rate = |key: &str| (rules[key].as_f64().unwrap() * 100.0).round() as i32;
            for key in ["steer_rate", "steer_back"] {
                for op in ["add", "remove"] {
                    assert!(steer.contains(&format!("players {op} #s arnis.car {}\n", rate(key))));
                }
            }
            // At 36 km/h a passenger car can make a 10 m turn. A bus needs 12.5 m.
            for (kind, key, metres) in [(&kinds[0], "car_grip", 10.0), (&kinds[1], "grip", 12.5)] {
                let grip = rules[key].as_f64().unwrap();
                let score = load_number(&java, &format!("w_{key}"));
                assert_eq!(score, (grip * SPEED_UNIT * CDEG).round() as i64);
                let radius = bedrock_kind(kind, size)[3].as_f64().unwrap();
                let t = (CDEG / radius).round() as i32;
                assert!(geometry(kind, size).ends_with(&format!(",t:{t}}}")));
                // Below 0.4 the model stays large, so it can be wheelbase-limited.
                if size == scale {
                    let v = 10.0 * scale / 20.0;
                    let turn = (v / radius).min(grip / v);
                    assert!((v / turn / scale - metres).abs() < 0.01);
                }
            }
        }
    }

    #[test]
    fn every_function_and_predicate_driving_names_is_in_the_pack() {
        let files = pack_files(&kinds(), 1.0, 1.0, false);
        let has = |p: &str| files.iter().any(|(q, _)| q == p);
        for (path, text) in &files {
            for (at, _) in text.match_indices("function arnis:cars/wheel/") {
                let id: String = text[at + "function arnis:".len()..]
                    .chars()
                    .take_while(|c| !c.is_whitespace())
                    .collect();
                assert!(
                    has(&format!("data/arnis/function/{id}.mcfunction")),
                    "{path} calls {id}"
                );
            }
            for prefix in ["predicate arnis:", "predicate=arnis:"] {
                for (at, _) in text.match_indices(prefix) {
                    let id: String = text[at + prefix.len()..]
                        .chars()
                        .take_while(|c| !c.is_whitespace() && *c != ']')
                        .collect();
                    assert!(
                        has(&format!("data/arnis/predicate/{id}.json")),
                        "{path} names {id}"
                    );
                }
            }
        }
        // A macro line uses a variable, and only a macro line does: the game refuses the
        // whole function otherwise.
        for (path, text) in files.iter().filter(|(p, _)| p.ends_with(".mcfunction")) {
            for line in text.lines() {
                assert_eq!(line.starts_with('$'), line.contains("$("), "{path}: {line}");
            }
        }
        for (path, text) in files.iter().filter(|(p, _)| p.ends_with(".json")) {
            let _: serde_json::Value =
                serde_json::from_str(text).unwrap_or_else(|e| panic!("{path}: {e}"));
        }
        let predicates = files
            .iter()
            .filter(|(p, _)| p.contains("/predicate/"))
            .count();
        assert_eq!(predicates, KEYS.len() * 3);
        // Each kind gets its own size, its outline a little smaller than its body.
        assert!(file(&files, "kind").contains(
            "@s[tag=arnis.k_bus] run data modify storage arnis:wheel g set value {l:4.500d,w:0.938d,a:3.000d,b:6000,t:477}"
        ));
    }

    #[test]
    fn a_car_left_by_its_driver_settles_before_it_parks() {
        let files = pack_files(&kinds(), 1.0, 1.0, false);
        let drive = file(&files, "drive");
        // Nobody at the wheel: braked, and parked only standing on the ground.
        assert!(
            drive.contains("#rider arnis.car matches 0 run scoreboard players set #kj arnis.car 1")
        );
        assert!(drive.contains("if score #v arnis.car matches 0 if score #y arnis.car = #gt arnis.car at @s run return run function arnis:cars/wheel/leave"));
        // The one who got out is found by the car they drove, not a tag cleared each tick.
        let leave = file(&files, "leave");
        assert!(leave.contains("@a[scores={arnis.car=1..}] if score @s arnis.car = #id arnis.car run function arnis:cars/wheel/out"));
        // A crash still lets a falling car come down.
        let moves = file(&files, "move");
        assert!(moves.contains("matches 1.. run function arnis:cars/wheel/crash\n"));
        assert!(
            moves.ends_with("function arnis:cars/wheel/height\nfunction arnis:cars/wheel/carry\n")
        );
        assert!(file(&files, "crash").contains("function arnis:cars/wheel/axles"));
        // A car taken from a fast road starts no faster than a driven car can go.
        assert!(file(&files, "start").contains("arnis.wv < #w_top arnis.car"));
    }

    #[test]
    fn with_the_chase_a_car_taken_stops_pulling_over() {
        let files: std::collections::HashMap<String, String> =
            pack_files(&kinds(), 1.0, 1.0, true).into_iter().collect();
        let start = &files["data/arnis/function/cars/wheel/start.mcfunction"];
        assert!(start.contains("tag @s remove arnis.car.yield"));
        let without: std::collections::HashMap<String, String> =
            pack_files(&kinds(), 1.0, 1.0, false).into_iter().collect();
        // Without it, nothing calls the chase's functions, which are not in the pack then.
        assert!(!without.values().any(|t| t.contains("arnis:cars/police/")));
    }

    #[test]
    fn controls_show_the_drivers_own_keys_with_or_without_the_chase() {
        for chase in [false, true] {
            let files = pack_files(&kinds(), 1.0, 1.0, chase);
            let mut hints = Vec::new();
            for name in ["hint", "speedo"] {
                for line in file(&files, name).lines() {
                    let Some((_, text)) = line.split_once(" actionbar ") else {
                        continue;
                    };
                    let parts: Vec<serde_json::Value> = serde_json::from_str(text).unwrap();
                    let keys: Vec<String> = parts
                        .iter()
                        .filter_map(|p| p.get("keybind")?.as_str().map(String::from))
                        .collect();
                    if !keys.is_empty() {
                        hints.push(keys);
                    }
                }
            }
            assert_eq!(hints.len(), 3);
            assert_eq!(
                hints[0],
                ["key.forward", "key.togglePerspective", "key.sneak"]
            );
            assert_eq!(
                hints[1],
                ["key.forward", "key.back", "key.left", "key.right"]
            );
            assert_eq!(
                hints[2],
                ["key.jump", "key.sprint", "key.togglePerspective"]
            );
        }
    }

    #[test]
    fn the_view_stays_the_drivers_own() {
        // The game sets a turned view at once each tick without blending it into the frames
        // between, so following the car would judder; the mouse turns the view smoothly.
        for (path, text) in pack_files(&kinds(), 1.0, 1.0, false) {
            assert!(!text.contains("rotate @"), "{path}");
        }
    }

    #[test]
    fn parked_cars_from_the_map_are_in_the_way_too() {
        let files = pack_files(&kinds(), 1.0, 1.0, false);
        assert!(file(&files, "ahead")
            .contains("@e[type=item_display,tag=arnis.parked,distance=..2.90]"));
        assert!(file(&files, "cars").contains(
            "@e[type=item_display,tag=arnis.parked,distance=..2.90] at @s rotated as @s rotated ~ 0 run function arnis:cars/wheel/body"
        ));
    }

    #[test]
    fn another_car_is_hit_from_its_bumpers_and_sides_not_from_the_next_lane() {
        let inside = |(along, r): (&[f64], f64), x: f64, z: f64| {
            along.iter().any(|a| (x * x + (z - a).powi(2)).sqrt() <= r)
        };
        // A sedan's bumpers are 2.3 m from its middle, its sides 0.91 m.
        assert!(inside(BODY, 0.0, -2.3) && inside(BODY, 0.0, 2.3));
        assert!(inside(BODY, 0.85, 0.45) && inside(BODY, 0.85, -1.35));
        // A car beside it in the next lane, 3 m over, is clear.
        assert!(!inside(BODY, 2.0, 0.0) && !inside(BODY, 2.0, 1.8));
        assert!(inside(LONG_BODY, 0.0, -4.8) && inside(LONG_BODY, 1.1, 0.6));
        assert!(!inside(LONG_BODY, 2.4, 0.0));
    }
}
