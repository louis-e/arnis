//! The police chase on Java. Taking a car from the traffic, crashing into cars, nearly
//! running people over and speeding make a player wanted, one star to five. Police cars come
//! from the roads around them with their lights flashing and sirens on, follow the lanes
//! towards them and drive straight at them once close, and the traffic pulls over to let
//! them by. Standing still next to a police car for a few seconds is getting caught: the car
//! is taken (a race car stays parked) and the player is brought to a police station, the town
//! hall or the spawn where it has none. Out of their sight for a while, the stars go.
//!
//! The police drive with the same physics as players (`driving.rs`); this decides what they
//! press.

use super::driving::speed;
use crate::osm_parser::{ProcessedElement, ProcessedMemberRole};
use crate::vehicle_models::{self, Look};
use std::fmt::Write as _;

/// The police car, and its light bar dark, with its left half lit and its right half lit.
pub const CAR_MODEL: &str = "car_police";
pub const BAR_MODELS: [&str; 3] = ["police_bar_off", "police_bar_a", "police_bar_b"];
const LIVERY: &str = "std";
const SILVER: &str = "minecraft:light_gray_concrete";
const BLUE: &str = "minecraft:blue_concrete";
/// The siren, a mono Ogg Vorbis file 1.3 s long, and how many ticks that is.
const SIREN: &[u8] = include_bytes!("../../assets/minecraft/sounds/police_siren.ogg");
const SIREN_TICKS: i32 = 26;
/// How far a siren carries, in blocks.
const SIREN_RANGE: i32 = 96;

/// Heat each offence adds, and the totals the stars come at.
const HEAT_STEAL: i32 = 150;
const HEAT_CRASH: i32 = 50;
const HEAT_RAM_POLICE: i32 = 150;
const HEAT_NEAR_MISS: i32 = 60;
const HEAT_MAX: i32 = 2000;
const STARS: [i32; 5] = [100, 300, 600, 1000, 1500];
/// Speeding, in km/h, and the heat it adds every fifth of a second at each.
const SPEEDING_KMH: [(i32, i32); 2] = [(65, 1), (85, 2)];
/// Stopping short of someone at this speed or more is a near miss, in metres a second.
const NEAR_MISS_MPS: f64 = 4.0;
/// Seconds out of sight of every police car before the heat goes, and how much a second.
const LOST_AFTER: i32 = 10;
const COOL_DOWN: i32 = 20;
/// How close a police car has to be to see a player, in blocks.
const SEEN: i32 = 64;
/// Police cars after one player: one more than their stars, up to this; and in the world.
const UNITS: i32 = 5;
const UNITS_ALL: i32 = 10;
/// Police cars come on a lane at least this far from the player they are after and at most
/// that far, just out of every player's sight, so they are there within seconds.
const SPAWN_NEAR: i32 = 32;
const SPAWN_FAR: i32 = 96;
const SPAWN_HIDDEN: i32 = 24;
/// Or on any lane at most this many blocks by road from them, where that way is known.
const SPAWN_ROAD: i32 = 160;
/// A police car with no wanted player this close leaves the chase.
const GIVE_UP: i32 = 220;
/// Within this a police car drives straight at the player rather than along the lanes.
const HUNT: i32 = 24;
/// Speeds in metres a second: flat out, at a bend, round a corner, closing in, near and
/// creeping up; patrolling, and how fast a new police car is already going.
const TOP_MPS: f64 = 31.0;
const BEND_MPS: f64 = 17.0;
const CORNER_MPS: f64 = 9.0;
const CLOSE_MPS: f64 = 12.0;
const NEAR_MPS: f64 = 7.0;
const CREEP_MPS: f64 = 3.5;
const PATROL_MPS: f64 = 12.0;
const NEW_UNIT_MPS: f64 = 10.0;
/// Coast within this much of the target speed, in metres a second.
const SPEED_BAND_MPS: f64 = 0.5;
/// A police car looks this many blocks ahead along the lane, and a block more for every
/// metre a second it goes, so it turns in and slows for a bend in time.
const LOOK_BLOCKS: i32 = 6;
const LOOK_PER_MPS: f64 = 1.0;
/// How hard a police car reckons on braking for a corner ahead, in metres a second squared:
/// a little under what its brakes do, to be safe.
const POLICE_BRAKE_MPS2: f64 = 6.0;
/// Hundredths of full lock a police car turns its wheel by a tick at most.
const WHEEL_RATE: i32 = 12;
/// Standing still with a police car this close for three seconds is getting caught, or this
/// far for six, as when it waits behind the traffic; a car counts as standing below this
/// speed, in metres a second.
const BUST_CLOSE: i32 = 8;
const BUST_FAR: i32 = 16;
const BUST_POINTS: i32 = 6;
const BUST_MPS: f64 = 1.5;
/// Seconds after being caught before offences count again.
const GRACE: i32 = 20;
/// Cars ahead of a police car pull over this far to the side and wait until this many ticks
/// have gone before they go on. They steer out by up to this many degrees, this many more a
/// tick, till half way over and then back straight, never slower than this, in metres a
/// second, till straight again, so one that stood creeps aside rather than slides; then they
/// brake this hard, in metres a second squared.
const PULL_OVER: f64 = 3.0;
const PULL_OVER_TICKS: i32 = 140;
const PULL_OVER_MPS: f64 = 2.5;
const PULL_OVER_BRAKE: f64 = 4.0;
const PULL_OVER_ANGLE: f64 = 25.0;
const PULL_OVER_RATE: f64 = 2.5;
/// Times a police car near the player may get stuck before it just stands there with its
/// lights on, as a roadblock, rather than wriggle on the spot.
const HOLD_AFTER_STUCK: i32 = 4;
/// Ticks a police car runs into something, or waits behind cars with no way round, before
/// it backs out, and ticks it backs out for; after this many times it leaves where nobody
/// sees it go, and another comes from the roads around.
const STUCK_TICKS: i32 = 12;
const BLOCKED_TICKS: i32 = 40;
const BACK_OUT_TICKS: i32 = 20;
const GIVE_UP_STUCK: i32 = 2;
/// Within this many blocks of the player, a police car that runs into something waits there
/// rather than backs out: it has arrived.
const ARRIVED: i32 = 12;
/// Police find their way by the road distance to the player they are after: worked out from
/// the lanes around the player outwards, as far as this many blocks of road, in rounds this
/// many blocks apart and this many lanes a tick, once every few seconds for each player.
const WAY_REACH: i32 = 480;
const WAY_STEP: i32 = 8;
const WAY_LANES_PER_TICK: i32 = 40;
const WAY_SECONDS: i32 = 2;
/// Blocks a player may go from where the way to them was worked out from before it is
/// worked out again at once.
const WAY_MOVED: i32 = 32;
/// No way known, in blocks.
const NO_WAY: i32 = 1_000_000;
/// Turning round counts as this many blocks of road, so a police car only turns for a real
/// gain, and then not again for this many seconds.
const TURN_ROUND: i32 = 24;
const TURN_ROUND_SECONDS: i32 = 6;
/// Ticks a police car keeps to the roads after it got stuck driving straight at the player,
/// as at a wall or a median between them.
const ROADS_AFTER_STUCK: i32 = 100;
/// Seconds a police car with nobody to chase patrols before it leaves, out of sight.
const PATROL_SECONDS: i32 = 60;
/// Seconds a police car may get no nearer the player before it leaves, out of sight, for
/// another from a road that leads there.
const NO_PROGRESS_SECONDS: i32 = 8;
/// Ticks between two near misses that count, for one driver.
const NEAR_MISS_TICKS: i32 = 20;
/// Display entities are sent this far, as for the traffic.
const VIEW_RANGE: f32 = 3.0;

/// Where a caught player is brought: a police station, else the town hall, else the spawn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refuge {
    Station,
    TownHall,
    Spawn,
}

/// What the chase needs from the cars: their size and the world's scale, a police car's
/// driving geometry, and where caught players are brought, on the road outside.
pub struct Setup {
    pub size: f64,
    pub scale: f64,
    pub geometry: String,
    pub refuges: Vec<([f64; 3], Refuge)>,
    pub roads: Roads,
}

/// The lanes as the police find their way along them, by their number in the traffic's
/// lanes: each one's length in blocks, the lanes that lead into it, and the lane back the
/// other way along its road, where it has one.
#[derive(Default)]
pub struct Roads {
    pub len: Vec<i32>,
    pub pre: Vec<Vec<usize>>,
    pub rev: Vec<Option<usize>>,
}

impl Roads {
    /// The opposite lanes, -1 for none.
    fn rev_numbers(&self) -> Vec<i64> {
        self.rev
            .iter()
            .map(|r| r.map_or(-1, |r| r as i64))
            .collect()
    }
}

/// The police car's outline for driving, in metres at 1:1: shorter and narrower than its
/// model, so it slips past posts, trunks and gaps in the traffic that would stop a car its
/// size, and turns tighter. Like any car someone drives it runs into things by 90 % of the
/// length and 75 % of the width of this, 4.0 by 0.9 m.
pub const PROBE_LENGTH: f64 = 4.4;
pub const PROBE_WIDTH: f64 = 1.2;

/// The looks the resource pack draws for the chase: the car, then the bar's three.
pub fn looks() -> Vec<Look> {
    let mut car = Look::plain(CAR_MODEL, LIVERY, SILVER);
    car.colours[2] = BLUE;
    std::iter::once(car)
        .chain(
            BAR_MODELS
                .iter()
                .map(|m| Look::plain(m, LIVERY, "minecraft:black_concrete")),
        )
        .collect()
}

/// The siren's sound event and file, for the resource pack.
pub fn sound_files() -> Vec<(String, Vec<u8>)> {
    vec![
        (
            "assets/arnis/sounds.json".to_string(),
            format!(
                "{{\"police.siren\":{{\"sounds\":[{{\"name\":\"arnis:police_siren\",\"attenuation_distance\":{SIREN_RANGE}}}]}}}}"
            )
            .into_bytes(),
        ),
        (
            "assets/arnis/sounds/police_siren.ogg".to_string(),
            SIREN.to_vec(),
        ),
    ]
}

/// Police stations and town halls on the map, as (x, z, which), each once.
pub fn refuges_on_map(elements: &[ProcessedElement]) -> Vec<(f64, f64, Refuge)> {
    let mut out: Vec<(f64, f64, Refuge)> = Vec::new();
    for element in elements {
        let which = match element.tags().get("amenity").map(String::as_str) {
            Some("police") => Refuge::Station,
            Some("townhall") => Refuge::TownHall,
            _ => continue,
        };
        let points: Vec<(f64, f64)> = match element {
            ProcessedElement::Node(n) => vec![(f64::from(n.x), f64::from(n.z))],
            ProcessedElement::Way(w) => w
                .nodes
                .iter()
                .map(|n| (f64::from(n.x), f64::from(n.z)))
                .collect(),
            ProcessedElement::Relation(r) => r
                .members
                .iter()
                .filter(|m| m.role != ProcessedMemberRole::Inner)
                .flat_map(|m| m.way.nodes.iter().map(|n| (f64::from(n.x), f64::from(n.z))))
                .collect(),
        };
        if points.is_empty() {
            continue;
        }
        let k = points.len() as f64;
        let x = points.iter().map(|p| p.0).sum::<f64>() / k;
        let z = points.iter().map(|p| p.1).sum::<f64>() / k;
        // A station mapped as a building and as a point inside it is one station.
        if out
            .iter()
            .any(|&(ox, oz, w)| w == which && (ox - x).hypot(oz - z) < 30.0)
        {
            continue;
        }
        out.push((x, z, which));
    }
    out
}

/// The refuges caught players are brought to: the map's police stations, else its town
/// halls, else the spawn, each where `road` finds the road outside it, or left out.
pub fn pick_refuges(
    on_map: &[(f64, f64, Refuge)],
    spawn: Option<(f64, f64)>,
    road: impl Fn(f64, f64) -> Option<[f64; 3]>,
) -> Vec<([f64; 3], Refuge)> {
    for which in [Refuge::Station, Refuge::TownHall] {
        let found: Vec<_> = on_map
            .iter()
            .filter(|r| r.2 == which)
            .filter_map(|&(x, z, w)| road(x, z).map(|p| (p, w)))
            .take(64)
            .collect();
        if !found.is_empty() {
            return found;
        }
    }
    spawn
        .and_then(|(x, z)| road(x, z))
        .map(|p| vec![(p, Refuge::Spawn)])
        .unwrap_or_default()
}

/// The lanes' lengths, the lanes into each and the opposite lanes, for finding the way; the
/// lanes into them in batches, as one load runs a limited number of commands.
fn roads_load(roads: &Roads) -> String {
    let ints = |v: &mut dyn Iterator<Item = i64>| {
        let v: Vec<String> = v.map(|n| n.to_string()).collect();
        format!("[I;{}]", v.join(","))
    };
    let mut out = format!(
        "data modify storage arnis:police g set value {{len:{},rev:{},none:{},pre:[]}}\n",
        ints(&mut roads.len.iter().map(|&n| i64::from(n))),
        ints(&mut roads.rev_numbers().into_iter()),
        ints(&mut roads.len.iter().map(|_| i64::from(NO_WAY))),
    );
    for batch in roads.pre.chunks(256) {
        let lists: Vec<String> = batch
            .iter()
            .map(|pre| ints(&mut pre.iter().map(|&p| p as i64)))
            .collect();
        let _ = writeln!(
            out,
            "data modify storage arnis:police gb set value [{}]\n\
             data modify storage arnis:police g.pre append from storage arnis:police gb[]",
            lists.join(",")
        );
    }
    out.push_str("data remove storage arnis:police gb\n");
    out
}

fn f(name: &str, text: impl Into<String>) -> (String, String) {
    (
        format!("data/arnis/function/cars/police/{name}.mcfunction"),
        text.into(),
    )
}

/// The summons of a police car's displays, `$(x) $(y) $(z)` and `$(y1)` a block up filled in
/// by the macro: the body and its light bar a block up, as the traffic's are, and the brake
/// lamps where it stands.
fn body(size: f64) -> String {
    let looks = looks();
    let lift = vehicle_models::LIFT;
    let part = |tags: &str, model: &str, item: &str, up: bool, extra: &str| {
        format!(
            "$summon item_display $(x) {} $(z) {{Tags:[\"arnis.car.part\"{tags}],teleport_duration:1,view_range:{VIEW_RANGE}f,{}}}\n",
            if up { "$(y1)" } else { "$(y)" },
            vehicle_models::display_snbt(model, item, size, false, if up { lift } else { 0.0 }, extra),
        )
    };
    [
        part(
            ",\"arnis.car.lift\"",
            CAR_MODEL,
            &vehicle_models::item_model(&looks[0]),
            true,
            "",
        ),
        part(
            ",\"arnis.car.lift\",\"arnis.police.bar\"",
            BAR_MODELS[0],
            &vehicle_models::item_model(&looks[1]),
            true,
            "",
        ),
        part(
            ",\"arnis.car.tail\"",
            CAR_MODEL,
            &vehicle_models::brake_item_model(CAR_MODEL),
            false,
            ",brightness:{sky:7,block:7}",
        ),
    ]
    .concat()
}

/// Every function of the chase, as (path, text).
pub fn pack_files(setup: &Setup) -> Vec<(String, String)> {
    let scale = setup.scale.clamp(0.05, 3.0);
    let sp = |mps: f64| speed(mps, scale);
    let bars: Vec<String> = looks()[1..]
        .iter()
        .map(vehicle_models::item_model)
        .collect();
    let mut out = Vec::new();

    let mut load = String::from(
        "# A player's heat, stars, seconds out of sight, seconds being caught, seconds of grace\n\
         # and deaths, their number for the way to them and its age; a police car's ticks stuck,\n\
         # ticks backing out, times stuck, whether it hit something with its foot down, seconds\n\
         # idle and seconds turning round; a car pulling over, its ticks, its angle, its side and\n\
         # how far over it is.\n",
    );
    for objective in [
        "arnis.heat",
        "arnis.wanted",
        "arnis.lost",
        "arnis.bust",
        "arnis.wcool",
        "arnis.ps",
        "arnis.pr",
        "arnis.pn",
        "arnis.ph",
        "arnis.pb",
        "arnis.pi",
        "arnis.pq",
        "arnis.pg",
        "arnis.pm",
        "arnis.fx",
        "arnis.fz",
        "arnis.yt",
        "arnis.yo",
        "arnis.ys",
        "arnis.yl",
        "arnis.pid",
        "arnis.fage",
        "arnis.gx",
        "arnis.gz",
        "arnis.pu",
        "arnis.pw",
        "arnis.pt",
    ] {
        let _ = writeln!(load, "scoreboard objectives add {objective} dummy");
    }
    let _ = write!(
        load,
        "scoreboard objectives add arnis.deaths deathCount\n\
         scoreboard players set #pf arnis 0\n\
         scoreboard players set #psir arnis 0\n\
         scoreboard players set #psec arnis 0\n\
         scoreboard players set #20 arnis 20\n\
         scoreboard players set #w_ptop arnis.car {top}\n\
         scoreboard players set #w_pbend arnis.car {bend}\n\
         scoreboard players set #w_pturn arnis.car {corner}\n\
         scoreboard players set #w_pclose arnis.car {close}\n\
         scoreboard players set #w_pnear arnis.car {near}\n\
         scoreboard players set #w_pcreep arnis.car {creep}\n\
         scoreboard players set #w_ppatrol arnis.car {patrol}\n\
         scoreboard players set #w_pband arnis.car {band}\n\
         scoreboard players set #w_plook arnis.car {look}\n\
         scoreboard players set #w_miss arnis.car {miss}\n\
         scoreboard players set #w_bust arnis.car {bust}\n\
         scoreboard players set #w_bust_foot arnis.car {bust_foot}\n\
         scoreboard players set #p_units arnis.car {UNITS}\n\
         scoreboard players set #heat_max arnis.car {HEAT_MAX}\n\
         scoreboard players set #6 arnis.car 6\n\
         scoreboard players set #9 arnis.car 9\n\
         scoreboard players set #41 arnis.car 41\n\
         scoreboard players set #70 arnis.car 70\n\
         scoreboard players set #94 arnis.car 94\n\
         scoreboard players set #neg17 arnis.car -17\n\
         scoreboard players set #w_pbrake arnis.car {pbrake}\n\
         scoreboard players set #w_yield_min arnis.car {yield_min}\n\
         scoreboard players set #w_yield_brake arnis.car {yield_brake}\n\
         scoreboard players set #w_yield_angle arnis.car {yield_angle}\n\
         scoreboard players set #w_yield_rate arnis.car {yield_rate}\n\
         scoreboard players set #w_yield_half arnis.car {yield_half}\n\
         scoreboard players set #fj_on arnis.car 0\n\
         scoreboard players set #f_inf arnis.car {NO_WAY}\n\
         scoreboard players set #f_reach arnis.car {WAY_REACH}\n\
         scoreboard players set #f_step arnis.car {WAY_STEP}\n\
         data remove storage arnis:police fd\n\
         data remove storage arnis:police fj\n",
        top = sp(TOP_MPS),
        bend = sp(BEND_MPS),
        corner = sp(CORNER_MPS),
        close = sp(CLOSE_MPS),
        near = sp(NEAR_MPS),
        creep = sp(CREEP_MPS),
        patrol = sp(PATROL_MPS),
        band = sp(SPEED_BAND_MPS).max(1),
        look = sp(LOOK_PER_MPS).max(1),
        miss = sp(NEAR_MISS_MPS),
        bust = sp(BUST_MPS),
        // A second's way at that speed, in tenths of a block, squared.
        bust_foot = (BUST_MPS * scale * 10.0).powi(2).round() as i32,
        // A traffic car's speed is in thousandths of a block every other tick.
        yield_min = (PULL_OVER_MPS * scale * 100.0).round() as i32,
        yield_brake = (PULL_OVER_BRAKE * scale * 100.0 / 20.0).round().max(1.0) as i32,
        yield_angle = (PULL_OVER_ANGLE * 100.0).round() as i32,
        yield_rate = (PULL_OVER_RATE * 100.0).round() as i32,
        yield_half = (PULL_OVER * 500.0).round() as i32,
        // Twice the braking, in tenths of the speed unit, squared, for each block.
        pbrake = (2.0 * POLICE_BRAKE_MPS2 * scale / 400.0 * 1e6)
            .round()
            .max(1.0) as i32,
    );
    load.push_str(&roads_load(&setup.roads));
    out.push(f("load", load));

    out.push(f(
        "tick",
        format!(
            "# The lights flash in turn every six ticks and the siren sounds over and over; the\n\
             # traffic ahead pulls over, and once a second the chase is weighed up.\n\
             scoreboard players add #pf arnis 1\n\
             execute if score #pf arnis matches 12.. run scoreboard players set #pf arnis 0\n\
             execute if score #pf arnis matches 0 as @e[type=marker,tag=arnis.police.on] at @s run function arnis:cars/police/bar_a\n\
             execute if score #pf arnis matches 6 as @e[type=marker,tag=arnis.police.on] at @s run function arnis:cars/police/bar_b\n\
             execute if score #pf arnis matches 3 as @e[type=marker,tag=arnis.police.on] at @s run function arnis:cars/police/clear_way\n\
             execute if score #pf arnis matches 9 as @e[type=marker,tag=arnis.police.on] at @s run function arnis:cars/police/clear_way\n\
             execute as @e[type=marker,tag=arnis.car.yield] at @s run function arnis:cars/police/yielding\n\
             scoreboard players add #psir arnis 1\n\
             execute if score #psir arnis matches {SIREN_TICKS}.. run scoreboard players set #psir arnis 0\n\
             execute if score #psir arnis matches 0 as @e[type=marker,tag=arnis.police.on] at @s run playsound arnis:police.siren neutral @a[distance=..{SIREN_RANGE}] ~ ~1 ~ 1 1\n\
             execute if score #fj_on arnis.car matches 1 run function arnis:cars/police/way_tick\n\
             scoreboard players add #psec arnis 1\n\
             execute if score #psec arnis matches 20.. run function arnis:cars/police/second\n"
        ),
    ));
    for (name, item) in ["bar_off", "bar_a", "bar_b"].iter().zip(&bars) {
        out.push(f(
            name,
            format!(
                "scoreboard players operation #id arnis.car = @s arnis.car\n\
                 execute positioned ~ ~1 ~ as @e[type=item_display,tag=arnis.police.bar,distance=..0.5] if score @s arnis.car = #id arnis.car run data modify entity @s item.components.\"minecraft:item_model\" set value \"{item}\"\n"
            ),
        ));
    }

    // A police car's mind, each tick before it drives: whom it is after, where it goes, and
    // the keys it presses for that.
    out.push(f(
        "brain",
        format!(
            "# Run as the police car from its driving: nobody sits in it, the keys are pressed here.\n\
             scoreboard players set #rider arnis.car 1\n\
             tag @a[tag=arnis.ptarget] remove arnis.ptarget\n\
             tag @a[scores={{arnis.wanted=1..}},gamemode=!spectator,distance=..{GIVE_UP},sort=nearest,limit=1] add arnis.ptarget\n\
             execute unless entity @a[tag=arnis.ptarget] run return run function arnis:cars/police/idle\n\
             execute unless entity @s[tag=arnis.police.on] run function arnis:cars/police/on\n\
             scoreboard players set @s arnis.pi 0\n\
             execute if score @s arnis.pr matches 1.. run return run function arnis:cars/police/back_out\n\
             execute if score @s arnis.pn matches {HOLD_AFTER_STUCK}.. if entity @a[tag=arnis.ptarget,distance=..{SPAWN_HIDDEN}] run return run function arnis:cars/police/hold\n\
             execute if score @s arnis.pu matches 1.. run scoreboard players remove @s arnis.pu 1\n\
             # Up against something with its foot down and getting nowhere: it backs out.\n\
             execute if score @s arnis.ph matches 1.. if score @s arnis.wv matches -300..300 run scoreboard players add @s arnis.ps 1\n\
             execute unless score @s arnis.ph matches 1.. run scoreboard players set @s arnis.ps 0\n\
             # Waiting behind cars with no way round, as in a jam: it backs out and tries another.\n\
             execute if entity @s[tag=arnis.police.blocked] run scoreboard players add @s arnis.pb 1\n\
             execute unless entity @s[tag=arnis.police.blocked] run scoreboard players set @s arnis.pb 0\n\
             tag @s remove arnis.police.blocked\n\
             # Close by with nothing solid in between: straight at them. Else along the roads.\n\
             scoreboard players set #clear arnis.car 0\n\
             execute if entity @a[tag=arnis.ptarget,distance=..{HUNT}] facing entity @a[tag=arnis.ptarget,limit=1] feet positioned ~ ~1 ~ run function arnis:cars/police/sight\n\
             # It waits rather than backs off where it has arrived, behind another police car, and\n\
             # where it sees the player and cars or people are in its way.\n\
             scoreboard players set #wait arnis.car 0\n\
             execute if entity @a[tag=arnis.ptarget,distance=..{ARRIVED}] run scoreboard players set #wait arnis.car 1\n\
             execute rotated as @s rotated ~ 0 positioned ^ ^ ^{front} if entity @e[type=marker,tag=arnis.police,distance=..{front_r}] run scoreboard players set #wait arnis.car 1\n\
             execute if score #clear arnis.car matches 1 rotated as @s rotated ~ 0 positioned ^ ^ ^{front} if entity @e[type=marker,tag=arnis.car,distance=..{front_r}] run scoreboard players set #wait arnis.car 1\n\
             execute if score #clear arnis.car matches 1 rotated as @s rotated ~ 0 positioned ^ ^ ^{front} if entity @e[type=item_display,tag=arnis.parked,distance=..{front_r}] run scoreboard players set #wait arnis.car 1\n\
             execute if score #clear arnis.car matches 1 rotated as @s rotated ~ 0 positioned ^ ^ ^{front} if entity @e[tag=arnis.walker,distance=..{front_r}] run scoreboard players set #wait arnis.car 1\n\
             execute if score #clear arnis.car matches 1 rotated as @s rotated ~ 0 positioned ^ ^ ^{front} if entity @a[gamemode=!spectator,distance=..{front_r}] run scoreboard players set #wait arnis.car 1\n\
             execute if score #wait arnis.car matches 1 run scoreboard players set @s arnis.ps 0\n\
             execute if score #wait arnis.car matches 1 run scoreboard players set @s arnis.pb 0\n\
             execute if score @s arnis.ps matches {STUCK_TICKS}.. run return run function arnis:cars/police/stuck\n\
             execute if score @s arnis.pb matches {BLOCKED_TICKS}.. run return run function arnis:cars/police/stuck\n\
             execute if score #clear arnis.car matches 1 unless score @s arnis.pu matches 1.. run return run function arnis:cars/police/hunt\n\
             scoreboard players operation #want arnis.car = #w_ptop arnis.car\n\
             function arnis:cars/police/route\n",
            front = 4.0 * setup.size,
            front_r = 2.5 * setup.size,
        ),
    ));
    out.push(f(
        "hold",
        "# Standing where it is, lights on, until the player is out of sight and it can go.\n\
         scoreboard players set #want arnis.car 0\n\
         scoreboard players set #ps arnis.car 0\n\
         scoreboard players set #ady arnis.car 0\n\
         scoreboard players set #kj arnis.car 1\n",
    ));
    out.push(f(
        "on",
        "tag @s add arnis.police.on\n\
         function arnis:cars/police/bar_a\n",
    ));
    out.push(f(
        "off",
        "tag @s remove arnis.police.on\n\
         function arnis:cars/police/bar_off\n",
    ));
    out.push(f(
        "idle",
        "# Nobody wanted near: lights off, and on along the lanes at a patrol's pace.\n\
         execute if entity @s[tag=arnis.police.on] run function arnis:cars/police/off\n\
         scoreboard players set @s arnis.pr 0\n\
         scoreboard players operation #want arnis.car = #w_ppatrol arnis.car\n\
         function arnis:cars/police/route\n",
    ));
    out.push(f(
        "hunt",
        format!(
            "# Straight at the player: fast from afar, slower closing in, and to a stop beside them.\n\
             execute facing entity @a[tag=arnis.ptarget,limit=1] feet run function arnis:cars/police/face\n\
             function arnis:cars/police/steer\n\
             scoreboard players operation #want arnis.car = #w_ptop arnis.car\n\
             execute if entity @a[tag=arnis.ptarget,distance=..{HUNT}] run scoreboard players operation #want arnis.car = #w_pbend arnis.car\n\
             execute if entity @a[tag=arnis.ptarget,distance=..14] run scoreboard players operation #want arnis.car = #w_pclose arnis.car\n\
             execute if entity @a[tag=arnis.ptarget,distance=..9] run scoreboard players operation #want arnis.car = #w_pnear arnis.car\n\
             execute if entity @a[tag=arnis.ptarget,distance=..6] run scoreboard players operation #want arnis.car = #w_pcreep arnis.car\n\
             execute if entity @a[tag=arnis.ptarget,distance=..4.5] run scoreboard players set #want arnis.car 0\n\
             execute if score @s arnis.ph matches 1.. if entity @a[tag=arnis.ptarget,distance=..{ARRIVED}] run scoreboard players set #want arnis.car 0\n\
             function arnis:cars/police/drive\n"
        ),
    ));
    out.push(f(
        "sight",
        "scoreboard players set #clear arnis.car 1\n\
         scoreboard players set #steps arnis.car 0\n\
         function arnis:cars/police/sight_step\n",
    ));
    out.push(f(
        "sight_step",
        "# Every block and a half towards the player, a block over the ground: nothing solid there.\n\
         execute unless block ~ ~ ~ #arnis:car_pass run return run scoreboard players set #clear arnis.car 0\n\
         execute if entity @a[tag=arnis.ptarget,distance=..2] run return 0\n\
         scoreboard players add #steps arnis.car 1\n\
         execute if score #steps arnis.car matches 20.. run return 0\n\
         execute positioned ^ ^ ^1.5 run function arnis:cars/police/sight_step\n",
    ));
    out.push(f(
        "face",
        "# Run facing where the police car is to go: that way, in #ty. The car is turned there and\n\
         # back in the same moment, which nobody sees.\n\
         execute store result score #cy arnis.car run data get entity @s Rotation[0] 100\n\
         execute store result score #cp arnis.car run data get entity @s Rotation[1] 100\n\
         tp @s ~ ~ ~ ~ ~\n\
         execute store result score #ty arnis.car run data get entity @s Rotation[0] 100\n\
         execute store result entity @s Rotation[0] float 0.01 run scoreboard players get #cy arnis.car\n\
         execute store result entity @s Rotation[1] float 0.01 run scoreboard players get #cp arnis.car\n",
    ));
    out.push(f(
        "steer",
        "# The wheel to turn to, #ps in hundredths of full lock: as far as the way is off, full lock\n\
         # from 20 degrees.\n\
         scoreboard players operation #dy arnis.car = #ty arnis.car\n\
         scoreboard players operation #dy arnis.car -= #cy arnis.car\n\
         execute if score #dy arnis.car matches 18001.. run scoreboard players remove #dy arnis.car 36000\n\
         execute if score #dy arnis.car matches 18001.. run scoreboard players remove #dy arnis.car 36000\n\
         execute if score #dy arnis.car matches ..-18001 run scoreboard players add #dy arnis.car 36000\n\
         execute if score #dy arnis.car matches ..-18001 run scoreboard players add #dy arnis.car 36000\n\
         scoreboard players operation #ady arnis.car = #dy arnis.car\n\
         execute if score #ady arnis.car matches ..-1 run scoreboard players operation #ady arnis.car *= #neg1 arnis.car\n\
         scoreboard players operation #ps arnis.car = #dy arnis.car\n\
         scoreboard players operation #ps arnis.car /= #20 arnis\n\
         execute if score #ps arnis.car matches 101.. run scoreboard players set #ps arnis.car 100\n\
         execute if score #ps arnis.car matches ..-101 run scoreboard players set #ps arnis.car -100\n",
    ));
    out.push(f(
        "wheel",
        format!(
            "# Run in the driving instead of the keys' steering: the wheel towards #ps, as fast as a\n\
             # driver turns it.\n\
             scoreboard players operation #pd arnis.car = #ps arnis.car\n\
             scoreboard players operation #pd arnis.car -= #s arnis.car\n\
             execute if score #pd arnis.car matches {WHEEL_RATE}.. run scoreboard players set #pd arnis.car {WHEEL_RATE}\n\
             execute if score #pd arnis.car matches ..-{WHEEL_RATE} run scoreboard players set #pd arnis.car -{WHEEL_RATE}\n\
             scoreboard players operation #s arnis.car += #pd arnis.car\n"
        ),
    ));
    out.push(f(
        "drive",
        "# Slower the further it has to turn and for cars close ahead, then the pedals for the speed\n\
         # it wants: gas below it, brake above it, and the handbrake into a sharp corner.\n\
         execute if score #ady arnis.car matches 1500.. run scoreboard players operation #want arnis.car < #w_pbend arnis.car\n\
         execute if score #ady arnis.car matches 3500.. run scoreboard players operation #want arnis.car < #w_pturn arnis.car\n\
         execute if score #ady arnis.car matches 7000.. run scoreboard players operation #want arnis.car < #w_pcreep arnis.car\n\
         execute rotated as @s rotated ~ 0 positioned ^ ^ ^9 if entity @e[type=marker,tag=arnis.car,tag=!arnis.car.me,tag=!arnis.car.yield,distance=..3.5] run scoreboard players operation #want arnis.car < #w_pclose arnis.car\n\
         execute rotated as @s rotated ~ 0 positioned ^ ^ ^5 if entity @e[type=marker,tag=arnis.car,tag=!arnis.car.me,tag=!arnis.car.yield,distance=..2.6] unless entity @a[tag=arnis.ptarget,distance=..8] run function arnis:cars/police/around\n\
         scoreboard players operation #pv arnis.car = @s arnis.wv\n\
         scoreboard players operation #lo arnis.car = #want arnis.car\n\
         scoreboard players operation #lo arnis.car -= #w_pband arnis.car\n\
         scoreboard players operation #hi arnis.car = #want arnis.car\n\
         scoreboard players operation #hi arnis.car += #w_pband arnis.car\n\
         execute if score #pv arnis.car < #lo arnis.car run scoreboard players set #kf arnis.car 1\n\
         execute if score #pv arnis.car > #hi arnis.car run scoreboard players set #kb arnis.car 1\n\
         execute if score #want arnis.car matches 0 if score #pv arnis.car matches 1.. run scoreboard players set #kb arnis.car 1\n\
         scoreboard players operation #hi arnis.car += #w_pbend arnis.car\n\
         execute if score #ady arnis.car matches 4500.. if score #pv arnis.car > #hi arnis.car run scoreboard players set #kj arnis.car 1\n",
    ));
    out.push(f(
        "after",
        "# Run as the police car after it moved: still driven by nobody, and whether it ran into\n\
         # something with its foot down.\n\
         scoreboard players set #rider arnis.car 1\n\
         scoreboard players set @s arnis.ph 0\n\
         execute if score #kf arnis.car matches 1 if score #hit arnis.car matches 1.. run scoreboard players set @s arnis.ph 1\n",
    ));
    out.push(f(
        "around",
        "# A car in the way: round it on whichever side has room, up a kerb and over the pavement\n\
         # if need be, slowly; else wait behind it.\n\
         scoreboard players set #tlo arnis.car -1100\n\
         scoreboard players set #thi arnis.car 1100\n\
         execute store result score #y arnis.car run data get entity @s Pos[1] 1000\n\
         scoreboard players operation #y0 arnis.car = #y arnis.car\n\
         scoreboard players operation #y0 arnis.car /= #1000 arnis\n\
         scoreboard players operation #y0 arnis.car *= #1000 arnis\n\
         scoreboard players operation #want arnis.car < #w_pnear arnis.car\n\
         execute rotated as @s rotated ~ 0 positioned ^2.8 ^ ^4 run function arnis:cars/police/room\n\
         execute if score #room arnis.car matches 1 run return run scoreboard players set #ps arnis.car -70\n\
         execute rotated as @s rotated ~ 0 positioned ^-2.8 ^ ^4 run function arnis:cars/police/room\n\
         execute if score #room arnis.car matches 1 run return run scoreboard players set #ps arnis.car 70\n\
         execute rotated as @s rotated ~ 0 positioned ^4 ^ ^3 run function arnis:cars/police/room\n\
         execute if score #room arnis.car matches 1 run return run scoreboard players set #ps arnis.car -100\n\
         execute rotated as @s rotated ~ 0 positioned ^-4 ^ ^3 run function arnis:cars/police/room\n\
         execute if score #room arnis.car matches 1 run return run scoreboard players set #ps arnis.car 100\n\
         scoreboard players operation #want arnis.car < #w_pcreep arnis.car\n\
         tag @s add arnis.police.blocked\n\
         execute rotated as @s rotated ~ 0 positioned ^ ^ ^4 if entity @e[type=marker,tag=arnis.car,tag=!arnis.car.me,distance=..2] run scoreboard players set #want arnis.car 0\n",
    ));
    out.push(f(
        "stuck",
        format!(
            "scoreboard players set #ps arnis.car 0\n\
             # Stuck driving straight at the player, it keeps to the roads for a while.\n\
             execute if score #clear arnis.car matches 1 run scoreboard players set @s arnis.pu {ROADS_AFTER_STUCK}\n\
             scoreboard players set @s arnis.ps 0\n\
             scoreboard players set @s arnis.pb 0\n\
             scoreboard players set @s arnis.pr {BACK_OUT_TICKS}\n\
             execute unless score @s arnis.pt matches 1.. run scoreboard players add @s arnis.pn 1\n"
        ),
    ));
    out.push(f(
        "back_out",
        "# Backing away from what it ran into, its nose turning towards the player as it goes.\n\
         scoreboard players remove @s arnis.pr 1\n\
         execute facing entity @a[tag=arnis.ptarget,limit=1] feet run function arnis:cars/police/face\n\
         function arnis:cars/police/steer\n\
         scoreboard players operation #ps arnis.car *= #neg1 arnis.car\n\
         scoreboard players set #kb arnis.car 1\n",
    ));

    // Along the lanes: towards a point a little way ahead, the further the faster it goes.
    out.push(f(
        "route",
        format!(
            "execute unless data entity @s data.s run return run function arnis:cars/police/off_road\n\
             scoreboard players operation #la arnis.car = @s arnis.wv\n\
             execute if score #la arnis.car matches ..-1 run scoreboard players set #la arnis.car 0\n\
             scoreboard players operation #la arnis.car /= #w_plook arnis.car\n\
             scoreboard players add #la arnis.car {LOOK_BLOCKS}\n\
             execute store result score #tx arnis.car run data get entity @a[tag=arnis.ptarget,limit=1] Pos[0]\n\
             execute store result score #tz arnis.car run data get entity @a[tag=arnis.ptarget,limit=1] Pos[2]\n\
             # The lane at the junction ahead is chosen in time to slow for it; up to it the car\n\
             # looks no further than a little past it, so it does not cut the corner.\n\
             execute if data entity @s data.pj run function arnis:cars/police/junction\n\
             execute unless data entity @s data.ns unless data entity @s data.pj run function arnis:cars/police/lane_end_near with entity @s data\n\
             execute store result storage arnis:police l int 1 run scoreboard players get #la arnis.car\n\
             scoreboard players set #hops arnis.car 4\n\
             function arnis:cars/police/follow\n"
        ),
    ));
    out.push(f(
        "follow",
        "data remove storage arnis:police wp\n\
         function arnis:cars/police/point with entity @s data\n\
         execute unless data storage arnis:police wp.x run return run function arnis:cars/police/next with entity @s data\n\
         data modify storage arnis:police wp.l set from storage arnis:police l\n\
         scoreboard players set #close arnis.car 0\n\
         function arnis:cars/police/close with storage arnis:police wp\n\
         scoreboard players remove #hops arnis.car 1\n\
         execute if score #close arnis.car matches 1 if score #hops arnis.car matches 1.. run return run function arnis:cars/police/onward\n\
         function arnis:cars/police/aim with storage arnis:police wp\n",
    ));
    out.push(f(
        "point",
        "$data modify storage arnis:police wp set from storage arnis:cars seg[$(s)].p[$(i)]\n",
    ));
    out.push(f(
        "close",
        "$execute if entity @s[x=$(x),y=$(y),z=$(z),distance=..$(l)] run scoreboard players set #close arnis.car 1\n",
    ));
    out.push(f(
        "onward",
        "execute store result score #i arnis.car run data get entity @s data.i\n\
         execute store result entity @s data.i int 1 run scoreboard players add #i arnis.car 1\n\
         function arnis:cars/police/follow\n",
    ));
    out.push(f(
        "next",
        "# At the end of a lane: on to the lane chosen for it on the way there, else one chosen\n\
         # now. Where it leads nowhere the car is off the lanes.\n\
         execute if data entity @s data.ns run return run function arnis:cars/police/switch\n\
         function arnis:cars/police/choose with entity @s data\n\
         execute unless data storage arnis:police best run return run function arnis:cars/police/lane_lost\n\
         function arnis:cars/police/junction_set with entity @s data\n\
         data modify entity @s data.s set from storage arnis:police best.s\n\
         data modify entity @s data.i set from storage arnis:police best.i\n\
         function arnis:cars/police/onward_lane\n",
    ));
    out.push(f(
        "choose",
        "# Of the lanes a lane leads on to, the one with the shortest way by road to the player,\n\
         # else the one ending nearest them, or any of them on patrol: in `best`, if any.\n\
         $data modify storage arnis:police cand set from storage arnis:cars seg[$(s)].n\n\
         data remove storage arnis:police best\n\
         data remove storage arnis:police bestf\n\
         scoreboard players set #best arnis.car 2147483647\n\
         scoreboard players set #bestf arnis.car 2147483647\n\
         scoreboard players set #fway arnis.car 0\n\
         execute if entity @a[tag=arnis.ptarget] run function arnis:cars/police/way_of\n\
         execute unless entity @a[tag=arnis.ptarget] run function arnis:cars/police/any\n\
         execute if entity @a[tag=arnis.ptarget] if data storage arnis:police cand[0] run function arnis:cars/police/candidate\n\
         execute if data storage arnis:police bestf run data modify storage arnis:police best set from storage arnis:police bestf\n",
    ));
    out.push(f(
        "switch",
        "execute store result score #ns arnis.car run data get entity @s data.ns\n\
         execute if score #ns arnis.car matches ..-1 run return run function arnis:cars/police/lane_lost\n\
         data modify entity @s data.s set from entity @s data.ns\n\
         data modify entity @s data.i set from entity @s data.ni\n\
         data remove entity @s data.ns\n\
         data remove entity @s data.ni\n\
         function arnis:cars/police/onward_lane\n",
    ));
    out.push(f(
        "onward_lane",
        "scoreboard players remove #hops arnis.car 1\n\
         execute if score #hops arnis.car matches 1.. run return run function arnis:cars/police/follow\n\
         data remove storage arnis:police wp\n\
         function arnis:cars/police/point with entity @s data\n\
         execute unless data storage arnis:police wp.x run return run function arnis:cars/police/off_road\n\
         function arnis:cars/police/aim with storage arnis:police wp\n",
    ));
    out.push(f(
        "lane_end_near",
        format!(
            "# Within the way it takes to slow from its speed for a corner, and a little: the lane on\n\
             # from the end of this one is chosen now.\n\
             scoreboard players operation #vv arnis.car = @s arnis.wv\n\
             scoreboard players operation #vv arnis.car /= #10 arnis.car\n\
             scoreboard players operation #vv arnis.car *= #vv arnis.car\n\
             scoreboard players operation #cc arnis.car = #w_pturn arnis.car\n\
             scoreboard players operation #cc arnis.car /= #10 arnis.car\n\
             scoreboard players operation #cc arnis.car *= #cc arnis.car\n\
             scoreboard players operation #vv arnis.car -= #cc arnis.car\n\
             scoreboard players operation #vv arnis.car > #zero arnis.car\n\
             scoreboard players operation #vv arnis.car /= #w_pbrake arnis.car\n\
             scoreboard players add #vv arnis.car {early}\n\
             data remove storage arnis:police le\n\
             $data modify storage arnis:police le set from storage arnis:cars seg[$(s)].p[-1]\n\
             execute unless data storage arnis:police le.x run return 0\n\
             execute store result score #dx arnis.car run data get storage arnis:police le.x\n\
             execute store result score #dz arnis.car run data get storage arnis:police le.z\n\
             execute store result score #jx arnis.car run data get entity @s Pos[0]\n\
             execute store result score #jz arnis.car run data get entity @s Pos[2]\n\
             scoreboard players operation #dx arnis.car -= #jx arnis.car\n\
             scoreboard players operation #dz arnis.car -= #jz arnis.car\n\
             function arnis:cars/police/octo\n\
             execute if score #d arnis.car <= #vv arnis.car run function arnis:cars/police/commit with entity @s data\n",
            early = LOOK_BLOCKS + 4,
        ),
    ));
    out.push(f(
        "commit",
        "function arnis:cars/police/choose with entity @s data\n\
         execute unless data storage arnis:police best run return run data modify entity @s data.ns set value -1\n\
         data modify entity @s data.ns set from storage arnis:police best.s\n\
         data modify entity @s data.ni set from storage arnis:police best.i\n\
         function arnis:cars/police/junction_set with entity @s data\n",
    ));
    out.push(f(
        "junction_set",
        "# The junction at the end of lane s, and how sharp the turn there onto `best` is: the\n\
         # lane's last stretch against the next lane's first, as straight, a bend, a corner or\n\
         # sharper.\n\
         $data modify entity @s data.pj set from storage arnis:cars seg[$(s)].p[-1]\n\
         data modify entity @s data.pa set value 0\n\
         data remove storage arnis:police ja\n\
         data remove storage arnis:police jc\n\
         $data modify storage arnis:police ja set from storage arnis:cars seg[$(s)].p[-2]\n\
         execute store result storage arnis:police jn.k int 1 run data get storage arnis:police best.i\n\
         data modify storage arnis:police jn.s set from storage arnis:police best.s\n\
         function arnis:cars/police/junction_lane with storage arnis:police jn\n\
         execute unless data storage arnis:police jd.x if data storage arnis:police jc.x run function arnis:cars/police/junction_short\n\
         execute unless data storage arnis:police ja.x run return 0\n\
         execute unless data storage arnis:police jc.x run return 0\n\
         execute unless data storage arnis:police jd.x run return 0\n\
         execute store result score #ux arnis.car run data get entity @s data.pj.x 10\n\
         execute store result score #uz arnis.car run data get entity @s data.pj.z 10\n\
         execute store result score #dx arnis.car run data get storage arnis:police ja.x 10\n\
         execute store result score #dz arnis.car run data get storage arnis:police ja.z 10\n\
         scoreboard players operation #ux arnis.car -= #dx arnis.car\n\
         scoreboard players operation #uz arnis.car -= #dz arnis.car\n\
         execute store result score #vx arnis.car run data get storage arnis:police jd.x 10\n\
         execute store result score #vz arnis.car run data get storage arnis:police jd.z 10\n\
         execute store result score #dx arnis.car run data get storage arnis:police jc.x 10\n\
         execute store result score #dz arnis.car run data get storage arnis:police jc.z 10\n\
         scoreboard players operation #vx arnis.car -= #dx arnis.car\n\
         scoreboard players operation #vz arnis.car -= #dz arnis.car\n\
         # Their dot product, against their lengths' product.\n\
         scoreboard players operation #dot arnis.car = #ux arnis.car\n\
         scoreboard players operation #dot arnis.car *= #vx arnis.car\n\
         scoreboard players operation #dm arnis.car = #uz arnis.car\n\
         scoreboard players operation #dm arnis.car *= #vz arnis.car\n\
         scoreboard players operation #dot arnis.car += #dm arnis.car\n\
         scoreboard players operation #dot arnis.car *= #100 arnis.car\n\
         scoreboard players operation #dx arnis.car = #ux arnis.car\n\
         scoreboard players operation #dz arnis.car = #uz arnis.car\n\
         function arnis:cars/police/octo\n\
         scoreboard players operation #nn arnis.car = #d arnis.car\n\
         scoreboard players operation #dx arnis.car = #vx arnis.car\n\
         scoreboard players operation #dz arnis.car = #vz arnis.car\n\
         function arnis:cars/police/octo\n\
         scoreboard players operation #nn arnis.car *= #d arnis.car\n\
         scoreboard players set #pa arnis.car 3\n\
         scoreboard players operation #lim arnis.car = #nn arnis.car\n\
         scoreboard players operation #lim arnis.car *= #neg17 arnis.car\n\
         execute if score #dot arnis.car > #lim arnis.car run scoreboard players set #pa arnis.car 2\n\
         scoreboard players operation #lim arnis.car = #nn arnis.car\n\
         scoreboard players operation #lim arnis.car *= #70 arnis.car\n\
         execute if score #dot arnis.car > #lim arnis.car run scoreboard players set #pa arnis.car 1\n\
         scoreboard players operation #lim arnis.car = #nn arnis.car\n\
         scoreboard players operation #lim arnis.car *= #94 arnis.car\n\
         execute if score #dot arnis.car > #lim arnis.car run scoreboard players set #pa arnis.car 0\n\
         execute store result entity @s data.pa int 1 run scoreboard players get #pa arnis.car\n",
    ));
    out.push(f(
        "junction_lane",
        "# The next lane's first stretch, from its entry point on.\n\
         $data modify storage arnis:police jc set from storage arnis:cars seg[$(s)].p[$(k)]\n\
         execute store result score #jk arnis.car run data get storage arnis:police jn.k\n\
         execute store result storage arnis:police jn.k int 1 run scoreboard players add #jk arnis.car 1\n\
         function arnis:cars/police/junction_far with storage arnis:police jn\n",
    ));
    out.push(f(
        "junction_short",
        "# A lane entered at its last point: its way is from the junction to there.\n\
         data modify storage arnis:police jd set from storage arnis:police jc\n\
         data modify storage arnis:police jc set from entity @s data.pj\n",
    ));
    out.push(f(
        "junction_far",
        "data remove storage arnis:police jd\n\
         $data modify storage arnis:police jd set from storage arnis:cars seg[$(s)].p[$(k)]\n",
    ));
    out.push(f(
        "junction",
        format!(
            "# Run each tick up to the junction ahead: passed once by it or beyond it; till then the\n\
             # look ahead reaches a little past it at most.\n\
             execute store result score #jx arnis.car run data get entity @s data.pj.x\n\
             execute store result score #jz arnis.car run data get entity @s data.pj.z\n\
             execute store result score #dx arnis.car run data get entity @s Pos[0]\n\
             execute store result score #dz arnis.car run data get entity @s Pos[2]\n\
             scoreboard players operation #dx arnis.car -= #jx arnis.car\n\
             scoreboard players operation #dz arnis.car -= #jz arnis.car\n\
             function arnis:cars/police/octo\n\
             scoreboard players operation #dpj arnis.car = #d arnis.car\n\
             execute if score #dpj arnis.car matches ..{by} run return run function arnis:cars/police/junction_passed\n\
             scoreboard players set #jpass arnis.car 0\n\
             function arnis:cars/police/junction_behind with entity @s data.pj\n\
             execute if score #jpass arnis.car matches 1 run return run function arnis:cars/police/junction_passed\n\
             scoreboard players operation #lj arnis.car = #dpj arnis.car\n\
             scoreboard players add #lj arnis.car {past}\n\
             scoreboard players operation #la arnis.car < #lj arnis.car\n",
            by = 3,
            past = 4,
        ),
    ));
    out.push(f(
        "junction_behind",
        "$execute positioned $(x) $(y) $(z) rotated as @s rotated ~ 0 positioned ^ ^ ^1000 if entity @s[distance=..1000] run scoreboard players set #jpass arnis.car 1\n",
    ));
    out.push(f(
        "junction_passed",
        "data remove entity @s data.pj\n\
         data remove entity @s data.pa\n",
    ));
    out.push(f(
        "junction_forget",
        "data remove entity @s data.ns\n\
         data remove entity @s data.ni\n\
         function arnis:cars/police/junction_passed\n",
    ));
    out.push(f(
        "corner",
        "# Slowing in time for the turn at the junction ahead: no faster than it could still brake\n\
         # from, over the way left, to the speed for a bend, a corner or a sharper turn.\n\
         execute store result score #pa arnis.car run data get entity @s data.pa\n\
         execute if score #pa arnis.car matches ..0 run return 0\n\
         execute if score #pa arnis.car matches 1 run scoreboard players operation #cap arnis.car = #w_pbend arnis.car\n\
         execute if score #pa arnis.car matches 2 run scoreboard players operation #cap arnis.car = #w_pturn arnis.car\n\
         execute if score #pa arnis.car matches 3.. run scoreboard players operation #cap arnis.car = #w_pcreep arnis.car\n\
         execute store result score #jx arnis.car run data get entity @s data.pj.x\n\
         execute store result score #jz arnis.car run data get entity @s data.pj.z\n\
         execute store result score #dx arnis.car run data get entity @s Pos[0]\n\
         execute store result score #dz arnis.car run data get entity @s Pos[2]\n\
         scoreboard players operation #dx arnis.car -= #jx arnis.car\n\
         scoreboard players operation #dz arnis.car -= #jz arnis.car\n\
         function arnis:cars/police/octo\n\
         scoreboard players operation #dpj arnis.car = #d arnis.car\n\
         scoreboard players operation #vv arnis.car = @s arnis.wv\n\
         scoreboard players operation #vv arnis.car /= #10 arnis.car\n\
         scoreboard players operation #vv arnis.car *= #vv arnis.car\n\
         scoreboard players operation #cc arnis.car = #cap arnis.car\n\
         scoreboard players operation #cc arnis.car /= #10 arnis.car\n\
         scoreboard players operation #cc arnis.car *= #cc arnis.car\n\
         scoreboard players operation #vv arnis.car -= #cc arnis.car\n\
         scoreboard players operation #dd arnis.car = #dpj arnis.car\n\
         scoreboard players remove #dd arnis.car 2\n\
         scoreboard players operation #dd arnis.car > #zero arnis.car\n\
         scoreboard players operation #dd arnis.car *= #w_pbrake arnis.car\n\
         execute if score #vv arnis.car > #dd arnis.car run scoreboard players operation #want arnis.car < #cap arnis.car\n",
    ));
    out.push(f(
        "lane_lost",
        "data remove entity @s data.s\n\
         function arnis:cars/police/junction_forget\n\
         function arnis:cars/police/off_road\n",
    ));
    out.push(f(
        "any",
        "execute store result score #n arnis.car run data get storage arnis:police cand\n\
         execute if score #n arnis.car matches ..0 run return 0\n\
         execute store result score #r arnis.car run random value 0..999\n\
         scoreboard players operation #r arnis.car %= #n arnis.car\n\
         execute store result storage arnis:police k int 1 run scoreboard players get #r arnis.car\n\
         function arnis:cars/police/any_pick with storage arnis:police\n",
    ));
    out.push(f(
        "any_pick",
        "$data modify storage arnis:police best set from storage arnis:police cand[$(k)]\n",
    ));
    out.push(f(
        "candidate",
        "data modify storage arnis:police c set from storage arnis:police cand[0]\n\
         data remove storage arnis:police cand[0]\n\
         data remove storage arnis:police ce\n\
         function arnis:cars/police/lane_end with storage arnis:police c\n\
         execute if data storage arnis:police ce.x run function arnis:cars/police/measure\n\
         execute if score #fway arnis.car matches 1 run function arnis:cars/police/way_cand\n\
         execute if data storage arnis:police cand[0] run function arnis:cars/police/candidate\n",
    ));
    out.push(f(
        "lane_end",
        "$data modify storage arnis:police ce set from storage arnis:cars seg[$(s)].p[-1]\n",
    ));
    out.push(f(
        "measure",
        "execute store result score #dx arnis.car run data get storage arnis:police ce.x\n\
         execute store result score #dz arnis.car run data get storage arnis:police ce.z\n\
         scoreboard players operation #dx arnis.car -= #tx arnis.car\n\
         scoreboard players operation #dz arnis.car -= #tz arnis.car\n\
         execute if score #dx arnis.car matches 30000.. run scoreboard players set #dx arnis.car 30000\n\
         execute if score #dx arnis.car matches ..-30000 run scoreboard players set #dx arnis.car -30000\n\
         execute if score #dz arnis.car matches 30000.. run scoreboard players set #dz arnis.car 30000\n\
         execute if score #dz arnis.car matches ..-30000 run scoreboard players set #dz arnis.car -30000\n\
         scoreboard players operation #dx arnis.car *= #dx arnis.car\n\
         scoreboard players operation #dz arnis.car *= #dz arnis.car\n\
         scoreboard players operation #dx arnis.car += #dz arnis.car\n\
         execute if score #dx arnis.car < #best arnis.car run function arnis:cars/police/better\n",
    ));
    out.push(f(
        "better",
        "scoreboard players operation #best arnis.car = #dx arnis.car\n\
         data modify storage arnis:police best set from storage arnis:police c\n",
    ));
    out.push(f(
        "aim",
        "# Far from the lane, as after chasing someone off it: straight at them, or back to it.\n\
         tag @s remove arnis.police.astray\n\
         $execute unless entity @s[x=$(x),y=$(y),z=$(z),distance=..48] run tag @s add arnis.police.astray\n\
         execute if entity @s[tag=arnis.police.astray] if entity @a[tag=arnis.ptarget] run return run function arnis:cars/police/hunt\n\
         $execute facing $(x) $(y) $(z) run function arnis:cars/police/face\n\
         function arnis:cars/police/steer\n\
         execute if data entity @s data.pj run function arnis:cars/police/corner\n\
         function arnis:cars/police/drive\n",
    ));
    out.push(f(
        "off_road",
        "# Off the lanes: after the player if there is one, else standing until back on a lane.\n\
         tag @s add arnis.police.astray\n\
         execute if entity @a[tag=arnis.ptarget] run return run function arnis:cars/police/hunt\n\
         scoreboard players set #want arnis.car 0\n\
         scoreboard players set #ady arnis.car 0\n\
         scoreboard players set #ps arnis.car 0\n\
         function arnis:cars/police/drive\n",
    ));
    // Back onto a lane near where it is, once a second while away from its own.
    out.push(f(
        "relane",
        "execute store result score #cx arnis.car run data get entity @s Pos[0]\n\
         execute store result score #cz arnis.car run data get entity @s Pos[2]\n\
         scoreboard players operation #cx arnis.car /= #spot_cell arnis.car\n\
         scoreboard players operation #cz arnis.car /= #spot_cell arnis.car\n\
         execute store result storage arnis:police rl.cx int 1 run scoreboard players get #cx arnis.car\n\
         execute store result storage arnis:police rl.cz int 1 run scoreboard players get #cz arnis.car\n\
         function arnis:cars/police/relane_cell with storage arnis:police rl\n",
    ));
    out.push(f(
        "relane_cell",
        "$execute store result score #n arnis.car run data get storage arnis:cars grid.\"$(cx)_$(cz)\"\n\
         execute if score #n arnis.car matches ..0 run return 0\n\
         execute store result score #r arnis.car run random value 0..999999\n\
         scoreboard players operation #r arnis.car %= #n arnis.car\n\
         execute store result storage arnis:police rl.k int 1 run scoreboard players get #r arnis.car\n\
         function arnis:cars/police/relane_spot with storage arnis:police rl\n",
    ));
    out.push(f(
        "relane_spot",
        "$data modify storage arnis:police rl.s set from storage arnis:cars grid.\"$(cx)_$(cz)\"[$(k)][0]\n\
         $data modify storage arnis:police rl.i set from storage arnis:cars grid.\"$(cx)_$(cz)\"[$(k)][1]\n\
         data remove storage arnis:police wp\n\
         function arnis:cars/police/point with storage arnis:police rl\n\
         execute unless data storage arnis:police wp.x run return 0\n\
         data modify storage arnis:police wp.l set value 40\n\
         scoreboard players set #close arnis.car 0\n\
         function arnis:cars/police/close with storage arnis:police wp\n\
         execute if score #close arnis.car matches 0 run return 0\n\
         data modify entity @s data.s set from storage arnis:police rl.s\n\
         data modify entity @s data.i set from storage arnis:police rl.i\n\
         function arnis:cars/police/junction_forget\n\
         tag @s remove arnis.police.astray\n",
    ));

    // The way by road to a wanted player from every lane around them: worked out once every
    // few seconds, outwards from the lanes by the player, in rounds of a few blocks of road.
    out.push(f(
        "way",
        format!(
            "execute unless score @s arnis.pid matches 1.. run function arnis:cars/police/way_number\n\
             scoreboard players add @s arnis.fage 1\n\
             execute if score #fj_on arnis.car matches 1 run return 0\n\
             # Due every few seconds, and at once when they have gone far from where it was from.\n\
             execute store result score #dx arnis.car run data get entity @s Pos[0]\n\
             execute store result score #dz arnis.car run data get entity @s Pos[2]\n\
             scoreboard players operation #dx arnis.car -= @s arnis.gx\n\
             scoreboard players operation #dz arnis.car -= @s arnis.gz\n\
             function arnis:cars/police/octo\n\
             execute if score #d arnis.car matches {WAY_MOVED}.. run scoreboard players set @s arnis.fage {WAY_SECONDS}\n\
             execute if score @s arnis.fage matches {WAY_SECONDS}.. run function arnis:cars/police/way_start\n"
        ),
    ));
    out.push(f(
        "way_number",
        format!(
            "scoreboard players add #pid arnis.car 1\n\
             scoreboard players operation @s arnis.pid = #pid arnis.car\n\
             scoreboard players set @s arnis.fage {WAY_SECONDS}\n"
        ),
    ));
    out.push(f(
        "way_drop",
        "execute store result storage arnis:police wd.pid int 1 run scoreboard players get @s arnis.pid\n\
         function arnis:cars/police/way_forget with storage arnis:police wd\n\
         scoreboard players reset @s arnis.pid\n",
    ));
    out.push(f(
        "way_forget",
        "$data remove storage arnis:police fd.\"$(pid)\"\n",
    ));
    let mut start = format!(
        "# Run as the player, from the lane points in the map cells around them.\n\
         scoreboard players set @s arnis.fage 0\n\
         scoreboard players operation #fj_pid arnis.car = @s arnis.pid\n\
         execute store result score #gx arnis.car run data get entity @s Pos[0]\n\
         execute store result score #gz arnis.car run data get entity @s Pos[2]\n\
         scoreboard players operation @s arnis.gx = #gx arnis.car\n\
         scoreboard players operation @s arnis.gz = #gz arnis.car\n\
         data modify storage arnis:police fj set value {{b:[{}]}}\n\
         data modify storage arnis:police fj.c set from storage arnis:police g.none\n\
         scoreboard players set #fj_k arnis.car 0\n\
         scoreboard players operation #gcx arnis.car = #gx arnis.car\n\
         scoreboard players operation #gcx arnis.car /= #spot_cell arnis.car\n\
         scoreboard players operation #gcz arnis.car = #gz arnis.car\n\
         scoreboard players operation #gcz arnis.car /= #spot_cell arnis.car\n",
        vec!["[]"; (WAY_REACH / WAY_STEP) as usize].join(","),
    );
    // The cell a step over, with the step as `add` or `remove`, which take no negatives.
    let step = |name: &str, d: i32| match d {
        0 => String::new(),
        d if d > 0 => format!("scoreboard players add {name} arnis.car {d}\n"),
        d => format!("scoreboard players remove {name} arnis.car {}\n", -d),
    };
    for dx in -1..=1 {
        for dz in -1..=1 {
            let _ = write!(
                start,
                "scoreboard players operation #wcx arnis.car = #gcx arnis.car\n\
                 {}\
                 scoreboard players operation #wcz arnis.car = #gcz arnis.car\n\
                 {}\
                 execute store result storage arnis:police fj.cell.cx int 1 run scoreboard players get #wcx arnis.car\n\
                 execute store result storage arnis:police fj.cell.cz int 1 run scoreboard players get #wcz arnis.car\n\
                 function arnis:cars/police/way_cell with storage arnis:police fj.cell\n",
                step("#wcx", dx),
                step("#wcz", dz),
            );
        }
    }
    start.push_str("scoreboard players set #fj_on arnis.car 1\n");
    out.push(f("way_start", start));
    out.push(f(
        "way_cell",
        "data remove storage arnis:police fs\n\
         $data modify storage arnis:police fs set from storage arnis:cars grid.\"$(cx)_$(cz)\"\n\
         execute if data storage arnis:police fs[0] run function arnis:cars/police/way_spot\n",
    ));
    out.push(f(
        "way_spot",
        "data modify storage arnis:police fq.s set from storage arnis:police fs[0][0]\n\
         data modify storage arnis:police fq.i set from storage arnis:police fs[0][1]\n\
         data remove storage arnis:police fs[0]\n\
         function arnis:cars/police/way_seed with storage arnis:police fq\n\
         execute if data storage arnis:police fs[0] run function arnis:cars/police/way_spot\n",
    ));
    out.push(f(
        "way_seed",
        "# A lane point by the player: the way is along the lane to it, then on to the player,\n\
         # counted twice as it is off the lane.\n\
         $execute store result score #qx arnis.car run data get storage arnis:cars seg[$(s)].p[$(i)].x\n\
         $execute store result score #qz arnis.car run data get storage arnis:cars seg[$(s)].p[$(i)].z\n\
         scoreboard players operation #dx arnis.car = #qx arnis.car\n\
         scoreboard players operation #dx arnis.car -= #gx arnis.car\n\
         scoreboard players operation #dz arnis.car = #qz arnis.car\n\
         scoreboard players operation #dz arnis.car -= #gz arnis.car\n\
         function arnis:cars/police/octo\n\
         scoreboard players operation #fl arnis.car = #d arnis.car\n\
         scoreboard players operation #fl arnis.car += #d arnis.car\n\
         $execute store result score #dx arnis.car run data get storage arnis:cars seg[$(s)].p[0].x\n\
         $execute store result score #dz arnis.car run data get storage arnis:cars seg[$(s)].p[0].z\n\
         scoreboard players operation #dx arnis.car -= #qx arnis.car\n\
         scoreboard players operation #dz arnis.car -= #qz arnis.car\n\
         function arnis:cars/police/octo\n\
         scoreboard players operation #fl arnis.car += #d arnis.car\n\
         execute if score #fl arnis.car >= #f_reach arnis.car run return 0\n\
         $execute store result score #fo arnis.car run data get storage arnis:police fj.c[$(s)]\n\
         execute if score #fl arnis.car >= #fo arnis.car run return 0\n\
         $data modify storage arnis:police fj.e2 set value {s:$(s)}\n\
         function arnis:cars/police/way_put\n",
    ));
    out.push(f(
        "octo",
        "# About the distance #dx, #dz make, in #d: the longer plus four tenths of the shorter.\n\
         execute if score #dx arnis.car matches ..-1 run scoreboard players operation #dx arnis.car *= #neg1 arnis.car\n\
         execute if score #dz arnis.car matches ..-1 run scoreboard players operation #dz arnis.car *= #neg1 arnis.car\n\
         scoreboard players operation #d arnis.car = #dx arnis.car\n\
         scoreboard players operation #d arnis.car > #dz arnis.car\n\
         scoreboard players operation #dm arnis.car = #dx arnis.car\n\
         scoreboard players operation #dm arnis.car < #dz arnis.car\n\
         scoreboard players operation #dm arnis.car *= #41 arnis.car\n\
         scoreboard players operation #dm arnis.car /= #100 arnis.car\n\
         scoreboard players operation #d arnis.car += #dm arnis.car\n",
    ));
    out.push(f(
        "way_put",
        "# A lane's way, #fl blocks, and into the round it is looked on from.\n\
         execute store result storage arnis:police fj.e2.c int 1 run scoreboard players get #fl arnis.car\n\
         scoreboard players operation #fk arnis.car = #fl arnis.car\n\
         scoreboard players operation #fk arnis.car /= #f_step arnis.car\n\
         scoreboard players operation #fk arnis.car -= #fj_k arnis.car\n\
         execute store result storage arnis:police fj.e2.k int 1 run scoreboard players get #fk arnis.car\n\
         function arnis:cars/police/way_set with storage arnis:police fj.e2\n",
    ));
    out.push(f(
        "way_set",
        "$data modify storage arnis:police fj.c[$(s)] set value $(c)\n\
         $data modify storage arnis:police fj.b[$(k)] append value {s:$(s),c:$(c)}\n",
    ));
    out.push(f(
        "way_tick",
        format!(
            "scoreboard players set #fj_n arnis.car {WAY_LANES_PER_TICK}\n\
             function arnis:cars/police/way_pop\n"
        ),
    ));
    out.push(f(
        "way_pop",
        "# The nearest round with lanes left in it, and its first lane.\n\
         execute unless data storage arnis:police fj.b[0] run return run function arnis:cars/police/way_done\n\
         execute unless data storage arnis:police fj.b[0][0] run return run function arnis:cars/police/way_round\n\
         data modify storage arnis:police fj.e set from storage arnis:police fj.b[0][0]\n\
         data remove storage arnis:police fj.b[0][0]\n\
         function arnis:cars/police/way_lane with storage arnis:police fj.e\n\
         scoreboard players remove #fj_n arnis.car 1\n\
         execute if score #fj_n arnis.car matches 1.. run function arnis:cars/police/way_pop\n",
    ));
    out.push(f(
        "way_round",
        "data remove storage arnis:police fj.b[0]\n\
         scoreboard players add #fj_k arnis.car 1\n\
         function arnis:cars/police/way_pop\n",
    ));
    out.push(f(
        "way_lane",
        "# A lane whose way is known, unless a shorter one was found since: the lanes into it are\n\
         # that much further by their own length.\n\
         $execute store result score #fo arnis.car run data get storage arnis:police fj.c[$(s)]\n\
         $execute unless score #fo arnis.car matches $(c) run return 0\n\
         $scoreboard players set #fc arnis.car $(c)\n\
         data remove storage arnis:police fj.ps\n\
         $data modify storage arnis:police fj.ps set from storage arnis:police g.pre[$(s)]\n\
         execute if data storage arnis:police fj.ps[0] run function arnis:cars/police/way_into\n",
    ));
    out.push(f(
        "way_into",
        "execute store result storage arnis:police fj.r.p int 1 run data get storage arnis:police fj.ps[0]\n\
         data remove storage arnis:police fj.ps[0]\n\
         function arnis:cars/police/way_from with storage arnis:police fj.r\n\
         execute if data storage arnis:police fj.ps[0] run function arnis:cars/police/way_into\n",
    ));
    out.push(f(
        "way_from",
        "$execute store result score #fl arnis.car run data get storage arnis:police g.len[$(p)]\n\
         scoreboard players operation #fl arnis.car += #fc arnis.car\n\
         execute if score #fl arnis.car >= #f_reach arnis.car run return 0\n\
         $execute store result score #fo arnis.car run data get storage arnis:police fj.c[$(p)]\n\
         execute if score #fl arnis.car >= #fo arnis.car run return 0\n\
         $data modify storage arnis:police fj.e2 set value {s:$(p)}\n\
         function arnis:cars/police/way_put\n",
    ));
    out.push(f(
        "way_done",
        "# Kept for the player while they are still wanted.\n\
         scoreboard players set #fj_on arnis.car 0\n\
         scoreboard players set #fj_keep arnis.car 0\n\
         execute as @a[scores={arnis.wanted=1..}] if score @s arnis.pid = #fj_pid arnis.car run scoreboard players set #fj_keep arnis.car 1\n\
         execute store result storage arnis:police fj.e.pid int 1 run scoreboard players get #fj_pid arnis.car\n\
         execute if score #fj_keep arnis.car matches 1 run function arnis:cars/police/way_keep with storage arnis:police fj.e\n\
         data remove storage arnis:police fj\n",
    ));
    out.push(f(
        "way_keep",
        "$data modify storage arnis:police fd.\"$(pid)\" set from storage arnis:police fj.c\n",
    ));
    out.push(f(
        "way_of",
        "# Whether the way to the player this police car is after is known.\n\
         execute store result storage arnis:police fk.pid int 1 run scoreboard players get @a[tag=arnis.ptarget,limit=1] arnis.pid\n\
         function arnis:cars/police/way_known with storage arnis:police fk\n",
    ));
    out.push(f(
        "way_known",
        "$execute if data storage arnis:police fd.\"$(pid)\" run scoreboard players set #fway arnis.car 1\n",
    ));
    out.push(f(
        "way_cand",
        "data modify storage arnis:police fk.s set from storage arnis:police c.s\n\
         function arnis:cars/police/way_value with storage arnis:police fk\n",
    ));
    out.push(f(
        "way_value",
        "$execute store result score #fv arnis.car run data get storage arnis:police fd.\"$(pid)\"[$(s)]\n\
         execute if score #fv arnis.car >= #f_inf arnis.car run return 0\n\
         execute if score #fv arnis.car >= #bestf arnis.car run return 0\n\
         scoreboard players operation #bestf arnis.car = #fv arnis.car\n\
         data modify storage arnis:police bestf set from storage arnis:police c\n",
    ));

    // Turning round, with the player out of reach behind and the way back that much shorter.
    out.push(f(
        "turn_check",
        format!(
            "execute unless data entity @s data.s run return 0\n\
             execute if entity @s[tag=arnis.police.astray] run return 0\n\
             tag @a[tag=arnis.pturn] remove arnis.pturn\n\
             tag @a[scores={{arnis.wanted=1..}},gamemode=!spectator,distance=..{GIVE_UP},sort=nearest,limit=1] add arnis.pturn\n\
             scoreboard players set #tb arnis.car 0\n\
             execute unless entity @a[tag=arnis.pturn,distance=..{HUNT}] rotated as @s rotated ~ 0 positioned ^ ^ ^-1000 if entity @a[tag=arnis.pturn,distance=..1000] run scoreboard players set #tb arnis.car 1\n\
             execute store result storage arnis:police tu.pid int 1 run scoreboard players get @a[tag=arnis.pturn,limit=1] arnis.pid\n\
             tag @a[tag=arnis.pturn] remove arnis.pturn\n\
             execute if score #tb arnis.car matches 0 run return 0\n\
             data modify storage arnis:police tu.s set from entity @s data.s\n\
             execute store result score #ux arnis.car run data get entity @s Pos[0]\n\
             execute store result score #uz arnis.car run data get entity @s Pos[2]\n\
             function arnis:cars/police/turn_weigh with storage arnis:police tu\n"
        ),
    ));
    out.push(f(
        "turn_weigh",
        format!(
            "$execute unless data storage arnis:police fd.\"$(pid)\" run return 0\n\
             $execute store result score #rv arnis.car run data get storage arnis:police g.rev[$(s)]\n\
             execute if score #rv arnis.car matches ..-1 run return 0\n\
             execute store result storage arnis:police tu.r int 1 run scoreboard players get #rv arnis.car\n\
             # On: to the end of its lane, then the shortest way from there.\n\
             scoreboard players set #on arnis.car {NO_WAY}\n\
             data remove storage arnis:police tn\n\
             $data modify storage arnis:police tn set from storage arnis:cars seg[$(s)].n\n\
             data modify storage arnis:police tv.pid set from storage arnis:police tu.pid\n\
             execute if data storage arnis:police tn[0] run function arnis:cars/police/turn_on\n\
             $execute store result score #dx arnis.car run data get storage arnis:cars seg[$(s)].p[-1].x\n\
             $execute store result score #dz arnis.car run data get storage arnis:cars seg[$(s)].p[-1].z\n\
             scoreboard players operation #dx arnis.car -= #ux arnis.car\n\
             scoreboard players operation #dz arnis.car -= #uz arnis.car\n\
             function arnis:cars/police/octo\n\
             scoreboard players operation #on arnis.car += #d arnis.car\n\
             # Back: the way from the lane back, less the stretch of it behind the car, and the turn.\n\
             function arnis:cars/police/turn_back with storage arnis:police tu\n\
             execute if score #bk arnis.car >= #on arnis.car run return 0\n\
             function arnis:cars/police/turn_round with storage arnis:police tu\n"
        ),
    ));
    out.push(f(
        "turn_on",
        "data modify storage arnis:police tv.s set from storage arnis:police tn[0].s\n\
         data remove storage arnis:police tn[0]\n\
         function arnis:cars/police/turn_next with storage arnis:police tv\n\
         execute if data storage arnis:police tn[0] run function arnis:cars/police/turn_on\n",
    ));
    out.push(f(
        "turn_next",
        "$execute store result score #fv arnis.car run data get storage arnis:police fd.\"$(pid)\"[$(s)]\n\
         scoreboard players operation #on arnis.car < #fv arnis.car\n",
    ));
    out.push(f(
        "turn_back",
        format!(
            "$execute store result score #bk arnis.car run data get storage arnis:police fd.\"$(pid)\"[$(r)]\n\
             execute if score #bk arnis.car >= #f_inf arnis.car run return run scoreboard players set #bk arnis.car 2147483647\n\
             $execute store result score #dx arnis.car run data get storage arnis:cars seg[$(r)].p[0].x\n\
             $execute store result score #dz arnis.car run data get storage arnis:cars seg[$(r)].p[0].z\n\
             scoreboard players operation #dx arnis.car -= #ux arnis.car\n\
             scoreboard players operation #dz arnis.car -= #uz arnis.car\n\
             function arnis:cars/police/octo\n\
             scoreboard players operation #bk arnis.car -= #d arnis.car\n\
             scoreboard players add #bk arnis.car {TURN_ROUND}\n"
        ),
    ));
    out.push(f(
        "turn_round",
        format!(
            "# Onto the lane back, from its first point past the car, which it swings round to.\n\
             $data modify entity @s data.s set value $(r)\n\
             data modify entity @s data.i set value 0\n\
             function arnis:cars/police/junction_forget\n\
             scoreboard players set #tp_n arnis.car 64\n\
             function arnis:cars/police/turn_point\n\
             scoreboard players set @s arnis.pt {TURN_ROUND_SECONDS}\n"
        ),
    ));
    out.push(f(
        "turn_point",
        "data remove storage arnis:police tw\n\
         function arnis:cars/police/turn_fetch with entity @s data\n\
         execute unless data storage arnis:police tw.x run return 0\n\
         scoreboard players set #tah arnis.car 0\n\
         function arnis:cars/police/turn_ahead with storage arnis:police tw\n\
         execute if score #tah arnis.car matches 0 run return 0\n\
         execute store result score #i arnis.car run data get entity @s data.i\n\
         execute store result entity @s data.i int 1 run scoreboard players add #i arnis.car 1\n\
         scoreboard players remove #tp_n arnis.car 1\n\
         execute if score #tp_n arnis.car matches 1.. run function arnis:cars/police/turn_point\n",
    ));
    out.push(f(
        "turn_fetch",
        "$data modify storage arnis:police tw set from storage arnis:cars seg[$(s)].p[$(i)]\n",
    ));
    out.push(f(
        "turn_ahead",
        "# A point of the lane back that lies ahead of the car as it faces, or right by it, is\n\
         # behind it on that lane.\n\
         $execute positioned $(x) $(y) $(z) if entity @s[distance=..4] run scoreboard players set #tah arnis.car 1\n\
         $execute positioned $(x) $(y) $(z) rotated as @s rotated ~ 0 positioned ^ ^ ^-1000 if entity @s[distance=..1000] run scoreboard players set #tah arnis.car 1\n",
    ));

    // The traffic ahead of a police car pulls over to the side for a few seconds.
    out.push(f(
        "clear_way",
        "execute rotated as @s rotated ~ 0 positioned ^ ^ ^10 as @e[type=marker,tag=arnis.car,tag=!arnis.car.driven,tag=!arnis.car.parked,tag=!arnis.car.yield,tag=!arnis.car.fallen,distance=..7] at @s run function arnis:cars/police/pull_over\n",
    ));
    out.push(f(
        "pull_over",
        "# Only a car the traffic has numbered, whose parts go with it. Its own marker is not in\n\
         # its way.\n\
         execute unless score @s arnis.car matches 1.. run return 0\n\
         tag @s add arnis.car.me\n\
         function arnis:cars/police/pull_side\n\
         tag @s remove arnis.car.me\n",
    ));
    out.push(f(
        "pull_side",
        format!(
            "# To the right if there is room there, else to the left; nowhere if neither has. It stays\n\
             # at its height, so only ground about level with the road will do.\n\
             scoreboard players set #tlo arnis.car -500\n\
             scoreboard players set #thi arnis.car 500\n\
             execute store result score #y arnis.car run data get entity @s Pos[1] 1000\n\
             scoreboard players operation #y0 arnis.car = #y arnis.car\n\
             scoreboard players operation #y0 arnis.car /= #1000 arnis\n\
             scoreboard players operation #y0 arnis.car *= #1000 arnis\n\
             execute rotated as @s rotated ~ 0 positioned ^-{half} ^ ^{ahead} run function arnis:cars/police/room\n\
             execute if score #room arnis.car matches 1 rotated as @s rotated ~ 0 positioned ^-{full} ^ ^{ahead} run function arnis:cars/police/room\n\
             execute if score #room arnis.car matches 1 run return run function arnis:cars/police/yield {{side:-1}}\n\
             execute rotated as @s rotated ~ 0 positioned ^{half} ^ ^{ahead} run function arnis:cars/police/room\n\
             execute if score #room arnis.car matches 1 rotated as @s rotated ~ 0 positioned ^{full} ^ ^{ahead} run function arnis:cars/police/room\n\
             execute if score #room arnis.car matches 1 run function arnis:cars/police/yield {{side:1}}\n",
            half = PULL_OVER / 2.0,
            full = PULL_OVER,
            ahead = 3.0 * setup.size,
        ),
    ));
    out.push(f(
        "room",
        "# Room for a car here: drivable ground about level with the road, and nothing on it.\n\
         scoreboard players set #room arnis.car 0\n\
         execute if entity @e[type=marker,tag=arnis.car,tag=!arnis.car.me,distance=..2.5] run return 0\n\
         execute if entity @e[type=item_display,tag=arnis.parked,distance=..2.5] run return 0\n\
         execute if entity @e[tag=arnis.walker,distance=..1.8] run return 0\n\
         execute if entity @a[gamemode=!spectator,distance=..1.8] run return 0\n\
         function arnis:cars/wheel/column\n\
         execute if score #g arnis.car matches 2147483647 run return 0\n\
         scoreboard players operation #g arnis.car -= #y0 arnis.car\n\
         execute if score #g arnis.car >= #tlo arnis.car if score #g arnis.car <= #thi arnis.car run scoreboard players set #room arnis.car 1\n",
    ));
    out.push(f(
        "yield",
        format!(
            "$scoreboard players set @s arnis.ys $(side)\n\
             tag @s add arnis.car.yield\n\
             scoreboard players set @s arnis.yt {PULL_OVER_TICKS}\n\
             scoreboard players set @s arnis.yo 0\n\
             scoreboard players set @s arnis.yl 0\n"
        ),
    ));
    out.push(f(
        "yielding",
        format!(
            "# Each tick: braking, steering out to the side and back straight, then waiting, then\n\
             # back into the traffic. Anything in its way and it stops where it is.\n\
             scoreboard players remove @s arnis.yt 1\n\
             execute if score @s arnis.yt matches ..0 run return run function arnis:cars/police/rejoin\n\
             execute if score @s arnis.yl matches -1 run return run tag @s add arnis.car.still\n\
             execute store result score #c arnis.car run data get entity @s data.c\n\
             scoreboard players operation #c arnis.car -= #w_yield_brake arnis.car\n\
             scoreboard players set #keep arnis.car 1\n\
             execute if score @s arnis.yl >= #w_yield_half arnis.car if score @s arnis.yo matches ..0 run scoreboard players set #keep arnis.car 0\n\
             execute if score #keep arnis.car matches 1 run scoreboard players operation #c arnis.car > #w_yield_min arnis.car\n\
             execute if score #c arnis.car matches ..0 run return run function arnis:cars/police/yield_stop\n\
             execute store result entity @s data.c int 1 run scoreboard players get #c arnis.car\n\
             # Out until half way over, then back: the wheel's angle, in hundredths of a degree.\n\
             scoreboard players operation #ta arnis.car = #w_yield_rate arnis.car\n\
             execute if score @s arnis.yl >= #w_yield_half arnis.car run scoreboard players operation #ta arnis.car *= #neg1 arnis.car\n\
             scoreboard players operation #na arnis.car = @s arnis.yo\n\
             scoreboard players operation #na arnis.car += #ta arnis.car\n\
             scoreboard players operation #na arnis.car < #w_yield_angle arnis.car\n\
             scoreboard players operation #na arnis.car > #zero arnis.car\n\
             scoreboard players operation #ta arnis.car = #na arnis.car\n\
             scoreboard players operation #ta arnis.car -= @s arnis.yo\n\
             scoreboard players operation @s arnis.yo = #na arnis.car\n\
             # Its way this tick in thousandths of a block, and how far over that takes it.\n\
             scoreboard players operation #f arnis.car = #c arnis.car\n\
             scoreboard players operation #f arnis.car /= #2 arnis\n\
             scoreboard players operation #lat arnis.car = #f arnis.car\n\
             scoreboard players operation #lat arnis.car *= @s arnis.yo\n\
             scoreboard players operation #lat arnis.car /= #5730 arnis.car\n\
             scoreboard players operation @s arnis.yl += #lat arnis.car\n\
             scoreboard players set #tlo arnis.car -500\n\
             scoreboard players set #thi arnis.car 500\n\
             execute store result score #y arnis.car run data get entity @s Pos[1] 1000\n\
             scoreboard players operation #y0 arnis.car = #y arnis.car\n\
             scoreboard players operation #y0 arnis.car /= #1000 arnis\n\
             scoreboard players operation #y0 arnis.car *= #1000 arnis\n\
             tag @s add arnis.car.me\n\
             execute if score @s arnis.ys matches 1 rotated as @s rotated ~ 0 positioned ^{corner} ^ ^{ahead} run function arnis:cars/police/room\n\
             execute if score @s arnis.ys matches -1 rotated as @s rotated ~ 0 positioned ^-{corner} ^ ^{ahead} run function arnis:cars/police/room\n\
             tag @s remove arnis.car.me\n\
             execute if score #room arnis.car matches 0 run return run function arnis:cars/police/yield_stop\n\
             execute store result storage arnis:police y.f double 0.001 run scoreboard players get #f arnis.car\n\
             execute if score @s arnis.ys matches 1 store result storage arnis:police y.a float -0.01 run scoreboard players get #ta arnis.car\n\
             execute if score @s arnis.ys matches -1 store result storage arnis:police y.a float 0.01 run scoreboard players get #ta arnis.car\n\
             scoreboard players operation #id arnis.car = @s arnis.car\n\
             function arnis:cars/police/shift with storage arnis:police y\n\
             tag @s remove arnis.car.still\n",
            corner = 0.8 * setup.size,
            ahead = 3.0 * setup.size,
        ),
    ));
    out.push(f(
        "yield_stop",
        "# Stopped at the side, or short of it with something in the way: it waits there.\n\
         scoreboard players set #c arnis.car 0\n\
         execute store result entity @s data.c int 1 run scoreboard players get #c arnis.car\n\
         scoreboard players set @s arnis.yl -1\n\
         tag @s add arnis.car.still\n",
    ));
    out.push(f(
        "shift",
        "# Along its heading, turning as it goes, with its parts.\n\
         execute as @e[type=!marker,tag=arnis.car.part,tag=!arnis.car.seat,distance=..1.1] if score @s arnis.car = #id arnis.car run tag @s add arnis.car.go\n\
         $execute rotated as @s rotated ~ 0 run tp @s ^ ^ ^$(f) ~$(a) ~\n\
         tp @e[tag=arnis.car.go,distance=..1.1] @s\n\
         execute at @s run tp @e[tag=arnis.car.go,tag=arnis.car.lift,distance=..0.1] ~ ~1 ~\n\
         execute at @s run tag @e[tag=arnis.car.go,distance=..1.1] remove arnis.car.go\n\
         execute if entity @s[tag=arnis.car.ridden] at @s run function arnis:cars/seat_move with entity @s data\n",
    ));
    out.push(f(
        "rejoin",
        "# Back into the traffic from where it stands; the points of its lane it drew level with\n\
         # or passed are behind it.\n\
         tag @s remove arnis.car.yield\n\
         scoreboard players reset @s arnis.yt\n\
         scoreboard players reset @s arnis.yo\n\
         scoreboard players reset @s arnis.ys\n\
         scoreboard players reset @s arnis.yl\n\
         scoreboard players set #pass_n arnis.car 8\n\
         execute if data entity @s data.x run function arnis:cars/police/passed with entity @s data\n",
    ));
    out.push(f(
        "passed",
        "scoreboard players set #past arnis.car 0\n\
         $execute if entity @s[x=$(x),y=$(y),z=$(z),distance=..6] run scoreboard players set #past arnis.car 1\n\
         $execute positioned $(x) $(y) $(z) rotated as @s rotated ~ 0 positioned ^ ^ ^1000 if entity @s[distance=..1000] run scoreboard players set #past arnis.car 1\n\
         execute if score #past arnis.car matches 0 run return 0\n\
         function arnis:cars/police/onto with entity @s data\n\
         scoreboard players remove #pass_n arnis.car 1\n\
         execute if score #pass_n arnis.car matches 1.. if data entity @s data.x run function arnis:cars/police/passed with entity @s data\n",
    ));
    out.push(f(
        "onto",
        "# The next point of its lane, or the next lane: as arriving does, but from where it\n\
         # stands at the side, which it drives back from.\n\
         data remove entity @s data.j\n\
         tag @s remove arnis.car.cross\n\
         execute store result score #i arnis.car run data get entity @s data.i\n\
         scoreboard players add #i arnis.car 1\n\
         $execute store result score #n arnis.car run data get storage arnis:cars seg[$(s)].p\n\
         execute if score #i arnis.car >= #n arnis.car run return run function arnis:cars/turn with entity @s data\n\
         execute store result entity @s data.i int 1 run scoreboard players get #i arnis.car\n\
         function arnis:cars/target with entity @s data\n",
    ));

    // Once a second: every player's standing with the police, and every police car's.
    out.push(f(
        "second",
        "scoreboard players set #psec arnis 0\n\
         execute as @a at @s run function arnis:cars/police/player\n\
         execute as @e[type=marker,tag=arnis.police] at @s run function arnis:cars/police/unit\n",
    ));
    out.push(f(
        "player",
        format!(
            "execute if score @s arnis.wcool matches 1.. run scoreboard players remove @s arnis.wcool 1\n\
             # Dying, or watching as a spectator, ends the chase.\n\
             execute if score @s arnis.deaths matches 1.. run function arnis:cars/police/clear\n\
             execute if entity @s[gamemode=spectator] if score @s arnis.heat matches 1.. run function arnis:cars/police/clear\n\
             execute unless score @s arnis.heat matches 1.. run return run function arnis:cars/police/calm\n\
             # The nearest police car with a clear view determines both pursuit and arrest.\n\
             scoreboard players set #pview arnis.car 0\n\
             execute at @e[type=marker,tag=arnis.police,distance=..{SEEN},sort=nearest,limit={UNITS_ALL}] run function arnis:cars/police/observe\n\
             execute if score #pview arnis.car matches 1.. run scoreboard players set @s arnis.lost 0\n\
             execute if score #pview arnis.car matches 0 run scoreboard players add @s arnis.lost 1\n\
             execute if score @s arnis.lost matches {LOST_AFTER}.. run scoreboard players remove @s arnis.heat {COOL_DOWN}\n\
             scoreboard players operation @s arnis.heat > #zero arnis.car\n\
             scoreboard players operation @s arnis.heat < #heat_max arnis.car\n\
             scoreboard players set #was arnis.car 0\n\
             scoreboard players operation #was arnis.car = @s arnis.wanted\n\
             function arnis:cars/police/stars\n\
             execute if score @s arnis.wanted > #was arnis.car run function arnis:cars/police/more\n\
             execute if score @s arnis.wanted matches 0 if score #was arnis.car matches 1.. run function arnis:cars/police/away\n\
             execute if score @s arnis.wanted matches 0 run return 0\n\
             function arnis:cars/police/foot\n\
             function arnis:cars/police/caught\n\
             execute if score @s arnis.wanted matches 1.. if dimension minecraft:overworld run function arnis:cars/police/reinforce\n\
             execute if score @s arnis.wanted matches 1.. if dimension minecraft:overworld run function arnis:cars/police/way\n\
             execute if score @s arnis.wanted matches 1.. unless entity @s[tag=arnis.driving] unless entity @s[tag=arnis.riding] run function arnis:cars/police/hud\n"
        ),
    ));
    // Keep the cheaper per-tick steering probes separate. Once a second, check a full
    // block at a time so a single wall between the car and player cannot be skipped.
    // 'at' keeps the player as @s, including in multiplayer.
    out.push(f(
        "observe",
        format!(
            "# A nearer unit already saw this player. 1 = in sight, 2 = in reach, 3 = close.\n\
             execute if score #pview arnis.car matches 1.. run return 0\n\
             scoreboard players set #prange arnis.car 1\n\
             execute if entity @s[distance=..{BUST_FAR}] run scoreboard players set #prange arnis.car 2\n\
             execute if entity @s[distance=..{BUST_CLOSE}] run scoreboard players set #prange arnis.car 3\n\
             scoreboard players set #psteps arnis.car {SEEN}\n\
             execute facing entity @s feet positioned ~ ~1 ~ run function arnis:cars/police/observe_step\n"
        ),
    ));
    out.push(f(
        "observe_step",
        "# Trace one block above both sets of feet. A blocked or exhausted ray sees nothing.\n\
         execute unless block ~ ~ ~ #arnis:car_pass run return 0\n\
         execute positioned ~ ~-1 ~ if entity @s[distance=..1] run return run scoreboard players operation #pview arnis.car = #prange arnis.car\n\
         scoreboard players remove #psteps arnis.car 1\n\
         execute if score #psteps arnis.car matches 1.. positioned ^ ^ ^1 run function arnis:cars/police/observe_step\n",
    ));
    let mut stars = String::from("scoreboard players set @s arnis.wanted 0\n");
    for (k, heat) in STARS.iter().enumerate() {
        let _ = writeln!(
            stars,
            "execute if score @s arnis.heat matches {heat}.. run scoreboard players set @s arnis.wanted {}",
            k + 1
        );
    }
    out.push(f("stars", stars));
    out.push(f(
        "calm",
        "scoreboard players set @s arnis.wanted 0\n\
         scoreboard players set @s arnis.lost 0\n\
         scoreboard players set @s arnis.bust 0\n\
         execute if score @s arnis.pid matches 1.. run function arnis:cars/police/way_drop\n",
    ));
    out.push(f(
        "clear",
        "scoreboard players set @s arnis.deaths 0\n\
         scoreboard players set @s arnis.heat 0\n\
         function arnis:cars/police/calm\n",
    ));
    out.push(f(
        "more",
        "# Allow time to respond once at the start of a chase, not for each replacement unit.\n\
         execute if score #was arnis.car matches 0 run scoreboard players set @s arnis.lost 0\n\
         playsound minecraft:block.note_block.bell player @s ~ ~ ~ 0.7 0.71\n\
         playsound minecraft:block.note_block.bell player @s ~ ~ ~ 0.7 0.53\n",
    ));
    out.push(f(
        "away",
        "scoreboard players set @s arnis.lost 0\n\
         scoreboard players set @s arnis.bust 0\n\
         title @s actionbar {\"text\":\"You lost the police\",\"color\":\"green\"}\n\
         playsound minecraft:block.note_block.chime player @s ~ ~ ~ 0.8 1.2\n",
    ));
    out.push(f(
        "caught",
        format!(
            "# Standing still by a police car, on foot or in a car: twice as quick close up.\n\
             execute unless score #pview arnis.car matches 2.. run return run scoreboard players set @s arnis.bust 0\n\
             scoreboard players set #ms arnis.car 0\n\
             execute if entity @s[tag=arnis.driving] run function arnis:cars/police/my_speed\n\
             execute if score #ms arnis.car > #w_bust arnis.car run return run scoreboard players set @s arnis.bust 0\n\
             execute unless entity @s[tag=arnis.driving] if score #foot arnis.car > #w_bust_foot arnis.car run return run scoreboard players set @s arnis.bust 0\n\
             scoreboard players add @s arnis.bust 1\n\
             execute if score #pview arnis.car matches 3 run scoreboard players add @s arnis.bust 1\n\
             execute if score @s arnis.bust matches {BUST_POINTS}.. run return run function arnis:cars/police/busted\n\
             playsound minecraft:block.note_block.bass player @s ~ ~ ~ 0.9 0.6\n"
        ),
    ));
    out.push(f(
        "foot",
        "# How far the player went this second, squared, in tenths of a block: someone running\n\
         # away on foot is not standing still.\n\
         execute store result score #fx arnis.car run data get entity @s Pos[0] 10\n\
         execute store result score #fz arnis.car run data get entity @s Pos[2] 10\n\
         scoreboard players operation #dx arnis.car = #fx arnis.car\n\
         scoreboard players operation #dx arnis.car -= @s arnis.fx\n\
         scoreboard players operation #dz arnis.car = #fz arnis.car\n\
         scoreboard players operation #dz arnis.car -= @s arnis.fz\n\
         scoreboard players operation @s arnis.fx = #fx arnis.car\n\
         scoreboard players operation @s arnis.fz = #fz arnis.car\n\
         execute if score #dx arnis.car matches 3000.. run scoreboard players set #dx arnis.car 3000\n\
         execute if score #dx arnis.car matches ..-3000 run scoreboard players set #dx arnis.car -3000\n\
         execute if score #dz arnis.car matches 3000.. run scoreboard players set #dz arnis.car 3000\n\
         execute if score #dz arnis.car matches ..-3000 run scoreboard players set #dz arnis.car -3000\n\
         scoreboard players operation #dx arnis.car *= #dx arnis.car\n\
         scoreboard players operation #dz arnis.car *= #dz arnis.car\n\
         scoreboard players operation #dx arnis.car += #dz arnis.car\n\
         scoreboard players operation #foot arnis.car = #dx arnis.car\n",
    ));
    out.push(f(
        "my_speed",
        "scoreboard players operation #id arnis.car = @s arnis.car\n\
         execute as @e[type=marker,tag=arnis.car.driven,tag=!arnis.police,distance=..14] if score @s arnis.car = #id arnis.car run scoreboard players operation #ms arnis.car = @s arnis.wv\n\
         execute if score #ms arnis.car matches ..-1 run scoreboard players operation #ms arnis.car *= #neg1 arnis.car\n",
    ));
    out.push(f(
        "busted",
        format!(
            "# Caught: the car is taken, and the player is brought away.\n\
             # Race cars cannot respawn. Dismounting lets the driving loop park them normally.\n\
             title @s actionbar \"\"\n\
             title @s times 5 50 15\n\
             title @s title {{\"text\":\"BUSTED\",\"color\":\"red\",\"bold\":true}}\n\
             playsound minecraft:block.iron_door.close player @s ~ ~ ~ 1 0.8\n\
             effect give @s minecraft:blindness 2 0 true\n\
             scoreboard players operation #id arnis.car = @s arnis.car\n\
             ride @s dismount\n\
             execute if entity @s[tag=arnis.driving] as @e[type=marker,tag=arnis.car.driven,tag=!arnis.police,tag=!arnis.car.race,distance=..14] if score @s arnis.car = #id arnis.car at @s run function arnis:cars/despawn\n\
             tag @s remove arnis.driving\n\
             tag @s remove arnis.riding\n\
             scoreboard players reset @s arnis.car\n\
             function arnis:cars/police/clear\n\
             scoreboard players set @s arnis.wcool {GRACE}\n\
             function arnis:cars/police/refuge\n"
        ),
    ));
    out.push(f("refuge", refuge_function(&setup.refuges)));
    out.push(f(
        "brought",
        "$tp @s $(x) $(y) $(z)\n\
         $title @s subtitle {\"text\":\"$(said)\",\"color\":\"gray\"}\n",
    ));
    out.push(f(
        "reinforce",
        format!(
            "# One police car more than the stars, up to a few, from the roads around; one a second.\n\
             execute store result score #pc arnis.car if entity @e[type=marker,tag=arnis.police,distance=..{GIVE_UP}]\n\
             scoreboard players operation #pw arnis.car = @s arnis.wanted\n\
             scoreboard players add #pw arnis.car 1\n\
             scoreboard players operation #pw arnis.car < #p_units arnis.car\n\
             execute if score #pc arnis.car >= #pw arnis.car run return 0\n\
             execute store result score #pa arnis.car if entity @e[type=marker,tag=arnis.police]\n\
             execute if score #pa arnis.car matches {UNITS_ALL}.. run return 0\n\
             execute unless score #segs arnis.car matches 1.. run return 0\n\
             tag @s add arnis.pwant\n\
             execute store result score #wx arnis.car run data get entity @s Pos[0]\n\
             execute store result score #wz arnis.car run data get entity @s Pos[2]\n\
             execute store result score #px arnis.car run data get entity @s Pos[0]\n\
             execute store result score #pz arnis.car run data get entity @s Pos[2]\n\
             scoreboard players operation #px arnis.car /= #spot_cell arnis.car\n\
             scoreboard players operation #pz arnis.car /= #spot_cell arnis.car\n\
             scoreboard players set #psp arnis.car 0\n\
             scoreboard players set #tries arnis.car 32\n\
             function arnis:cars/police/spawn_try\n\
             tag @s remove arnis.pwant\n"
        ),
    ));
    out.push(f(
        "spawn_try",
        "execute store result score #cx arnis.car run random value -1..1\n\
         execute store result score #cz arnis.car run random value -1..1\n\
         scoreboard players operation #cx arnis.car += #px arnis.car\n\
         scoreboard players operation #cz arnis.car += #pz arnis.car\n\
         execute store result storage arnis:police sp.cx int 1 run scoreboard players get #cx arnis.car\n\
         execute store result storage arnis:police sp.cz int 1 run scoreboard players get #cz arnis.car\n\
         function arnis:cars/police/spawn_cell with storage arnis:police sp\n\
         scoreboard players remove #tries arnis.car 1\n\
         execute if score #psp arnis.car matches 0 if score #tries arnis.car matches 1.. run function arnis:cars/police/spawn_try\n",
    ));
    out.push(f(
        "spawn_cell",
        "$execute store result score #n arnis.car run data get storage arnis:cars grid.\"$(cx)_$(cz)\"\n\
         execute if score #n arnis.car matches ..0 run return 0\n\
         execute store result score #r arnis.car run random value 0..999999\n\
         scoreboard players operation #r arnis.car %= #n arnis.car\n\
         execute store result storage arnis:police sp.k int 1 run scoreboard players get #r arnis.car\n\
         function arnis:cars/police/spawn_spot with storage arnis:police sp\n",
    ));
    out.push(f(
        "spawn_spot",
        "$data modify storage arnis:police sp.s set from storage arnis:cars grid.\"$(cx)_$(cz)\"[$(k)][0]\n\
         $data modify storage arnis:police sp.a set from storage arnis:cars grid.\"$(cx)_$(cz)\"[$(k)][1]\n\
         execute store result score #i arnis.car run data get storage arnis:police sp.a\n\
         execute store result storage arnis:police sp.i int 1 run scoreboard players add #i arnis.car 1\n\
         function arnis:cars/police/spawn_lane with storage arnis:police sp\n",
    ));
    out.push(f(
        "spawn_lane",
        "# Where on the lane, and which way it runs on from there.\n\
         data remove storage arnis:police on\n\
         $data modify storage arnis:police here set from storage arnis:cars seg[$(s)].p[$(a)]\n\
         $data modify storage arnis:police on set from storage arnis:cars seg[$(s)].p[$(i)]\n\
         execute unless data storage arnis:police on.x run return 0\n\
         # Where the way by road to the player is known, a lane that leads there soon will do;\n\
         # else only one that runs towards them, so the car comes their way.\n\
         scoreboard players set #sok arnis.car 0\n\
         execute store result storage arnis:police sw.pid int 1 run scoreboard players get @s arnis.pid\n\
         data modify storage arnis:police sw.s set from storage arnis:police sp.s\n\
         function arnis:cars/police/spawn_way with storage arnis:police sw\n\
         execute store result score #hx arnis.car run data get storage arnis:police here.x\n\
         execute store result score #hz arnis.car run data get storage arnis:police here.z\n\
         execute store result score #dx arnis.car run data get storage arnis:police on.x\n\
         execute store result score #dz arnis.car run data get storage arnis:police on.z\n\
         scoreboard players operation #dx arnis.car -= #hx arnis.car\n\
         scoreboard players operation #dz arnis.car -= #hz arnis.car\n\
         scoreboard players operation #hx arnis.car *= #neg1 arnis.car\n\
         scoreboard players operation #hz arnis.car *= #neg1 arnis.car\n\
         scoreboard players operation #hx arnis.car += #wx arnis.car\n\
         scoreboard players operation #hz arnis.car += #wz arnis.car\n\
         scoreboard players operation #dx arnis.car *= #hx arnis.car\n\
         scoreboard players operation #dz arnis.car *= #hz arnis.car\n\
         scoreboard players operation #dx arnis.car += #dz arnis.car\n\
         execute if score #sok arnis.car matches 0 if score #dx arnis.car matches ..0 run return 0\n\
         data modify storage arnis:police sp.x set from storage arnis:police here.x\n\
         data modify storage arnis:police sp.y set from storage arnis:police here.y\n\
         data modify storage arnis:police sp.z set from storage arnis:police here.z\n\
         execute store result score #y arnis.car run data get storage arnis:police here.y 1000\n\
         execute store result storage arnis:police sp.y1 double 0.001 run scoreboard players add #y arnis.car 1000\n\
         data modify storage arnis:police sp.nx set from storage arnis:police on.x\n\
         data modify storage arnis:police sp.nz set from storage arnis:police on.z\n\
         function arnis:cars/police/spawn_at with storage arnis:police sp\n",
    ));
    out.push(f(
        "spawn_way",
        format!(
            "$execute unless data storage arnis:police fd.\"$(pid)\" run return 0\n\
             $execute store result score #rd arnis.car run data get storage arnis:police fd.\"$(pid)\"[$(s)]\n\
             execute if score #rd arnis.car >= #f_inf arnis.car run return 0\n\
             execute store result score #dx arnis.car run data get storage arnis:police here.x\n\
             execute store result score #dz arnis.car run data get storage arnis:police here.z\n\
             $execute store result score #jx arnis.car run data get storage arnis:cars seg[$(s)].p[0].x\n\
             $execute store result score #jz arnis.car run data get storage arnis:cars seg[$(s)].p[0].z\n\
             scoreboard players operation #dx arnis.car -= #jx arnis.car\n\
             scoreboard players operation #dz arnis.car -= #jz arnis.car\n\
             function arnis:cars/police/octo\n\
             scoreboard players operation #rd arnis.car -= #d arnis.car\n\
             execute if score #rd arnis.car matches ..{SPAWN_ROAD} run scoreboard players set #sok arnis.car 1\n"
        ),
    ));
    out.push(f(
        "spawn_at",
        format!(
            "$execute positioned $(x) $(y) $(z) unless loaded ~ ~ ~ run return 0\n\
             $execute positioned $(x) $(y) $(z) if entity @a[distance=..{SPAWN_HIDDEN}] run return 0\n\
             $execute positioned $(x) $(y) $(z) if entity @a[tag=arnis.pwant,distance=..{SPAWN_NEAR}] run return 0\n\
             $execute positioned $(x) $(y) $(z) unless entity @a[tag=arnis.pwant,distance=..{SPAWN_FAR}] run return 0\n\
             $execute positioned $(x) $(y) $(z) if entity @e[type=marker,tag=arnis.car,distance=..12] run return 0\n\
             $summon marker $(x) $(y) $(z) {{Tags:[\"arnis.car\",\"arnis.car.driven\",\"arnis.police\",\"arnis.police.new\"],data:{{s:$(s),i:$(i),c:0,w:0,q:0,b:0b,u:0d,f:0d,wg:{geometry}}}}}\n\
             $execute as @e[type=marker,tag=arnis.police.new] at @s facing $(nx) ~ $(nz) run tp @s ~ ~ ~ ~ 0\n\
             function arnis:cars/police/body with storage arnis:police sp\n\
             execute as @e[type=marker,tag=arnis.police.new] at @s run function arnis:cars/police/fit\n\
             scoreboard players set #psp arnis.car 1\n",
            geometry = setup.geometry,
        ),
    ));
    out.push(f("body", body(setup.size)));
    out.push(f(
        "fit",
        format!(
            "# Its parts take its number and its heading, and it sets off.\n\
             tag @s remove arnis.police.new\n\
             function arnis:cars/claim\n\
             scoreboard players operation #id arnis.car = @s arnis.car\n\
             execute as @e[type=!marker,tag=arnis.car.part,distance=..1.1] if score @s arnis.car = #id arnis.car run tag @s add arnis.car.go\n\
             tp @e[tag=arnis.car.go,distance=..1.1] @s\n\
             execute at @s run tp @e[tag=arnis.car.go,tag=arnis.car.lift,distance=..0.1] ~ ~1 ~\n\
             execute at @s run tag @e[tag=arnis.car.go,distance=..1.1] remove arnis.car.go\n\
             scoreboard players set @s arnis.wv {start}\n\
             scoreboard players set @s arnis.ws 0\n\
             scoreboard players set @s arnis.wy 0\n\
             scoreboard players set @s arnis.wh 0\n\
             scoreboard players set @s arnis.wt 0\n\
             scoreboard players set @s arnis.ps 0\n\
             scoreboard players set @s arnis.pr 0\n\
             scoreboard players set @s arnis.pn 0\n\
             scoreboard players set @s arnis.ph 0\n\
             scoreboard players set @s arnis.pb 0\n\
             scoreboard players set @s arnis.pq 0\n\
             scoreboard players set @s arnis.pg 0\n\
             scoreboard players set @s arnis.pi 0\n",
            start = sp(NEW_UNIT_MPS),
        ),
    ));
    out.push(f(
        "unit",
        format!(
            "# A police car leaves where nobody sees it go: when nobody wanted is near any more, after\n\
             # patrolling a while, or when it keeps running into things or getting no nearer. Turning\n\
             # round takes a while, which counts as neither.\n\
             execute if score @s arnis.pt matches 1.. run scoreboard players remove @s arnis.pt 1\n\
             execute unless entity @a[scores={{arnis.wanted=1..}},distance=..{GIVE_UP}] run scoreboard players add @s arnis.pi 1\n\
             execute if score @s arnis.pi matches {PATROL_SECONDS}.. unless entity @a[distance=..{SPAWN_HIDDEN}] run return run function arnis:cars/despawn\n\
             execute if score @s arnis.pi matches 3.. unless entity @a[distance=..{SPAWN_FAR}] run return run function arnis:cars/despawn\n\
             execute if score @s arnis.pn matches {GIVE_UP_STUCK}.. unless entity @a[distance=..{SPAWN_HIDDEN}] run return run function arnis:cars/despawn\n\
             execute if entity @a[scores={{arnis.wanted=1..}},distance=..{GIVE_UP}] run function arnis:cars/police/progress\n\
             execute if score @s arnis.pt matches 1.. run scoreboard players set @s arnis.pg 0\n\
             execute if score @s arnis.pg matches {NO_PROGRESS_SECONDS}.. unless entity @a[distance=..{SPAWN_HIDDEN}] run return run function arnis:cars/despawn\n\
             execute if entity @s[tag=arnis.police.astray] run function arnis:cars/police/relane\n\
             execute unless score @s arnis.pt matches 1.. if entity @a[scores={{arnis.wanted=1..}},distance=..{GIVE_UP}] run function arnis:cars/police/turn_check\n"
        ),
    ));

    out.push(f(
        "progress",
        format!(
            "# Whether it got nearer the nearest wanted player this second: a tenth nearer than it\n\
             # has been, or close by already.\n\
             execute store result score #ux arnis.car run data get entity @s Pos[0]\n\
             execute store result score #uz arnis.car run data get entity @s Pos[2]\n\
             scoreboard players operation #ux0 arnis.car = #ux arnis.car\n\
             scoreboard players operation #uz0 arnis.car = #uz arnis.car\n\
             execute as @a[scores={{arnis.wanted=1..}},distance=..{GIVE_UP},sort=nearest,limit=1] run function arnis:cars/police/where\n\
             scoreboard players operation #ux arnis.car -= #tx arnis.car\n\
             scoreboard players operation #uz arnis.car -= #tz arnis.car\n\
             scoreboard players operation #ux arnis.car *= #ux arnis.car\n\
             scoreboard players operation #uz arnis.car *= #uz arnis.car\n\
             scoreboard players operation #ux arnis.car += #uz arnis.car\n\
             scoreboard players operation #uz arnis.car = #ux arnis.car\n\
             scoreboard players operation #uz arnis.car *= #10 arnis.car\n\
             scoreboard players operation #best arnis.car = @s arnis.pq\n\
             scoreboard players operation #best arnis.car *= #9 arnis.car\n\
             scoreboard players add @s arnis.pg 1\n\
             execute unless score @s arnis.pq matches 1.. run scoreboard players set @s arnis.pg 0\n\
             execute unless score @s arnis.pq matches 1.. run return run scoreboard players operation @s arnis.pq = #ux arnis.car\n\
             execute if score #uz arnis.car < #best arnis.car run scoreboard players set @s arnis.pg 0\n\
             execute if score #uz arnis.car < #best arnis.car run scoreboard players operation @s arnis.pq = #ux arnis.car\n\
             execute if score #ux arnis.car matches ..{close} run scoreboard players set @s arnis.pg 0\n\
             # Or nearer by road, as on the way round a block.\n\
             execute if data entity @s data.s run function arnis:cars/police/progress_road\n",
            close = HUNT * HUNT,
        ),
    ));
    out.push(f(
        "progress_road",
        format!(
            "execute store result storage arnis:police pr.pid int 1 run scoreboard players get @a[scores={{arnis.wanted=1..}},distance=..{GIVE_UP},sort=nearest,limit=1] arnis.pid\n\
             data modify storage arnis:police pr.s set from entity @s data.s\n\
             scoreboard players set #rd arnis.car {NO_WAY}\n\
             function arnis:cars/police/progress_way with storage arnis:police pr\n\
             execute if score #rd arnis.car matches {NO_WAY}.. run return run scoreboard players reset @s arnis.pw\n\
             execute unless score @s arnis.pw matches 1.. run return run scoreboard players operation @s arnis.pw = #rd arnis.car\n\
             scoreboard players operation #rb arnis.car = @s arnis.pw\n\
             scoreboard players remove #rb arnis.car {gain}\n\
             execute if score #rd arnis.car < #rb arnis.car run scoreboard players set @s arnis.pg 0\n\
             scoreboard players operation @s arnis.pw < #rd arnis.car\n",
            gain = WAY_STEP,
        ),
    ));
    out.push(f(
        "progress_way",
        "# The way left by road: the lane's, less the stretch of it behind the car.\n\
         $execute unless data storage arnis:police fd.\"$(pid)\" run return 0\n\
         $execute store result score #rd arnis.car run data get storage arnis:police fd.\"$(pid)\"[$(s)]\n\
         execute if score #rd arnis.car >= #f_inf arnis.car run return 0\n\
         $execute store result score #dx arnis.car run data get storage arnis:cars seg[$(s)].p[0].x\n\
         $execute store result score #dz arnis.car run data get storage arnis:cars seg[$(s)].p[0].z\n\
         scoreboard players operation #dx arnis.car -= #ux0 arnis.car\n\
         scoreboard players operation #dz arnis.car -= #uz0 arnis.car\n\
         function arnis:cars/police/octo\n\
         scoreboard players operation #rd arnis.car -= #d arnis.car\n\
         scoreboard players operation #rd arnis.car > #zero arnis.car\n\
         scoreboard players add #rd arnis.car 1\n",
    ));
    out.push(f(
        "where",
        "execute store result score #tx arnis.car run data get entity @s Pos[0]\n\
         execute store result score #tz arnis.car run data get entity @s Pos[2]\n",
    ));
    out.push(f(
        "brush",
        format!(
            "# Run as a car that drove through someone walking: a near miss, at speed, once a while.\n\
             execute if score #av arnis.car < #w_miss arnis.car run return 0\n\
             execute as @a[tag=arnis.at_wheel] unless score @s arnis.pm matches 1.. unless score @s arnis.wcool matches 1.. run scoreboard players add @s arnis.heat {HEAT_NEAR_MISS}\n\
             scoreboard players set @a[tag=arnis.at_wheel] arnis.pm {NEAR_MISS_TICKS}\n"
        ),
    ));

    // Offences, as the driving reports them.
    out.push(f(
        "stolen",
        format!(
            "# Run as a player taking the wheel of a car from the traffic.\n\
             execute unless score @s arnis.wcool matches 1.. run scoreboard players add @s arnis.heat {HEAT_STEAL}\n"
        ),
    ));
    out.push(f(
        "bump",
        format!(
            "# Run as a car that ran into something. A police car ramming a driven car slows it down;\n\
             # a driver hitting cars at speed, or stopping short of people, is reported.\n\
             execute if entity @s[tag=arnis.police] if score #av arnis.car >= #w_knock arnis.car as @e[type=marker,tag=arnis.car.bumped,tag=arnis.car.driven,tag=!arnis.police] run function arnis:cars/police/rammed\n\
             execute if entity @s[tag=arnis.police] run return 0\n\
             scoreboard players set #heat arnis.car 0\n\
             execute if score #hit arnis.car matches 2 if score #av arnis.car >= #w_miss arnis.car run scoreboard players set #heat arnis.car {HEAT_NEAR_MISS}\n\
             execute if score #hit arnis.car matches 1 if score #av arnis.car >= #w_knock arnis.car if entity @e[tag=arnis.car.bumped] run scoreboard players set #heat arnis.car {HEAT_CRASH}\n\
             execute if score #hit arnis.car matches 1 if score #av arnis.car >= #w_knock arnis.car if entity @e[tag=arnis.car.bumped,tag=arnis.police] run scoreboard players set #heat arnis.car {HEAT_RAM_POLICE}\n\
             execute if score #heat arnis.car matches 1.. as @a[tag=arnis.at_wheel] unless score @s arnis.wcool matches 1.. run scoreboard players operation @s arnis.heat += #heat arnis.car\n"
        ),
    ));
    out.push(f(
        "rammed",
        "scoreboard players operation @s arnis.wv *= #6 arnis.car\n\
         scoreboard players operation @s arnis.wv /= #10 arnis.car\n",
    ));
    out.push(f("speedo", speedo()));
    out.push(f("hud", hud(None)));
    out.push(f("hud_reverse", hud(Some(true))));
    out
}

/// The chase for the Bedrock script: the same rules, in blocks and ticks, the police car's
/// size as `bedrock_kind` gives it, and where caught players are brought.
pub fn bedrock_rules(
    scale: f64,
    kind: serde_json::Value,
    refuges: &[([f64; 3], Refuge)],
    roads: &Roads,
) -> serde_json::Value {
    let s = scale.clamp(0.05, 3.0);
    let v = |mps: f64| mps * s / 20.0;
    let said = |which: &Refuge| match which {
        Refuge::Station => "Brought to the police station",
        Refuge::TownHall => "Brought to the town hall",
        Refuge::Spawn => "Back at spawn",
    };
    serde_json::json!({
        "kind": kind,
        "heat": {
            "steal": HEAT_STEAL,
            "crash": HEAT_CRASH,
            "ram": HEAT_RAM_POLICE,
            "near_miss": HEAT_NEAR_MISS,
            "max": HEAT_MAX,
            "stars": STARS,
            "speeding": SPEEDING_KMH,
            "lost_after": LOST_AFTER,
            "cool_down": COOL_DOWN,
            "grace": GRACE,
        },
        "near_miss": v(NEAR_MISS_MPS),
        "seen": SEEN,
        "units": UNITS,
        "units_all": UNITS_ALL,
        "spawn": [SPAWN_NEAR, SPAWN_FAR, SPAWN_HIDDEN],
        "give_up": GIVE_UP,
        "hunt": HUNT,
        "speeds": {
            "top": v(TOP_MPS),
            "bend": v(BEND_MPS),
            "corner": v(CORNER_MPS),
            "close": v(CLOSE_MPS),
            "near": v(NEAR_MPS),
            "creep": v(CREEP_MPS),
            "patrol": v(PATROL_MPS),
            "start": v(NEW_UNIT_MPS),
        },
        "look": [LOOK_BLOCKS, LOOK_PER_MPS * 20.0 / s],
        "wheel_rate": f64::from(WHEEL_RATE) / 100.0,
        "speed_band": v(SPEED_BAND_MPS),
        "bust": [BUST_CLOSE, BUST_FAR, BUST_POINTS],
        "bust_speed": v(BUST_MPS),
        "pull_over": {
            "far": PULL_OVER,
            "ticks": PULL_OVER_TICKS,
            "min": v(PULL_OVER_MPS),
            "brake": v(PULL_OVER_BRAKE) / 20.0,
            "angle": PULL_OVER_ANGLE,
            "rate": PULL_OVER_RATE,
            "ahead": 3.0,
        },
        "arrived": ARRIVED,
        "hold": HOLD_AFTER_STUCK,
        "roads_after_stuck": ROADS_AFTER_STUCK,
        "brake": v(POLICE_BRAKE_MPS2) / 20.0,
        "way": {
            "reach": WAY_REACH,
            "seconds": WAY_SECONDS,
            "moved": WAY_MOVED,
            "spawn_road": SPAWN_ROAD,
            "turn": TURN_ROUND,
            "turn_seconds": TURN_ROUND_SECONDS,
            "len": crate::bedrock_addon::list(&roads.len),
            "rev": crate::bedrock_addon::list(roads.rev_numbers()),
            "pre": crate::bedrock_addon::list(roads.pre.iter().flat_map(|pre| {
                std::iter::once(pre.len()).chain(pre.iter().copied())
            })),
        },
        "stuck": [STUCK_TICKS, BACK_OUT_TICKS, GIVE_UP_STUCK, BLOCKED_TICKS],
        "patrol_seconds": PATROL_SECONDS,
        "no_progress": NO_PROGRESS_SECONDS,
        "near_miss_ticks": NEAR_MISS_TICKS,
        "siren_ticks": SIREN_TICKS,
        "refuges": refuges
            .iter()
            .map(|([x, y, z], which)| serde_json::json!([x, y, z, said(which)]))
            .collect::<Vec<_>>(),
    })
}

/// The function that brings a caught player to the nearest refuge, if there is one: the
/// refuges by how far they are, in rings, the first within each ring further out.
fn refuge_function(refuges: &[([f64; 3], Refuge)]) -> String {
    let mut out = String::new();
    if refuges.is_empty() {
        out.push_str(
            "# Nowhere to bring the player: they are let go where they were caught.\n\
             title @s subtitle {\"text\":\"Pursuit ended\",\"color\":\"gray\"}\n",
        );
        return out;
    }
    for ring in [64, 128, 256, 512, 1024, 2048, 4096, 30_000_000] {
        for ([x, y, z], which) in refuges {
            let said = match which {
                Refuge::Station => "Brought to the police station",
                Refuge::TownHall => "Brought to the town hall",
                Refuge::Spawn => "Back at spawn",
            };
            let _ = writeln!(
                out,
                "execute positioned {x:.2} {y:.2} {z:.2} if entity @s[distance=..{ring}] run return run function arnis:cars/police/brought {{x:{x:.2},y:{y:.2},z:{z:.2},said:\"{said}\"}}"
            );
        }
    }
    out
}

/// The text of the stars, `n` lit, then the speed while driving (reversing or not), then a
/// warning while a police car is about to catch the player.
fn stars_json(n: usize, driving: Option<bool>, stop: bool) -> String {
    let mut parts = vec![
        format!(
            "{{\"text\":\"{}\",\"color\":\"gold\"}}",
            "\u{2605}".repeat(n)
        ),
        format!(
            "{{\"text\":\"{}\",\"color\":\"dark_gray\"}}",
            "\u{2605}".repeat(5 - n)
        ),
    ];
    if let Some(reverse) = driving {
        parts.push("{\"text\":\"   \"}".to_string());
        if reverse {
            parts.push("{\"text\":\"R  \",\"color\":\"gold\"}".to_string());
        }
        parts.push(
            "{\"score\":{\"name\":\"#kmh\",\"objective\":\"arnis.car\"},\"color\":\"white\"}"
                .to_string(),
        );
        parts.push("{\"text\":\" km/h\",\"color\":\"gray\"}".to_string());
    }
    if stop {
        parts.push("{\"text\":\"   Stop, police!\",\"color\":\"red\"}".to_string());
    }
    format!("[{}]", parts.join(","))
}

/// The stars on screen, run as the player: `driving` with the speed too.
fn hud(driving: Option<bool>) -> String {
    let mut out = String::new();
    for stop in [true, false] {
        for n in 1..=5 {
            let _ = writeln!(
                out,
                "execute if score @s arnis.wanted matches {n}{} run return run title @s actionbar {}",
                if stop {
                    " if score @s arnis.bust matches 1.."
                } else {
                    ""
                },
                stars_json(n, driving, stop)
            );
        }
    }
    out
}

/// The speedometer while the chase is on, run as the driver with the speed in #kmh: speeding
/// counts unless the police lost sight of them, and any stars come before the speed.
fn speedo() -> String {
    let mut out = format!(
        "execute if score @s arnis.pm matches 1.. run scoreboard players remove @s arnis.pm 4\n\
         scoreboard players set #seen arnis.car 1\n\
         execute if score @s arnis.lost matches {LOST_AFTER}.. run scoreboard players set #seen arnis.car 0\n"
    );
    for (kmh, heat) in SPEEDING_KMH {
        let _ = writeln!(
            out,
            "execute if score #seen arnis.car matches 1 if score #kmh arnis.car matches {kmh}.. unless score @s arnis.wcool matches 1.. run scoreboard players add @s arnis.heat {heat}"
        );
    }
    out.push_str(
        "execute unless score @s arnis.wanted matches 1.. if score #v arnis.car matches 0.. run return run title @s actionbar [{\"score\":{\"name\":\"#kmh\",\"objective\":\"arnis.car\"},\"color\":\"white\"},{\"text\":\" km/h\",\"color\":\"gray\"}]\n\
         execute unless score @s arnis.wanted matches 1.. run return run title @s actionbar [{\"text\":\"R  \",\"color\":\"gold\"},{\"score\":{\"name\":\"#kmh\",\"objective\":\"arnis.car\"},\"color\":\"white\"},{\"text\":\" km/h\",\"color\":\"gray\"}]\n\
         execute if score #v arnis.car matches ..-1 run return run function arnis:cars/police/hud_reverse\n",
    );
    out.push_str(&hud(Some(false)));
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::{HashMap, HashSet};

    fn files(refuges: Vec<([f64; 3], Refuge)>) -> HashMap<String, String> {
        pack_files(&Setup {
            size: 1.0,
            scale: 1.0,
            geometry: "{l:2.350d,w:0.900d,a:1.410d,b:2820,t:1016}".to_string(),
            refuges,
            roads: Roads {
                len: vec![10, 20, 30],
                pre: vec![vec![], vec![0], vec![0, 1]],
                rev: vec![None, Some(2), Some(1)],
            },
        })
        .into_iter()
        .collect()
    }

    #[test]
    fn no_selector_is_followed_by_braces() {
        // `@s{...}` does not parse; a selector filters by NBT with [nbt=...].
        for (path, text) in files(vec![([10.5, 64.0, 20.5], Refuge::Station)]) {
            for line in text.lines() {
                for sel in ["@s{", "@e{", "@a{", "@p{"] {
                    assert!(!line.contains(sel), "{path}: {line}");
                }
            }
        }
    }

    #[test]
    fn every_function_the_chase_calls_is_in_it_and_macros_have_variables() {
        let files = files(vec![([10.5, 64.0, 20.5], Refuge::Station)]);
        let names: HashSet<String> = files
            .keys()
            .map(|p| {
                p.trim_start_matches("data/arnis/function/")
                    .trim_end_matches(".mcfunction")
                    .to_string()
            })
            .collect();
        // What the base pack and the driving provide.
        let elsewhere = [
            "cars/claim",
            "cars/despawn",
            "cars/arrive",
            "cars/turn",
            "cars/target",
            "cars/seat_move",
            "cars/wheel/column",
        ];
        for (path, text) in &files {
            for line in text.lines() {
                assert!(
                    !line.starts_with('$') || line.contains("$("),
                    "{path}: a macro line without a variable fails to load: {line}"
                );
                for call in line.split("function arnis:").skip(1) {
                    let name = call.split([' ', '\n']).next().unwrap();
                    assert!(
                        names.contains(name) || elsewhere.contains(&name),
                        "{path} calls {name}, which is nowhere"
                    );
                }
            }
        }
    }

    #[test]
    fn the_stars_come_with_the_heat_and_go_out_of_sight() {
        let files = files(Vec::new());
        let stars = &files["data/arnis/function/cars/police/stars.mcfunction"];
        for (k, heat) in STARS.iter().enumerate() {
            assert!(stars.contains(&format!(
                "matches {heat}.. run scoreboard players set @s arnis.wanted {}",
                k + 1
            )));
        }
        const {
            // Stealing a car alone is a star, and five stars are as far as it goes.
            assert!(HEAT_STEAL >= STARS[0] && HEAT_MAX >= STARS[4]);
            // Out of sight, even five stars are gone within two minutes.
            assert!(LOST_AFTER + HEAT_MAX / COOL_DOWN < 120);
        }
        // A police car outruns a car a player drives, a little.
        assert!((27.0..35.0).contains(&TOP_MPS));
    }

    #[test]
    fn observed_range_is_bounded_and_only_a_visible_car_can_arrest() {
        let files = files(Vec::new());
        let file =
            |name: &str| &files[&format!("data/arnis/function/cars/police/{name}.mcfunction")];
        assert!(file("player").contains(&format!(
            "at @e[type=marker,tag=arnis.police,distance=..{SEEN},sort=nearest,limit={UNITS_ALL}] run function arnis:cars/police/observe"
        )));
        assert!(file("observe").contains(&format!("#psteps arnis.car {SEEN}")));
        let step = file("observe_step");
        assert!(
            step.find("unless block ~ ~ ~ #arnis:car_pass").unwrap()
                < step.find("#pview arnis.car = #prange").unwrap()
        );
        assert!(step.contains("remove #psteps arnis.car 1"));
        assert!(step.contains("if score #psteps arnis.car matches 1.. positioned ^ ^ ^1"));
        assert!(file("caught").contains("unless score #pview arnis.car matches 2.."));
        assert!(file("caught").contains("if score #pview arnis.car matches 3"));
        assert!(!file("spawn_at").contains("arnis.lost"));
        let busted = file("busted");
        assert!(busted.contains("ride @s dismount"));
        assert!(busted.contains("title @s actionbar \"\""));
        assert!(busted
            .lines()
            .find(|l| l.contains("cars/despawn"))
            .unwrap()
            .contains("tag=!arnis.car.race"));
    }

    #[test]
    fn the_pursuit_speed_band_scales_with_the_world() {
        for scale in [0.05, 0.1, 1.0, 3.0] {
            let rules = bedrock_rules(scale, serde_json::Value::Null, &[], &Roads::default());
            let band = rules["speed_band"].as_f64().unwrap();
            assert!(band > 0.0 && band < rules["speeds"]["creep"].as_f64().unwrap());
            assert_eq!(
                (band * 10_000.0).round() as i32,
                speed(SPEED_BAND_MPS, scale)
            );
        }
    }

    #[test]
    fn a_caught_player_goes_to_the_nearest_refuge_or_stays_without_one() {
        let none = files(Vec::new());
        let text = &none["data/arnis/function/cars/police/refuge.mcfunction"];
        assert!(!text.contains("brought"));
        let two = files(vec![
            ([0.5, 70.0, 0.5], Refuge::Station),
            ([900.5, 64.0, 0.5], Refuge::Station),
        ]);
        let text = &two["data/arnis/function/cars/police/refuge.mcfunction"];
        let first: Vec<&str> = text.lines().take(2).collect();
        assert!(first[0].contains("distance=..64]") && first[0].contains("x:0.50"));
        assert!(first[1].contains("distance=..64]") && first[1].contains("x:900.50"));
        assert!(text
            .lines()
            .last()
            .unwrap()
            .contains("distance=..30000000]"));
    }

    #[test]
    fn traffic_pulls_over_past_its_own_marker_and_rejoins_with_its_parts() {
        let files = files(Vec::new());
        let file =
            |name: &str| &files[&format!("data/arnis/function/cars/police/{name}.mcfunction")];
        // The car is marked as itself while it looks for room beside it.
        let pull = file("pull_over");
        let (tag, look, untag) = (
            pull.find("tag @s add arnis.car.me").unwrap(),
            pull.find("pull_side").unwrap(),
            pull.find("tag @s remove arnis.car.me").unwrap(),
        );
        assert!(tag < look && look < untag);
        assert!(file("room").contains("tag=arnis.car,tag=!arnis.car.me,distance=..2.5"));
        // Back into the traffic, the marker stays with its displays: no teleport onto the lane.
        assert!(!file("passed").contains("cars/arrive") && !file("onto").contains("tp @s"));
        // Someone running away on foot is not standing still.
        let caught = file("caught");
        assert!(caught.contains("#foot arnis.car > #w_bust_foot"));
        assert!(file("load").contains("#w_bust_foot arnis.car 225"));
    }

    #[test]
    fn stations_come_first_then_town_halls_then_the_spawn() {
        let road = |x: f64, z: f64| (x.abs() < 1000.0).then_some([x, 64.0, z]);
        let map = [
            (5.0, 5.0, Refuge::TownHall),
            (100.0, 0.0, Refuge::Station),
            (5000.0, 0.0, Refuge::Station),
        ];
        let picked = pick_refuges(&map, Some((0.0, 0.0)), road);
        assert_eq!(picked, vec![([100.0, 64.0, 0.0], Refuge::Station)]);
        let picked = pick_refuges(&map[..1], Some((0.0, 0.0)), road);
        assert_eq!(picked, vec![([5.0, 64.0, 5.0], Refuge::TownHall)]);
        let picked = pick_refuges(&[], Some((7.0, 3.0)), road);
        assert_eq!(picked, vec![([7.0, 64.0, 3.0], Refuge::Spawn)]);
        assert!(pick_refuges(&[], None, road).is_empty());
    }

    #[test]
    fn the_car_and_its_light_bar_are_drawn_and_the_siren_is_mono_vorbis() {
        let looks = looks();
        assert_eq!(looks.len(), 4);
        assert_eq!(looks[0].colours[0], SILVER);
        assert_eq!(looks[0].colours[2], BLUE);
        // An Ogg stream of Vorbis in one channel: the game only places mono sounds in the world.
        assert_eq!(&SIREN[..4], b"OggS");
        let vorbis = SIREN.windows(7).position(|w| w == b"\x01vorbis").unwrap();
        assert_eq!(SIREN[vorbis + 11], 1, "channels");
        let body = body(1.0);
        assert_eq!(body.matches("summon item_display").count(), 3);
        assert!(body.contains("arnis:vehicle/car_police_std"));
        assert!(body.contains("arnis:vehicle/police_bar_off_std"));
        assert!(body.contains("arnis:vehicle/car_police_brake"));
    }
}
