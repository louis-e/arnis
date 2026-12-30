//! Cars that drive the mapped streets, run by the extras data pack. Lanes, the turns at
//! each junction, speed limits and the stop lines at signals are worked out here and
//! written into the pack as storage; each car is a marker that holds its place on that
//! network, carried along with the block displays that draw it. The tags, the storage
//! layout and the car data are the contract with
//! `assets/minecraft/datapack_extras/data/arnis/function/cars`.
//!
//! Speeds are in thousandths of a block per step, a step being the two ticks between
//! moves, so 1000 is 36 km/h on a 1:1 world.

pub(crate) mod parking;
use parking::Parking;

use crate::bedrock_addon::{self, Body, Fleet};
use crate::clipping::is_invented_node_id;
use crate::coordinate_system::cartesian::{XZBBox, XZPoint};
use crate::datapack::macro_coord;
use crate::element_processing::highways::{
    highway_block_range, highway_default_lanes, highway_lane_range,
};
use crate::element_processing::level_crossings::{CrossingPlan, STOP_GROUP};
use crate::element_processing::road_markings::{
    is_roundabout, oneway_sign, RoadMarkingIndex, StopLine,
};
use crate::element_processing::traffic_lights::{
    group_of, is_signal, is_vehicular, signal_upstream, Junctions, SignalIndex, UPSTREAM_M,
};
use crate::osm_parser::{ProcessedElement, ProcessedNode, ProcessedWay};
use crate::vehicle_models::{self, Look, LIFT};
use crate::world_editor::WorldEditor;
use fastnbt::Value;
use fnv::{FnvHashMap, FnvHashSet};
use serde_json::json;
use std::collections::{BTreeMap, HashMap};
use std::fmt::Write;

/// Longest stretch between two waypoints; shorter where the ground bends.
const MAX_SPAN: f64 = 24.0;
/// The cars placed in a world, spread over all of its lanes. Only those near a player move,
/// so the cap is about what the world files hold, not what a tick costs.
const MAX_CARS: usize = 1500;
/// Most cars the roads around one player are filled up to, which is what a tick costs.
const MAX_NEAR: usize = 120;
/// Side of the map cells the spots new cars start from are stored by, in blocks.
const SPOT_CELL: f64 = 64.0;
/// Lanes the pack stores per command.
const LANES_PER_LINE: usize = 256;
/// Spot cells the pack stores per command.
const SPOT_CELLS_PER_LINE: usize = 256;
/// How far back from a mid-road signal the front of a car stops, where no line is painted.
const STOP_BACK: f64 = 0.5;
/// How far short of a painted stop line the front of a car stops: half the line's own row
/// and a little room.
const LINE_GAP: f64 = 1.0;
/// Furthest a signal's stop line is painted ahead of it, back from the junction behind its
/// crossings, in metres.
const LINE_REACH: f64 = 40.0;
/// Speed across a junction, and over the last stretch of a lane into one.
const JUNCTION_KMH: f64 = 25.0;
const LANE_END_KMH: f64 = 32.0;
const LANE_END_REACH: f64 = 10.0;
/// Room for the vehicle ahead to clear the shared lane at a fork, in metres.
const MERGE_GAP: f64 = 8.0;
/// Turning round at a dead end.
const U_TURN_KMH: f64 = 12.0;
/// Tightest circle a car turns round on at a dead end, in metres. Where the lanes lie
/// closer than that it swings out first, so it never spins on the spot.
const U_TURN_RADIUS_M: f64 = 3.0;
/// Dead ends shorter than this, in metres, are stubs past a junction or the mouth of a
/// driveway: no one turns into one only to turn round while there is anywhere else to go.
const STUB_M: f64 = 25.0;
/// Roads cut off from the rest that add up to less than this, in metres, carry no cars.
const SCRAP_M: f64 = 100.0;
/// A lane ending this close to the edge of the area runs off it, onto roads outside.
const EDGE_REACH: f64 = 3.0;
/// Most a car turns in all onto a lane's entry point and on along the lane, beyond which
/// it would be turning round on the spot.
const ENTRY_TURN_DEG: f64 = 135.0;
/// A turn past this into a lane's only way on is driven along a curve.
const SHARP_DEG: f64 = 100.0;
/// Lanes shorter than this, in blocks, are crossed as part of their junction.
const SHORT_LANE: f64 = 3.0;
/// Furthest a lane's entry point lies across a junction, in blocks, as for a left turn
/// over a boulevard: beyond it the car is back in a queue.
const CROSSING_REACH: f64 = 40.0;
/// And across a level crossing, from the stop before it to clear of the tracks beyond:
/// further than any junction where the tracks are many, cross askew or the scale is large.
const LEVEL_CROSSING_REACH: f64 = 120.0;
/// Drivers keep a little under the limit.
const LIMIT_SHARE: f64 = 0.92;
/// 2.5 m/s², a calm start from the lights.
const ACCEL_MPS2: f64 = 2.5;
/// Where a driver looks for the car ahead, in metres at 1:1: how far ahead, how far round
/// that spot, and how close it then is (3 stop a couple of metres behind it, 2 and 1 ease
/// off). The Java pack and the Bedrock script both drive by these and the rules below.
const LOOK: [(f64, f64, u8); 4] = [(3.0, 1.7, 3), (6.0, 1.7, 3), (10.0, 2.0, 2), (14.5, 2.5, 1)];
/// How much further than a car's a bus or truck reaches ahead of and behind its middle.
const LONG_EXTRA: f64 = 2.7;
/// Traffic checks its lane at the front bumper and at the axles when the
/// surface is gone. As with queues, cars and buses have different reaches.
const TRAFFIC_LENGTHS: [f64; 2] = [Kind::Sedan.size_m().0, Kind::Bus.size_m().0];
/// Right in front of a car, closer than the look ahead starts: how far ahead and how far
/// round. The car's own middle is outside it.
const CLOSE_AHEAD: (f64, f64) = (0.7, 0.65);
/// The same for a bus or truck, from there on to where its longer look ahead starts.
const LONG_CLOSE_AHEAD: (f64, f64) = (2.7, 1.4);
/// Into a junction only with room to wait past it: this much, in metres, between the car and
/// the junction behind it, and between it and the queue ahead.
const GATE_SPARE: f64 = 0.5;
/// Cars whose middles are this close stand on one spot, and the newer one waits, unless the
/// older one is right behind it and so waits itself.
const STACKED: f64 = 1.2;
/// Cars heading within this many degrees of one are in its lane or turning into it.
const SAME_WAY_DEG: f64 = 67.5;
/// Inside a junction, a car this close to one's own heading, ahead where look stops for it,
/// is on the same way through: one to queue behind, not a conflict to pass after a while.
const SAME_PATH_DEG: f64 = 30.0;
/// Slices of a turn a car's own heading is taken in for that, so the range is within half a
/// slice of its own heading.
const PATH_SLICES: usize = 16;
/// Where crossing traffic right in front is looked for: how far ahead and how far round.
const CROSSING_AT: (f64, f64) = (3.0, 1.7);
/// How far over the block a player rides on their eyes are, at any scale.
const RIDER_EYE_OVER_SEAT: f64 = 1.02;
/// From a car's middle to its side, in blocks.
const CAR_HALF_WIDTH: f64 = 0.9;
/// The narrowest a lane is laid out, in blocks: cars side by side must not touch.
const MIN_LANE_WIDTH: i32 = 3;
/// The most lanes laid out each way.
const MAX_LANES: usize = 4;
/// The closest to the middle of a road a lane comes where buildings crowd it.
const NARROW_LANE_OFFSET: f64 = 0.5;
/// The closest a lane of a two-way road comes to the middle: oncoming cars still pass.
const ONCOMING_OFFSET: f64 = 1.0;
/// A player this close to either of two spots ahead stops the car: the spots, and how close.
const PLAYER_AT: (f64, f64, f64) = (3.0, 6.0, 2.0);
/// How far round those spots a walker stops the car: about the lane, not the pavement.
const WALKER_AT: f64 = 1.2;
/// Steps a car gives way at a junction before it goes anyway, and up to 31 more by its number.
const GIVE_WAY_STEPS: i32 = 30;
/// A driver's pace, in thousandths of the lane speed, both ends included.
const PACE: (i32, i32) = (880, 1120);
/// How often each kind of car turns up.
const KINDS: [(Kind, u32); 9] = [
    (Kind::Sedan, 30),
    (Kind::Hatchback, 20),
    (Kind::Suv, 16),
    (Kind::Estate, 10),
    (Kind::City, 6),
    (Kind::Van, 8),
    (Kind::Pickup, 4),
    (Kind::Truck, 3),
    (Kind::Bus, 3),
];

/// Thousandths of a block per two-tick step at `kmh` on a world of `scale` blocks per metre.
fn step_speed(kmh: f64, scale: f64) -> i32 {
    (kmh / 3.6 * 0.1 * scale * 1000.0).round() as i32
}

/// The posted limit, or what roads of the class usually allow.
fn limit_kmh(highway: &str, tags: &HashMap<String, String>) -> f64 {
    // Junk like `inf` or `-5 mph` falls back to the class rather than overflow the speeds.
    let posted = tags
        .get("maxspeed")
        .and_then(|m| parse_maxspeed(m))
        .filter(|k| (1.0..=300.0).contains(k));
    posted.unwrap_or(match highway {
        "motorway" => 110.0,
        "trunk" => 80.0,
        "motorway_link" | "trunk_link" => 60.0,
        "primary" | "secondary" | "tertiary" => 50.0,
        "primary_link" | "secondary_link" | "tertiary_link" | "unclassified" | "road" => 40.0,
        "residential" => 30.0,
        "service" => 20.0,
        "living_street" => 10.0,
        _ => 30.0,
    })
}

/// `maxspeed` in km/h: a number, a number in mph, or an implicit limit like `DE:urban`.
fn parse_maxspeed(raw: &str) -> Option<f64> {
    let v = raw.trim().to_ascii_lowercase();
    if let Some(mph) = v.strip_suffix("mph") {
        return mph.trim().parse::<f64>().ok().map(|m| m * 1.609);
    }
    if let Ok(kmh) = v.parse::<f64>() {
        return (kmh > 0.0).then_some(kmh);
    }
    let zone: String = v.chars().filter(|c| c.is_ascii_digit()).collect();
    if v.contains("zone") && !zone.is_empty() {
        return zone.parse::<f64>().ok();
    }
    match v.rsplit(':').next()? {
        "walk" | "living_street" => Some(10.0),
        "urban" => Some(50.0),
        "rural" => Some(90.0),
        "trunk" => Some(100.0),
        "motorway" => Some(120.0),
        // An unlimited autobahn: what the fast lane does.
        "none" => Some(130.0),
        _ => None,
    }
}

/// Cars per metre of lane in daytime traffic: flow over speed, so a main road at
/// 1200 vehicles an hour and 30 km/h holds 40 per kilometre and direction, and a side
/// street at 200 an hour and 20 km/h 10.
fn density(highway: &str) -> f64 {
    match highway {
        // One simulated lane, kept about two seconds apart at speed.
        "motorway" | "trunk" | "motorway_link" | "trunk_link" => 1.0 / 40.0,
        "primary" | "secondary" | "primary_link" | "secondary_link" => 1.0 / 25.0,
        "tertiary" | "tertiary_link" => 1.0 / 40.0,
        "unclassified" | "road" => 1.0 / 80.0,
        "residential" => 1.0 / 100.0,
        "service" => 1.0 / 250.0,
        _ => 1.0 / 300.0,
    }
}

pub(crate) fn drivable(tags: &HashMap<String, String>) -> bool {
    let get = |k: &str| tags.get(k).map(String::as_str);
    let Some(highway) = get("highway") else {
        return false;
    };
    // Underground and stacked roads are not where the ground says they are.
    let bridge = matches!(get("bridge"), Some(v) if v != "no");
    let off_grade = matches!(get("tunnel"), Some(v) if v != "no")
        || get("layer")
            .and_then(|l| l.parse::<i32>().ok())
            .is_some_and(|l| l != 0 && !bridge);
    let closed = |k: &str| matches!(get(k), Some("no" | "private"));
    is_vehicular(highway)
        && highway != "busway"
        && !off_grade
        && get("area") != Some("yes")
        && get("indoor") != Some("yes")
        && !closed("access")
        && !closed("vehicle")
        && !closed("motor_vehicle")
        && !closed("motorcar")
        && !matches!(get("service"), Some("parking_aisle" | "driveway"))
}

fn unit(dx: f64, dz: f64) -> Option<(f64, f64)> {
    let len = dx.hypot(dz);
    (len > 1e-9).then_some((dx / len, dz / len))
}

/// A polyline measured along its length.
struct Path {
    points: Vec<(f64, f64)>,
    /// Distance along the path at each point.
    at: Vec<f64>,
}

impl Path {
    fn new(points: Vec<(f64, f64)>) -> Self {
        let mut at = vec![0.0];
        for w in points.windows(2) {
            let last = *at.last().unwrap();
            at.push(last + (w[1].0 - w[0].0).hypot(w[1].1 - w[0].1));
        }
        Self { points, at }
    }

    fn length(&self) -> f64 {
        *self.at.last().unwrap_or(&0.0)
    }

    fn point_at(&self, s: f64) -> (f64, f64) {
        let s = s.clamp(0.0, self.length());
        let k = self
            .at
            .partition_point(|&a| a < s)
            .clamp(1, self.points.len() - 1);
        let (a, b) = (self.points[k - 1], self.points[k]);
        let span = self.at[k] - self.at[k - 1];
        let t = if span > 0.0 {
            (s - self.at[k - 1]) / span
        } else {
            0.0
        };
        (a.0 + (b.0 - a.0) * t, a.1 + (b.1 - a.1) * t)
    }

    /// The distance along the path nearest to `p`, how far off to its right `p` is, and how
    /// far off at all.
    fn project(&self, p: (f64, f64)) -> Option<(f64, f64, f64)> {
        let mut best: Option<(f64, f64, f64)> = None;
        for (k, w) in self.points.windows(2).enumerate() {
            let (a, b) = (w[0], w[1]);
            let len = (b.0 - a.0).hypot(b.1 - a.1);
            if len <= 1e-9 {
                continue;
            }
            let (ux, uz) = ((b.0 - a.0) / len, (b.1 - a.1) / len);
            let t = ((p.0 - a.0) * ux + (p.1 - a.1) * uz).clamp(0.0, len);
            let (qx, qz) = (a.0 + ux * t, a.1 + uz * t);
            let off = (p.0 - qx).hypot(p.1 - qz);
            if best.is_none_or(|(_, _, o)| off < o) {
                // Right of the way along, as Minecraft's x east and z south have it.
                let right = (p.0 - qx) * -uz + (p.1 - qz) * ux;
                best = Some((self.at[k] + t, right, off));
            }
        }
        // Off either end, `p` is beside some other stretch of road.
        best.filter(|&(s, _, _)| s > 0.0 && s < self.length())
    }

    /// Where along the path the painted stop line for a signal at `node` lies: the nearest
    /// one short of it, past `from` where the lane starts, across this lane, its middle at
    /// most `off` aside.
    fn painted_line(
        &self,
        lines: &[StopLine],
        (from, node): (f64, f64),
        reach: f64,
        off: f64,
    ) -> Option<f64> {
        // Only lines near the signal are worth measuring along the whole path.
        let (nx, nz) = self.point_at(node);
        lines
            .iter()
            .filter(|line| {
                (line.x as f64 + 0.5 - nx).hypot(line.z as f64 + 0.5 - nz) <= reach + off + 1.0
            })
            .filter_map(|line| {
                let (cx, cz) = (line.x as f64 + 0.5, line.z as f64 + 0.5);
                let (s, right, aside) = self.project((cx, cz))?;
                if aside > off || !((node - reach).max(from)..=node + 1.0).contains(&s) {
                    return None;
                }
                // Across this lane: the line's way runs along it here.
                let (ax, az) = self.point_at(s - 0.5);
                let (bx, bz) = self.point_at(s + 0.5);
                let along = unit(bx - ax, bz - az)?;
                let (dx, dz) = (line.dir.0 as f64, line.dir.1 as f64);
                if (along.0 * dx + along.1 * dz).abs() < 0.7 {
                    return None;
                }
                // On this lane's half of the road: the line's middle is right of the lane
                // when the lane is on its left, and the way's right is the lane's way's right
                // when they run alike.
                let lane_side = if along.0 * dx + along.1 * dz > 0.0 {
                    -right.signum()
                } else {
                    right.signum()
                };
                (line.side == 0 || lane_side == f64::from(line.side)).then_some(s)
            })
            .max_by(|a, b| a.total_cmp(b))
    }

    /// How far the path turns at point `k`, in degrees.
    fn bend(&self, k: usize) -> f64 {
        if k == 0 || k + 1 >= self.points.len() {
            return 0.0;
        }
        let (p, q, r) = (self.points[k - 1], self.points[k], self.points[k + 1]);
        match (unit(q.0 - p.0, q.1 - p.1), unit(r.0 - q.0, r.1 - q.1)) {
            (Some(a), Some(b)) => (a.0 * b.0 + a.1 * b.1).clamp(-1.0, 1.0).acos().to_degrees(),
            _ => 0.0,
        }
    }
}

/// Shortest step between nodes that gives a lane its heading, in blocks.
const MIN_LEG: f64 = 2.0;

fn leg_is_clear(a: (f64, f64), b: (f64, f64), blocked: &impl Fn(i32, i32) -> bool) -> bool {
    let steps = (b.0 - a.0).hypot(b.1 - a.1).ceil().max(1.0) as usize;
    (0..=steps).all(|i| {
        let t = i as f64 / steps as f64;
        !blocked(
            (a.0 + (b.0 - a.0) * t).floor() as i32,
            (a.1 + (b.1 - a.1) * t).floor() as i32,
        )
    })
}

/// The line a car follows: `offset` from the middle, or nearer to it where a building
/// stands on the road, as it does in narrow old streets. A lane with others beside it moves
/// in only so far that cars side by side still pass.
fn fitted_lane_line(
    nodes: &[&ProcessedNode],
    offset: f64,
    floor: f64,
    drives_on_left: bool,
    built: &impl Fn(i32, i32) -> bool,
) -> Vec<(f64, f64)> {
    if offset.abs() <= floor {
        return lane_line(nodes, offset, drives_on_left);
    }
    let sign = offset.signum();
    let mut offsets = vec![offset.abs()];
    while offsets[offsets.len() - 1] > floor {
        offsets.push((offsets[offsets.len() - 1] - 0.5).max(floor));
    }
    let lines: Vec<_> = offsets
        .iter()
        .map(|&o| lane_line(nodes, sign * o, drives_on_left))
        .collect();
    let edges: Vec<_> = offsets
        .iter()
        .map(|&o| lane_line(nodes, sign * (o + CAR_HALF_WIDTH), drives_on_left))
        .collect();
    (0..nodes.len())
        .map(|k| {
            let legs = k.saturating_sub(1)..(k + 1).min(nodes.len() - 1);
            let fit = edges
                .iter()
                .position(|edge| {
                    legs.clone()
                        .all(|j| leg_is_clear(edge[j], edge[j + 1], built))
                })
                .unwrap_or(offsets.len() - 1);
            lines[fit][k]
        })
        .collect()
}

/// The lane's centre line: the node path pushed `offset` to the driving side.
pub(crate) fn lane_line(
    nodes: &[&ProcessedNode],
    offset: f64,
    drives_on_left: bool,
) -> Vec<(f64, f64)> {
    let centre: Vec<(f64, f64)> = nodes
        .iter()
        .map(|n| (n.x as f64 + 0.5, n.z as f64 + 0.5))
        .collect();
    let side = |(dx, dz): (f64, f64)| {
        if drives_on_left {
            (dz, -dx)
        } else {
            (-dz, dx)
        }
    };
    let dir = |a: (f64, f64), b: (f64, f64)| unit(b.0 - a.0, b.1 - a.1);
    // Nodes a block or so apart only give the heading rounding to whole blocks made up, so
    // each node takes its headings from the nearest node at least that far either way.
    let far = |a: (f64, f64), b: (f64, f64)| (b.0 - a.0).hypot(b.1 - a.1) >= MIN_LEG;
    (0..centre.len())
        .map(|k| {
            let into = (0..k)
                .rev()
                .find(|&j| far(centre[j], centre[k]))
                .and_then(|j| dir(centre[j], centre[k]));
            let out = (k + 1..centre.len())
                .find(|&j| far(centre[k], centre[j]))
                .and_then(|j| dir(centre[k], centre[j]));
            let near = || {
                (k > 0)
                    .then(|| dir(centre[k - 1], centre[k]))
                    .flatten()
                    .or_else(|| {
                        (k + 1 < centre.len())
                            .then(|| dir(centre[k], centre[k + 1]))
                            .flatten()
                    })
            };
            let d = match (into, out) {
                (Some(a), Some(b)) => unit(a.0 + b.0, a.1 + b.1).unwrap_or(b),
                (Some(a), None) => a,
                (None, Some(b)) => b,
                (None, None) => near().unwrap_or((1.0, 0.0)),
            };
            let (sx, sz) = side(d);
            (centre[k].0 + sx * offset, centre[k].1 + sz * offset)
        })
        .collect()
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Waypoint {
    x: f64,
    y: f64,
    z: f64,
    /// Signal group whose green this stop line waits for: 1 east-west, 2 north-south.
    stop: Option<u8>,
    /// Which cars the stop holds.
    holds: Holds,
    /// Speed cap while driving towards this point, for a bend or a junction.
    cap: Option<i32>,
}

/// Which cars a stop holds. A stop line has a point for cars and one further back for
/// buses and trucks, each where the longest of them stands with its front at the line, as a
/// car stops with its middle on the point.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Holds {
    All,
    Cars,
    Long,
}

impl Holds {
    /// From a car's middle to its front, in metres at 1:1, for the longest the point holds.
    fn reach(self) -> f64 {
        KINDS
            .iter()
            .filter(|(kind, _)| self.holds(kind.is_long()))
            .map(|(kind, _)| kind.size_m().0 / 2.0)
            .fold(0.0, f64::max)
    }

    fn from_long(long: bool) -> Holds {
        if long {
            Holds::Long
        } else {
            Holds::Cars
        }
    }

    fn holds(self, long: bool) -> bool {
        match self {
            Holds::All => true,
            Holds::Cars => !long,
            Holds::Long => long,
        }
    }

    /// How the pack tells them apart: `k:1b` cars only, `k:2b` buses and trucks only.
    fn code(self) -> Option<i8> {
        match self {
            Holds::All => None,
            Holds::Cars => Some(1),
            Holds::Long => Some(2),
        }
    }

    fn field(self) -> String {
        self.code().map_or(String::new(), |k| format!(",k:{k}b"))
    }

    /// Two stops on one spot hold whoever either does.
    fn and(self, other: Holds) -> Holds {
        if self == other {
            self
        } else {
            Holds::All
        }
    }
}

/// A stop's signal group and who it holds.
type Stop = Option<(u8, Holds)>;

/// A lane a car may turn into from the end of another.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Turn {
    lane: usize,
    /// The first of its points ahead of the car.
    entry: usize,
    /// Across a junction, where a car close ahead is crossing traffic rather than a queue.
    crossing: bool,
}

struct Segment {
    way: u64,
    points: Vec<Waypoint>,
    /// Distance along the lane at each point.
    arcs: Vec<f64>,
    next: Vec<Turn>,
    /// Ends at a junction rather than where the road just goes on or stops.
    into_junction: bool,
    /// Two parallel lanes feed the same single lane here.
    merge_entry: bool,
    /// The level crossing it ends at, whose closing its last stop points wait out.
    crossing: Option<u32>,
    /// A dead end, where the lane bends round into the way back.
    turns_back: bool,
    /// A dead end too short to drive into, which no car starts on either.
    stub: bool,
    /// The lane back the other way along the same road, where it has one.
    reverse: Option<usize>,
    /// Cruising speed at the limit.
    speed: i32,
    density: f64,
}

impl Segment {
    /// Whether cars start on the lane, placed or respawned: one they can drive on from.
    fn carries_cars(&self) -> bool {
        self.points.len() >= 2 && !self.next.is_empty() && !self.stub
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Sedan,
    Hatchback,
    Estate,
    Suv,
    /// A small city car.
    City,
    Van,
    Pickup,
    Truck,
    Bus,
    Formula,
    Gt,
}

struct Car {
    segment: usize,
    /// The waypoint the car is heading for.
    target: usize,
    pos: (f64, f64, f64),
    kind: Kind,
    colour: &'static str,
    /// The driver's own pace, in thousandths of the lane speed.
    pace: i32,
}

/// What the police chase needs from the map: its police stations and town halls, and the
/// spawn, where a caught player is brought.
pub struct Chase {
    pub on_map: Vec<(f64, f64, super::police::Refuge)>,
    pub spawn: Option<(f64, f64)>,
}

/// How far from a refuge the road outside it may be, in blocks.
const REFUGE_ROAD: f64 = 80.0;

/// The drivable lanes of an area and the cars placed on them.
pub struct CarNetwork {
    segments: Vec<Segment>,
    parking: Parking,
    cars: Vec<Car>,
    /// Cars by the way their lane comes from, so each is placed when that way is built.
    by_way: FnvHashMap<u64, Vec<usize>>,
    /// Where new cars can join the traffic, as (lane, point) by map cell.
    spots: BTreeMap<(i32, i32), Vec<(usize, usize)>>,
    /// Blocks per metre the cars are built and spaced at.
    size: f64,
    scale: f64,
}

/// A stretch of one way between two junctions.
struct Piece<'a> {
    way: &'a ProcessedWay,
    nodes: &'a [ProcessedNode],
    /// Kerb to kerb.
    half: i32,
    /// The traffic lanes, inside any parking rows.
    lanes: i32,
    oneway: i8,
}

/// One lane of travel along a piece.
struct Lane<'a> {
    piece: usize,
    nodes: Vec<&'a ProcessedNode>,
    reverse: Option<usize>,
    two_way: bool,
    /// Against the way's own direction.
    backward: bool,
    /// From the way's middle, towards the driver's side.
    offset: f64,
    /// How many lanes go this way along the piece.
    count: usize,
}

/// One side of a pair of converging arms. The normal points away from
/// the other arm, independent of the driving side.
struct ForkApproach {
    other: usize,
    normal: (f64, f64),
}

fn fork_approaches(
    lanes: &[Lane],
    pieces: &[Piece],
    arms: &FnvHashMap<u64, Option<u64>>,
    crossing: impl Fn(u64, u64) -> bool,
) -> FnvHashMap<usize, ForkApproach> {
    let mut ends = FnvHashMap::<u64, Vec<usize>>::default();
    for (i, lane) in lanes.iter().enumerate() {
        let way = pieces[lane.piece].way.id;
        if lane.nodes.len() == 2 && arms.contains_key(&way) && !crossing(way, lane.nodes[1].id) {
            ends.entry(lane.nodes[1].id).or_default().push(i);
        }
    }
    let mut joins = FnvHashMap::default();
    for (id, pair) in ends {
        let &[a, b] = pair.as_slice() else { continue };
        let foot = |i: usize| arms[&pieces[lanes[i].piece].way.id];
        match (foot(a), foot(b)) {
            (Some(end), None) | (None, Some(end)) if end == id => (),
            _ => continue,
        }
        for (i, other) in [(a, b), (b, a)] {
            let p = lanes[i].nodes[0];
            let q = lanes[i].nodes[1];
            let r = lanes[other].nodes[0];
            let Some((nx, nz)) = unit((p.z - q.z) as f64, (q.x - p.x) as f64) else {
                continue;
            };
            let sign = (nx * (p.x - r.x) as f64 + nz * (p.z - r.z) as f64).signum();
            joins.insert(
                i,
                ForkApproach {
                    other,
                    normal: (nx * sign, nz * sign),
                },
            );
        }
    }
    joins
}

// When the next junction is close, link() can offer both arms the same
// turn across one another. Keep a shared side turn on its own side only.
// Never take away the only way forward or a turn unique to one approach.
fn separate_fork_turns(segments: &mut [Segment], i: usize, join: &ForkApproach) {
    if segments[i].next.len() < 2 {
        return;
    }
    let (nx, nz) = join.normal;
    let mut turns = std::mem::take(&mut segments[i].next);
    let allowed = |t: &Turn| {
        if !segments[join.other].next.iter().any(|o| o.lane == t.lane) {
            return true;
        }
        let points = &segments[t.lane].points;
        let Some((a, b)) = points.get(t.entry).zip(points.get(t.entry + 1)) else {
            return true;
        };
        unit(b.x - a.x, b.z - a.z)
            .is_none_or(|(dx, dz)| nx * dx + nz * dz >= -std::f64::consts::FRAC_1_SQRT_2)
    };
    if turns.iter().any(allowed) {
        turns.retain(allowed);
    }
    segments[i].next = turns;
}

/// How many lanes a way carries along it and against it, as far as its width has room.
fn lanes_each_way(way: &ProcessedWay, half: i32, oneway: i8) -> (usize, usize) {
    let tag = |k: &str| {
        way.tags
            .get(k)
            .and_then(|v| v.parse::<usize>().ok())
            .filter(|&n| n > 0)
    };
    let highway = way.tags.get("highway").map_or("", String::as_str);
    let total = tag("lanes").unwrap_or_else(|| {
        if is_roundabout(&way.tags) {
            1
        } else {
            highway_default_lanes(highway).max(1) as usize
        }
    });
    if oneway != 0 {
        let room = ((2 * half + 1) / MIN_LANE_WIDTH).max(1) as usize;
        let n = total.min(room).min(MAX_LANES);
        return if oneway > 0 { (n, 0) } else { (0, n) };
    }
    let room = (half / MIN_LANE_WIDTH).max(1) as usize;
    let fit = |n: usize| n.min(room).clamp(1, MAX_LANES);
    (
        fit(tag("lanes:forward").unwrap_or(total.div_ceil(2))),
        fit(tag("lanes:backward").unwrap_or(total / 2)),
    )
}

/// How far either way from a two-way road's middle stays clear of its cars, in blocks; None
/// on a one-way road, whose middle is a lane.
pub(crate) fn middle_clearance(way: &ProcessedWay, half: i32, scale: f64) -> Option<f64> {
    let highway = way.tags.get("highway").map_or("", String::as_str);
    if oneway_sign(highway, &way.tags) != 0 {
        return None;
    }
    // Lanes are laid out inside any parking rows, as the cars' pieces are.
    let half = highway_lane_range(highway, &way.tags, scale).min(half);
    let (forward, backward) = lanes_each_way(way, half, 0);
    let inner = |count: usize| lane_offset(half, count, 0, true);
    Some(inner(forward).min(inner(backward)) - CAR_HALF_WIDTH)
}

/// The nearest to the road's middle a lane moves in where a building stands on the road.
/// Cars side by side, or meeting on a two-way road, still pass each other.
fn lane_floor(half: i32, offset: f64, count: usize, two_way: bool) -> f64 {
    let beside = if count <= 1 {
        0.0
    } else if two_way {
        offset.abs() - f64::from(MIN_LANE_WIDTH) + 2.0 * CAR_HALF_WIDTH
    } else {
        // Clear of where the next lane in runs. The two either side of a one-way road's
        // middle both move towards it, so each keeps half a car's room from it.
        let spacing = f64::from(2 * half + 1) / count as f64;
        (offset.abs() - spacing + 2.0 * CAR_HALF_WIDTH).max(CAR_HALF_WIDTH)
    };
    let oncoming = if two_way { ONCOMING_OFFSET } else { 0.0 };
    beside.max(oncoming).max(NARROW_LANE_OFFSET)
}

/// How far from a road's middle the `k`th of `count` lanes one way along it runs, counted
/// from the middle of a two-way road or the far kerb of a one-way one.
fn lane_offset(half: i32, count: usize, k: usize, two_way: bool) -> f64 {
    let half = f64::from(half);
    let share = (k as f64 + 0.5) / count.max(1) as f64;
    if !two_way {
        let width = 2.0 * half + 1.0;
        -width / 2.0 + width * share
    } else if count <= 1 {
        ((half + 1.0) / 2.0).max(1.0)
    } else {
        0.5 + half * share
    }
}

/// Deterministic noise for picking colours, kinds and paces.
fn hash(a: u64, b: u64) -> u64 {
    let mut h = a.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ b.wrapping_mul(0xC2B2_AE3D_27D4_EB4F);
    h ^= h >> 29;
    h = h.wrapping_mul(0xBF58_476D_1CE4_E5B9);
    h ^ (h >> 32)
}

fn pick<T: Copy>(choices: &[(T, u32)], roll: u64) -> T {
    let total: u32 = choices.iter().map(|c| c.1).sum();
    let mut at = (roll % total as u64) as u32;
    for &(choice, weight) in choices {
        if at < weight {
            return choice;
        }
        at -= weight;
    }
    choices[0].0
}

/// Body colours, weighted roughly as they are on the road.
const CAR_COLOURS: [(&str, u32); 8] = [
    ("minecraft:white_concrete", 24),
    ("minecraft:black_concrete", 20),
    ("minecraft:gray_concrete", 17),
    ("minecraft:light_gray_concrete", 14),
    ("minecraft:blue_concrete", 9),
    ("minecraft:red_concrete", 8),
    ("minecraft:cyan_concrete", 4),
    ("minecraft:green_concrete", 4),
];
const VAN_COLOURS: [(&str, u32); 3] = [
    ("minecraft:white_concrete", 70),
    ("minecraft:light_gray_concrete", 20),
    ("minecraft:gray_concrete", 10),
];
const PICKUP_COLOURS: [(&str, u32); 5] = [
    ("minecraft:white_concrete", 30),
    ("minecraft:black_concrete", 25),
    ("minecraft:gray_concrete", 20),
    ("minecraft:red_concrete", 15),
    ("minecraft:blue_concrete", 10),
];
const TRUCK_COLOURS: [(&str, u32); 3] = [
    ("minecraft:white_concrete", 50),
    ("minecraft:blue_concrete", 25),
    ("minecraft:red_concrete", 25),
];
const BUS_COLOURS: [(&str, u32); 4] = [
    ("minecraft:white_concrete", 35),
    ("minecraft:red_concrete", 25),
    ("minecraft:blue_concrete", 20),
    ("minecraft:yellow_concrete", 20),
];

impl CarNetwork {
    /// `surface_y` is the height of a way's road surface block at a column.
    #[cfg(test)]
    pub fn build(
        elements: &[ProcessedElement],
        scale: f64,
        drives_on_left: bool,
        stop_at_signals: bool,
        world: &XZBBox,
        surface_y: impl Fn(&ProcessedWay, i32, i32) -> i32,
        built: impl Fn(i32, i32) -> bool,
    ) -> Self {
        Self::build_with_heads(
            elements,
            scale,
            drives_on_left,
            stop_at_signals,
            None,
            None,
            None,
            &FnvHashMap::default(),
            world,
            surface_y,
            built,
        )
    }

    /// As `build`, holding cars only at signals whose `heads` show them a light: where the
    /// heads were planned off the road or merged with another, there is nothing to stop for.
    /// Cars stop short of the stop lines `painted` lays down where it has one for a signal.
    /// At the level crossings of `crossings` the lanes break as at a junction: cars wait
    /// short of the booms while a crossing is closed, and cross only with room past it.
    #[allow(clippy::too_many_arguments)]
    pub fn build_with_heads(
        elements: &[ProcessedElement],
        scale: f64,
        drives_on_left: bool,
        stop_at_signals: bool,
        heads: Option<&SignalIndex>,
        painted: Option<&RoadMarkingIndex>,
        crossings: Option<&CrossingPlan>,
        fork_arms: &FnvHashMap<u64, Option<u64>>,
        world: &XZBBox,
        surface_y: impl Fn(&ProcessedWay, i32, i32) -> i32,
        built: impl Fn(i32, i32) -> bool,
    ) -> Self {
        let found: Vec<(&ProcessedWay, (i32, i8))> = elements
            .iter()
            .filter_map(|e| match e {
                ProcessedElement::Way(w) if w.nodes.len() >= 2 && drivable(&w.tags) => {
                    let highway = &w.tags["highway"];
                    Some((
                        w,
                        (
                            highway_block_range(highway, &w.tags, scale),
                            oneway_sign(highway, &w.tags),
                        ),
                    ))
                }
                _ => None,
            })
            .collect();
        // A drawn outline cuts the roads where they leave it, which cars treat as the edge.
        let found = crate::clipping::cut_ways_to_outline(found, world);
        let roads: Vec<(&ProcessedWay, i32, i8)> = found
            .iter()
            .map(|(w, (half, oneway))| (w.as_ref(), *half, *oneway))
            .collect();
        // Blocks per metre the cars are built at.
        let size = scale.clamp(0.4, 3.0);
        // Every stop line painted across the roads, found by where it lies: an approach split
        // into more than one way has its line on whichever the paint fell on.
        let lines: Vec<StopLine> = painted.map_or_else(Vec::new, |p| {
            let mut ids: Vec<u64> = roads.iter().map(|&(w, _, _)| w.id).collect();
            ids.sort_unstable();
            ids.dedup();
            ids.iter()
                .flat_map(|&id| p.stop_lines(id).to_vec())
                .collect()
        });
        let junctions = Junctions::build(roads.iter().map(|&(w, half, _)| (w, half)), scale);
        let arms = |id: u64| junctions.arms(id);
        let junction = |id: u64| junctions.is_junction(id);
        // Where a way's lanes break for a level crossing.
        let break_at = |way: u64, node: u64| crossings.and_then(|c| c.break_at(way, node));

        // How far from a node the widest lanes through it reach: parking rows left out, so
        // cars turn on the lanes' asphalt rather than across the corner past the rows.
        let mut lanes_reach: FnvHashMap<u64, i32> = FnvHashMap::default();
        for (way, half, _) in &roads {
            let lanes = highway_lane_range(&way.tags["highway"], &way.tags, scale).min(*half);
            for n in way.nodes.iter() {
                let reach = lanes_reach.entry(n.id).or_default();
                *reach = (*reach).max(lanes);
            }
        }
        let mut pieces: Vec<Piece> = Vec::new();
        for (way, half, oneway) in &roads {
            let lanes = highway_lane_range(&way.tags["highway"], &way.tags, scale).min(*half);
            let mut start = 0;
            for k in 1..way.nodes.len() {
                if k == way.nodes.len() - 1
                    || junction(way.nodes[k].id)
                    || break_at(way.id, way.nodes[k].id).is_some()
                {
                    pieces.push(Piece {
                        way,
                        nodes: &way.nodes[start..=k],
                        half: *half,
                        lanes,
                        oneway: *oneway,
                    });
                    start = k;
                }
            }
        }

        let mut lanes: Vec<Lane> = Vec::new();
        for (p, piece) in pieces.iter().enumerate() {
            let two_way = piece.oneway == 0;
            // At a tight one-way fork the two arms share the available
            // width. Keep cars on the centre of each arm, clear of the wall.
            let half = if fork_arms.contains_key(&piece.way.id) {
                0
            } else {
                piece.lanes
            };
            let (along, against) = lanes_each_way(piece.way, half, piece.oneway);
            let first = lanes.len();
            for (count, backward) in [(along, false), (against, true)] {
                let nodes: Vec<&ProcessedNode> = if backward {
                    piece.nodes.iter().rev().collect()
                } else {
                    piece.nodes.iter().collect()
                };
                for k in 0..count {
                    lanes.push(Lane {
                        piece: p,
                        nodes: nodes.clone(),
                        reverse: None,
                        two_way,
                        backward,
                        offset: lane_offset(piece.lanes, count, k, two_way),
                        count,
                    });
                }
            }
            // A dead end turns each lane round into its opposite number.
            if two_way {
                for k in 0..along {
                    lanes[first + k].reverse = Some(first + along + k.min(against - 1));
                }
                for k in 0..against {
                    lanes[first + along + k].reverse = Some(first + k.min(along - 1));
                }
            }
        }

        // Only a new two-to-one join leading into a narrow fork. Junctions
        // and level crossings have their own rules for entering a lane.
        let mut merges = FnvHashSet::default();
        let mut joins = FnvHashMap::default();
        if !fork_arms.is_empty() {
            joins = fork_approaches(&lanes, &pieces, fork_arms, |way, id| {
                break_at(way, id).is_some()
            });
            let entries: FnvHashSet<_> = lanes
                .iter()
                .filter(|lane| {
                    let way = pieces[lane.piece].way.id;
                    fork_arms.contains_key(&way) && break_at(way, lane.nodes[0].id).is_none()
                })
                .map(|lane| lane.nodes[0].id)
                .collect();
            for lane in &lanes {
                let id = lane.nodes[lane.nodes.len() - 1].id;
                if lane.count > 1
                    && !lane.two_way
                    && entries.contains(&id)
                    && !junction(id)
                    && break_at(pieces[lane.piece].way.id, id).is_none()
                {
                    merges.insert(id);
                }
            }
        }
        let upstream = (UPSTREAM_M * scale).max(6.0);
        let mut segments: Vec<Segment> = lanes
            .iter()
            .enumerate()
            .map(|(index, lane)| {
                let piece = &pieces[lane.piece];
                let highway = piece.way.tags["highway"].as_str();
                let speed = step_speed(limit_kmh(highway, &piece.way.tags) * LIMIT_SHARE, scale);
                let capped = |kmh: f64| {
                    let cap = step_speed(kmh, scale);
                    (cap < speed).then_some(cap)
                };
                let mut line = fitted_lane_line(
                    &lane.nodes,
                    lane.offset,
                    lane_floor(piece.lanes, lane.offset, lane.count, lane.two_way),
                    drives_on_left,
                    &built,
                );
                // The mapped centrelines meet at one point. Keep the lanes
                // half a lane width either side of the divider as they meet.
                if let Some(join) = joins.get(&index) {
                    let offset = (0.5 * MIN_LANE_WIDTH as f64 * size).min(piece.lanes as f64 * 0.5);
                    let shift = |p: (f64, f64), d: f64| (p.0 + d * join.normal.0, p.1 + d * join.normal.1);
                    let blocked = |x, z| !world.contains(&XZPoint::new(x, z)) || built(x, z);
                    let target = shift(line[1], offset);
                    if [0.0, CAR_HALF_WIDTH * size].into_iter().all(|d| {
                        leg_is_clear(shift(line[0], d), shift(target, d), &blocked)
                    }) {
                        line[1] = target;
                    }
                }
                let path = Path::new(line);
                let first = lane.nodes[0].id;
                let end = lane.nodes[lane.nodes.len() - 1];
                let last = end.id;
                // Where the area cuts a road off, cars drive out of it rather than turn.
                let edge = is_invented_node_id(last)
                    || end.x - world.min_x() < 3
                    || world.max_x() - end.x < 3
                    || end.z - world.min_z() < 3
                    || world.max_z() - end.z < 3;
                let turns_back = lane.reverse.is_some() && arms(last) <= 1 && !edge;
                let y_at = |s: f64| {
                    let (x, z) = path.point_at(s);
                    (surface_y(piece.way, x.floor() as i32, z.floor() as i32) + 1) as f64
                };
                // Lanes stop short of a junction's lanes, so turning cars cut across it.
                let trim = |id: u64| {
                    if junction(id) {
                        lanes_reach.get(&id).copied().unwrap_or(1) as f64 + 1.0
                    } else {
                        0.0
                    }
                };
                // A level crossing at either end: the lane begins clear of the tracks, and ends
                // where a car stands with its front at the line short of the boom.
                let forward = !lane.backward;
                let (leaves, meets) = (
                    break_at(piece.way.id, first),
                    break_at(piece.way.id, last),
                );
                let (mut from, mut to) = (trim(first), path.length() - trim(last));
                if let Some(b) = leaves {
                    from = from.max(b.exit(forward));
                }
                let merging = merges.contains(&last);
                let converge = 0.5 * MERGE_GAP * size;
                if merging {
                    // Leave room to converge, without cutting across a slope or
                    // making link() skip this approach as a short connector.
                    let wait = (to - converge).max(from + SHORT_LANE);
                    if wait < to && (y_at(wait) - y_at(to)).abs() <= 1.0 {
                        to = wait;
                    }
                }
                if let Some(b) = meets {
                    to = to.min(path.length() - b.stop(forward) - Holds::Cars.reach() * size);
                    // Where a junction lies close before the tracks the lane begins within
                    // it, rather than be too short for its two stops, or to count as a lane.
                    if leaves.is_none() {
                        let room = (Holds::Long.reach() - Holds::Cars.reach() + 1.0) * size;
                        from = from.min(to - room).max(0.0);
                    }
                }
                if to - from < 2.0 {
                    // Too short to stop short of both ends: a stub between them, so the lanes
                    // into and out of it still lead forwards.
                    let mid = ((from + to) / 2.0).clamp(0.0, path.length());
                    (from, to) = ((mid - 1.0).max(0.0), (mid + 1.0).min(path.length()));
                }

                // Keep the junction's stop line, but follow a steep fork ramp
                // to its foot. Turning from several steps up would carry the
                // car through the air over the lower road. Never extend across
                // a level crossing.
                let signal_end = to;
                if let Some(&Some(foot)) = fork_arms.get(&piece.way.id) {
                    if foot == first && leaves.is_none() && (y_at(0.0) - y_at(from)).abs() > 1.0 {
                        from = 0.0;
                    }
                    if foot == last && meets.is_none() && (y_at(path.length()) - y_at(to)).abs() > 1.0 {
                        to = path.length();
                    }
                }

                let slow_end = junction(last) || turns_back || meets.is_some() || merging;
                let merge_entry = merges.contains(&first) && fork_arms.contains_key(&piece.way.id);
                // (distance along, stop group, cap) for every point the lane must have.
                let mut marks: Vec<(f64, Stop, Option<i32>)> = vec![
                    (
                        from,
                        None,
                        if junction(first) || leaves.is_some() {
                            capped(JUNCTION_KMH)
                        } else {
                            None
                        },
                    ),
                    (
                        to,
                        None,
                        if slow_end {
                            capped(LANE_END_KMH)
                        } else {
                            None
                        },
                    ),
                ];
                if slow_end && to - from > LANE_END_REACH + 2.0 {
                    marks.push((to - LANE_END_REACH, None, None));
                }
                // On a steep approach the first point may be directly to the
                // side. Keep the next forward target within sight of both cars.
                if merge_entry && from + converge < to {
                    marks.push((from + converge, None, None));
                }
                if meets.is_some() {
                    // A car stands on the lane's end with its front at the line; a bus or a
                    // truck stops further back, its front there too.
                    let front = to + Holds::Cars.reach() * size;
                    for holds in [Holds::Cars, Holds::Long] {
                        let s = front - holds.reach() * size;
                        marks.push((s.clamp(from, to), Some((STOP_GROUP, holds)), None));
                    }
                }
                for k in 1..path.points.len().saturating_sub(1) {
                    let s = path.at[k];
                    if s > from && s < to {
                        let bend = path.bend(k);
                        // Slower the sharper the bend, down to walking pace on a hairpin.
                        let cap = (bend > 25.0)
                            .then(|| capped((70.0 - 0.6 * bend).max(12.0)))
                            .flatten();
                        marks.push((s, None, cap));
                    }
                }
                if stop_at_signals {
                    let along: Vec<ProcessedNode> =
                        lane.nodes.iter().map(|n| (*n).clone()).collect();
                    let forward_way = piece.nodes[0].id == first;
                    for (k, node) in lane.nodes.iter().enumerate().skip(1) {
                        if !is_signal(&node.tags) {
                            continue;
                        }
                        let held = match node
                            .tags
                            .get("traffic_signals:direction")
                            .map(String::as_str)
                        {
                            Some("forward") => forward_way,
                            Some("backward") => !forward_way,
                            _ => true,
                        };
                        if !held || signal_upstream(&along, k, -1, upstream) {
                            continue;
                        }
                        if lane.two_way && junctions.passed(&along, k, -1) {
                            continue;
                        }
                        let dir = unit(
                            node.x as f64 - lane.nodes[k - 1].x as f64,
                            node.z as f64 - lane.nodes[k - 1].z as f64,
                        )
                        .unwrap_or((1.0, 0.0));
                        // A driver stops only for a light they can see.
                        let at = (node.x as f64 + 0.5, node.z as f64 + 0.5);
                        if heads.is_some_and(|h| !h.shows(at, (-dir.0, -dir.1), scale)) {
                            continue;
                        }
                        let group = if group_of(dir) == 'a' { 1 } else { 2 };
                        // Where the front of a car stops, and so where its middle does: short
                        // of the line painted for the signal, else just short of the signal.
                        let painted = path.painted_line(
                            &lines,
                            (from, path.at[k]),
                            LINE_REACH * scale.max(0.5),
                            // The line's middle is on the centreline, this lane within the road.
                            piece.half as f64 + 1.0,
                        );
                        let front = if let Some(line) = painted {
                            line - LINE_GAP * scale.max(0.5)
                        } else if k == lane.nodes.len() - 1 {
                            signal_end
                        } else {
                            path.at[k] - STOP_BACK * scale.max(0.5)
                        };
                        for holds in [Holds::Cars, Holds::Long] {
                            let s = front - holds.reach() * size;
                            marks.push((s.clamp(from, to), Some((group, holds)), None));
                        }
                    }
                }
                marks.sort_by(|a, b| a.0.total_cmp(&b.0));
                // One point per spot, keeping the stop and the lowest cap any of its marks had.
                // Stops for two signal groups keep a point each, however close.
                let mut merged: Vec<(f64, Stop, Option<i32>)> = Vec::new();
                for (s, stop, cap) in marks {
                    let apart = matches!((merged.last().and_then(|l| l.1), stop), (Some((a, _)), Some((b, _))) if a != b);
                    match merged.last_mut() {
                        Some(last) if s - last.0 < 0.5 && !apart => {
                            last.1 = match (last.1, stop) {
                                (Some((g, a)), Some((_, b))) => Some((g, a.and(b))),
                                (a, b) => a.or(b),
                            };
                            last.2 = lower(last.2, cap);
                        }
                        _ => merged.push((s, stop, cap)),
                    }
                }

                let mut stations: Vec<(f64, Stop, Option<i32>)> = Vec::new();
                for &(s, stop, cap) in &merged {
                    if let Some(&(prev, _, _)) = stations.last() {
                        refine(prev, s, &y_at, 0, &mut stations);
                    }
                    stations.push((s, stop, cap));
                }

                let (points, arcs): (Vec<Waypoint>, Vec<f64>) = with_steps(stations, &y_at)
                    .into_iter()
                    .map(|(s, stop, cap, y)| {
                        let (x, z) = path.point_at(s);
                        (
                            Waypoint {
                                x: (x * 10.0).round() / 10.0,
                                y,
                                z: (z * 10.0).round() / 10.0,
                                stop: stop.map(|(g, _)| g),
                                holds: stop.map_or(Holds::All, |(_, h)| h),
                                cap,
                            },
                            s,
                        )
                    })
                    .filter(|(p, _)| {
                        world.contains(&XZPoint::new(p.x.floor() as i32, p.z.floor() as i32))
                    })
                    .unzip();
                Segment {
                    way: piece.way.id,
                    points,
                    arcs,
                    next: Vec::new(),
                    into_junction: junction(last) || meets.is_some(),
                    merge_entry,
                    crossing: meets.map(|b| b.crossing),
                    turns_back,
                    stub: false,
                    reverse: lane.reverse,
                    speed,
                    // A road's lanes do not all fill up alike.
                    density: density(highway) * 2.0 / (lane.count as f64 + 1.0),
                }
            })
            .collect();

        segments
            .iter_mut()
            .for_each(|s| tidy(s, U_TURN_RADIUS_M * size));
        link(
            &mut segments,
            &lanes,
            world,
            Reach {
                stub: STUB_M * scale,
                scrap: SCRAP_M * scale,
                turn_round: U_TURN_RADIUS_M * size,
            },
            |kmh| step_speed(kmh, scale),
        );
        for (index, join) in joins {
            separate_fork_turns(&mut segments, index, &join);
        }
        segments.iter_mut().for_each(pace);
        let cars = place_cars(&segments, scale);
        let spots = spots(&segments, scale);
        let mut by_way: FnvHashMap<u64, Vec<usize>> = FnvHashMap::default();
        for (c, car) in cars.iter().enumerate() {
            by_way.entry(segments[car.segment].way).or_default().push(c);
        }
        Self {
            segments,
            parking: Parking::plan(elements, scale, world, &surface_y, &built),
            cars,
            by_way,
            spots,
            size,
            scale,
        }
    }

    pub fn car_count(&self) -> usize {
        self.cars.len()
    }

    /// How much faster a car gets each step, in thousandths of a block a step.
    fn accel(&self) -> i32 {
        // Per step, so a tenth of a second of it.
        ((ACCEL_MPS2 * 0.1 * 0.1 * self.scale * 1000.0).round() as i32).max(1)
    }

    /// For 1.21.1, which draws a model by number: each respawn colour's number, in the order
    /// of the `colours` storage.
    pub fn model_numbers_storage(&self, number: &mut impl FnMut(&str) -> i32) -> String {
        let lists: Vec<String> = self
            .kinds()
            .map(|kind| {
                let list: Vec<String> = respawn_colours(kind.colours())
                    .iter()
                    .map(|c| number(&vehicle_models::item_model(&kind.look(c))).to_string())
                    .collect();
                format!("{}:[{}]", kind.name(), list.join(","))
            })
            .collect();
        format!(
            "data modify storage arnis:cars numbers set value {{{}}}\n",
            lists.join(",")
        )
    }

    /// The pack function that loads the lanes into storage, a batch of lanes per line, and
    /// the constants that depend on the world's scale.
    pub fn storage_function(&self) -> String {
        let mut out = format!(
            "scoreboard players set #accel arnis {}\nscoreboard players set #near_cap arnis.car {MAX_NEAR}\nscoreboard players set #spot_cell arnis.car {}\ndata modify storage arnis:cars seg set value []\n",
            self.accel(),
            SPOT_CELL as i32,
        );
        let colours: Vec<String> = self
            .kinds()
            .map(|kind| {
                let list: Vec<String> = respawn_colours(kind.colours())
                    .iter()
                    .map(|c| format!("\"{}\"", colour_name(c)))
                    .collect();
                format!("{}:[{}]", kind.name(), list.join(","))
            })
            .collect();
        let _ = writeln!(
            out,
            "data modify storage arnis:cars colours set value {{{}}}",
            colours.join(",")
        );
        // Batched, as one load runs at most maxCommandChainLength commands.
        for batch in self.segments.chunks(LANES_PER_LINE) {
            out.push_str("data modify storage arnis:cars batch set value [");
            for (b, seg) in batch.iter().enumerate() {
                if b > 0 {
                    out.push(',');
                }
                out.push_str("{p:[");
                for (k, p) in seg.points.iter().enumerate() {
                    if k > 0 {
                        out.push(',');
                    }
                    let _ = write!(
                        out,
                        "{{x:{:.2}d,y:{:.1}d,z:{:.2}d",
                        macro_coord(p.x),
                        p.y,
                        macro_coord(p.z)
                    );
                    if let Some(g) = p.stop {
                        let _ = write!(out, ",g:{g}b{}", p.holds.field());
                        // A level crossing's stop names the crossing it waits out.
                        if let Some(x) = seg.crossing.filter(|_| g == STOP_GROUP) {
                            let _ = write!(out, ",lx:{x}");
                        }
                    }
                    if let Some(m) = p.cap {
                        let _ = write!(out, ",m:{m}");
                    }
                    out.push('}');
                }
                let next: Vec<String> = seg
                    .next
                    .iter()
                    .map(|t| {
                        let crossing = if self.segments[t.lane].merge_entry {
                            // A timeout must not release both cars at once.
                            format!(",j:2b,gk:1b{}", self.gate(t))
                        } else if t.crossing {
                            // Over a level crossing a car waits for room past it for as
                            // long as it takes, rather than be left on the tracks.
                            let keep_clear = if seg.crossing.is_some() { ",gk:1b" } else { "" };
                            format!(",j:1b{}{keep_clear}", self.gate(t))
                        } else {
                            String::new()
                        };
                        format!("{{s:{},i:{}{crossing}}}", t.lane, t.entry)
                    })
                    .collect();
                let _ = write!(out, "],n:[{}],v:{}}}", next.join(","), seg.speed);
            }
            out.push_str(
                "]\ndata modify storage arnis:cars seg append from storage arnis:cars batch[]\n",
            );
        }
        out.push_str("data remove storage arnis:cars batch\n");
        out.push_str("data modify storage arnis:cars grid set value {}\n");
        let cells: Vec<_> = self.spots.iter().collect();
        for batch in cells.chunks(SPOT_CELLS_PER_LINE) {
            let cells: Vec<String> = batch
                .iter()
                .map(|((x, z), spots)| {
                    let spots: Vec<String> = spots
                        .iter()
                        .map(|(lane, point)| format!("[I;{lane},{point}]"))
                        .collect();
                    format!("\"{x}_{z}\":[{}]", spots.join(","))
                })
                .collect();
            let _ = writeln!(
                out,
                "data modify storage arnis:cars grid merge value {{{}}}",
                cells.join(",")
            );
        }
        out
    }

    /// Where traffic checks the actual blocks, even when the map says the road continues.
    fn road_checks(&self) -> Vec<(String, String)> {
        let k = self.size;
        // Front of the car after this step, in the same thousandths as its speed.
        let mut road =
            String::from("scoreboard players operation #scan arnis.car = #c arnis.car\n");
        let mut support = String::new();
        let gap = "if block ~ ~-0.1 ~ #arnis:car_pass if block ~ ~-1.1 ~ #arnis:car_pass if block ~ ~-2.1 ~ #arnis:car_pass";
        for (tag, length) in ["!arnis.car.long", "arnis.car.long"]
            .into_iter()
            .zip(TRAFFIC_LENGTHS)
        {
            let axle = 0.3 * length * k;
            let _ = writeln!(
                road,
                "execute if entity @s[tag={tag}] run scoreboard players add #scan arnis.car {}",
                (length * k * 500.0).round() as i32
            );
            let _ = writeln!(
                support,
                "execute if entity @s[tag={tag}] rotated as @s positioned ^ ^ ^{axle:.2} {gap} positioned ^ ^ ^-{back:.2} {gap} run tag @s add arnis.car.fallen",
                back = 2.0 * axle
            );
        }
        road.push_str(
            "execute store result entity @s data.probe double 0.001 run scoreboard players get #scan arnis.car\n\
             function arnis:cars/probe with entity @s data\n",
        );
        support.push_str(
            "execute unless entity @s[tag=arnis.car.fallen] run return 0\n\
             tag @s add arnis.car.still\n\
             tag @s remove arnis.car.gate\n\
             tag @s remove arnis.car.held\n\
             tag @s remove arnis.car.cross\n\
             data modify entity @s data merge value {c:0,q:0}\n\
             scoreboard players set #b arnis.car 1\n\
             function arnis:cars/brake_switch\n",
        );
        vec![
            ("data/arnis/function/cars/look/road.mcfunction".into(), road),
            (
                "data/arnis/function/cars/look/support.mcfunction".into(),
                support,
            ),
        ]
    }

    /// The pack functions that depend on the size of the cars: what a driver checks ahead.
    pub fn look_functions(&self, walkers: bool) -> Vec<(String, String)> {
        let k = self.size;
        let d = |m: f64| format!("{:.2}", m * k);
        let mut out = self.road_checks();
        let mut dispatch = format!(
            "# Right in front, closer than the look ahead below starts: wait. Two on one spot, as\n\
             # where two lanes merge into one, do not see each other there: the newer one waits.\n\
             execute rotated as @s positioned ^ ^ ^{close} if entity @e[type=marker,tag=arnis.car,distance=..{round}] run return run scoreboard players set #ahead arnis.car 3\n\
             execute if entity @s[tag=arnis.car.long] rotated as @s positioned ^ ^ ^{long_close} if entity @e[type=marker,tag=arnis.car,distance=..{long_round}] run return run scoreboard players set #ahead arnis.car 3\n\
             execute rotated as @s as @e[type=marker,tag=arnis.car,distance=..{stacked}] if score @s arnis.car < #id arnis.car positioned ^ ^ ^-{close} unless entity @s[distance=..{round}] run return run scoreboard players set #ahead arnis.car 3\n\
             # Which way the car points, in eighths of a turn, picks who counts as the traffic ahead.\n\
             execute store result score #h arnis.car run data get entity @s Rotation[0]\n\
             scoreboard players add #h arnis.car 202\n\
             scoreboard players operation #h arnis.car /= #45 arnis\n\
             scoreboard players operation #h arnis.car %= #8 arnis\n",
            close = d(CLOSE_AHEAD.0),
            round = d(CLOSE_AHEAD.1),
            long_close = d(LONG_CLOSE_AHEAD.0),
            long_round = d(LONG_CLOSE_AHEAD.1),
            stacked = d(STACKED),
        );
        for b in 0..8 {
            let _ = writeln!(
                dispatch,
                "execute if score #h arnis.car matches {b} unless entity @s[tag=arnis.car.long] run function arnis:cars/look/h{b}\n\
                 execute if score #h arnis.car matches {b} if entity @s[tag=arnis.car.long] run function arnis:cars/look/l{b}"
            );
            let centre = b as f64 * 45.0 - 180.0;
            let wrap = |a: f64| (a + 180.0).rem_euclid(360.0) - 180.0;
            let range = format!(
                "{:.1}..{:.1}",
                wrap(centre - SAME_WAY_DEG),
                wrap(centre + SAME_WAY_DEG)
            );
            let ahead = |at: f64, r: f64, tag: &str| {
                format!(
                    "execute rotated as @s positioned ^ ^ ^{} if entity @e[type=marker,tag={tag},distance=..{},y_rotation={range}]",
                    d(at),
                    d(r)
                )
            };
            // A bus or truck ahead is further off for the same gap, and one looking is too.
            for (name, own) in [("h", 0.0), ("l", LONG_EXTRA)] {
                let reach = LOOK
                    .iter()
                    .map(|&(at, r, _)| at + own + LONG_EXTRA + r)
                    .fold(0.0, f64::max);
                let mut body = format!(
                    "# How close the car ahead is: 3 stop a couple of metres behind it, 2 and 1 ease off.\n\
                     # Buses and trucks are few, so they are looked for only with one about.\n\
                     scoreboard players set #longs arnis.car 0\n\
                     execute if entity @e[type=marker,tag=arnis.car.long,distance=..{}] run scoreboard players set #longs arnis.car 1\n",
                    d(reach)
                );
                for (n, &(at, r, close)) in LOOK.iter().enumerate() {
                    let then = if n + 1 < LOOK.len() {
                        "return run "
                    } else {
                        ""
                    };
                    for (extra, tag, only) in [
                        (0.0, "arnis.car", ""),
                        (
                            LONG_EXTRA,
                            "arnis.car.long",
                            "if score #longs arnis.car matches 1 ",
                        ),
                    ] {
                        let _ = writeln!(
                            body,
                            "{} run {then}scoreboard players set #ahead arnis.car {close}",
                            ahead(at + own + extra, r, tag).replacen(
                                "execute ",
                                &format!("execute {only}"),
                                1
                            )
                        );
                    }
                }
                out.push((
                    format!("data/arnis/function/cars/look/{name}{b}.mcfunction"),
                    body,
                ));
            }
        }
        out.push((
            "data/arnis/function/cars/look.mcfunction".to_string(),
            dispatch,
        ));

        // In a junction, a car close ahead (look's #ahead 3) standing at a red line is a
        // queue reaching back from the road out, not a conflict to wait out and pass.
        let mut conflict = String::from(
            "# A car close ahead inside a junction. One standing at a red line, or in the lane past\n\
             # the junction, has filled the road out of it: wait behind it as in any queue. So is\n\
             # one on the same way through. Anyone else is a conflict, waited out for a while only,\n\
             # since cars can block each other in a circle there. The spots are look's.\n",
        );
        let held = |own: &str, at: f64, r: f64, tag: &str| {
            format!(
                "execute if entity @s[{own}] rotated as @s positioned ^ ^ ^{} if entity @e[type=marker,{tag},distance=..{}] run return run scoreboard players set #t arnis.car 0\n",
                d(at),
                d(r)
            )
        };
        for (own, extra) in [
            ("tag=!arnis.car.long", 0.0),
            ("tag=arnis.car.long", LONG_EXTRA),
        ] {
            let close = if extra > 0.0 {
                LONG_CLOSE_AHEAD
            } else {
                CLOSE_AHEAD
            };
            conflict.push_str(&held(own, close.0, close.1, "tag=arnis.car.held"));
            for &(at, r, _) in LOOK.iter().filter(|&&(_, _, c)| c == 3) {
                conflict.push_str(&held(own, at + extra, r, "tag=arnis.car.held"));
                conflict.push_str(&held(
                    own,
                    at + extra + LONG_EXTRA,
                    r,
                    "tag=arnis.car.held,tag=arnis.car.long",
                ));
            }
        }
        // On the same way through, by heading: a queue too. Only from where look's own spots
        // start, beyond the spot two cars share, so two never wait for each other. The car's
        // own heading, in sixteenths of a turn, picks the range of headings that count.
        let _ = write!(
            conflict,
            "# Ahead on the same way through the junction, by heading: a queue as well. Which way\n\
             # this car points, in sixteenths of a turn, picks who counts.\n\
             execute store result score #p arnis.car run data get entity @s Rotation[0] 10\n\
             scoreboard players add #p arnis.car {half}\n\
             scoreboard players set #div arnis.car {slice}\n\
             scoreboard players operation #p arnis.car /= #div arnis.car\n\
             scoreboard players set #div arnis.car {PATH_SLICES}\n\
             scoreboard players operation #p arnis.car %= #div arnis.car\n",
            half = ((180.0 + 180.0 / PATH_SLICES as f64) * 10.0).round() as i32,
            slice = (3600.0 / PATH_SLICES as f64).round() as i32,
        );
        let wrap = |a: f64| (a + 180.0).rem_euclid(360.0) - 180.0;
        for b in 0..PATH_SLICES {
            let centre = b as f64 * 360.0 / PATH_SLICES as f64 - 180.0;
            let range = format!(
                "{:.1}..{:.1}",
                wrap(centre - SAME_PATH_DEG),
                wrap(centre + SAME_PATH_DEG)
            );
            // Anyone standing in the lane past the junction, rather than crossing it, heading
            // much the way this car goes: the end of a queue there, as at a red line.
            let lane_way = format!(
                "{:.1}..{:.1}",
                wrap(centre - SAME_WAY_DEG),
                wrap(centre + SAME_WAY_DEG)
            );
            let mut path = String::from(
                "# Ahead on the same way through the junction, or standing in the lane past it: wait\n\
                 # behind it. Else a conflict.\n",
            );
            for (own, extra) in [
                ("tag=!arnis.car.long", 0.0),
                ("tag=arnis.car.long", LONG_EXTRA),
            ] {
                for &(at, r, _) in LOOK.iter().filter(|&&(_, _, c)| c == 3) {
                    for (more, long) in [(0.0, ""), (LONG_EXTRA, ",tag=arnis.car.long")] {
                        for (who, range) in [
                            ("tag=arnis.car", &range),
                            ("tag=arnis.car.still,tag=!arnis.car.cross", &lane_way),
                        ] {
                            let _ = writeln!(
                                path,
                                "execute if entity @s[{own}] rotated as @s positioned ^ ^ ^{} if entity @e[type=marker,{who}{long},distance=..{},y_rotation={range}] run return run scoreboard players set #t arnis.car 0",
                                d(at + extra + more),
                                d(r)
                            );
                        }
                    }
                }
            }
            path.push_str("scoreboard players set #jam arnis.car 1\n");
            out.push((
                format!("data/arnis/function/cars/path/p{b}.mcfunction"),
                path,
            ));
            let _ = writeln!(
                conflict,
                "execute if score #p arnis.car matches {b} run return run function arnis:cars/path/p{b}"
            );
        }
        out.push((
            "data/arnis/function/cars/conflict.mcfunction".to_string(),
            conflict,
        ));

        // About to cross a junction: room past it for the whole car, short of any car
        // standing there? First the cars standing about the lane out and heading its way are
        // marked, this one left out, then spots along the lane: as far on as this car's length
        // and the half of the one standing reach, and back over where it joins the lane as far
        // as the two halves.
        let round = LOOK[0].1;
        let mut gate = String::from(
            "# Room past the junction ahead for this whole car, short of anyone standing there?\n\
             # Looked for along the lane out of it, from where this car joins it, among the cars\n\
             # gate_at marked.\n",
        );
        let mut furthest: f64 = 0.0;
        for own in [false, true] {
            for held_long in [false, true] {
                let tag = if held_long {
                    "tag=arnis.car.way,tag=arnis.car.long"
                } else {
                    "tag=arnis.car.way"
                };
                let who = if own {
                    "tag=arnis.car.long"
                } else {
                    "tag=!arnis.car.long"
                };
                let (own, held) = (Holds::from_long(own), Holds::from_long(held_long));
                let on = 2.0 * own.reach() + held.reach() + GATE_SPARE;
                let back = own.reach() + held.reach();
                // Back over where it joins only partway along the lane: at its start, behind is
                // the junction itself.
                for (reach, sign, only) in
                    [(on, "", ""), (back, "-", "if data entity @s data{gb:1b} ")]
                {
                    let mut at = round;
                    while at - round < reach {
                        let _ = writeln!(
                            gate,
                            "execute {only}if entity @s[{who}] positioned ^ ^ ^{sign}{} if entity @e[type=marker,{tag},distance=..{}] run return run function arnis:cars/gated",
                            d(at),
                            d(round)
                        );
                        furthest = furthest.max(at + round);
                        at += 2.0 * round;
                    }
                }
            }
        }
        out.push((
            "data/arnis/function/cars/gate_queue.mcfunction".to_string(),
            gate,
        ));
        let reach = d(furthest);
        let has_merges = self.segments.iter().any(|s| s.merge_entry);
        // One car leaves the gate at a time. A car already moving
        // into the same lane has priority over the next arrival.
        let merge = if has_merges {
            format!(
                "$execute if data entity @s data{{j:2b}} positioned $(x) $(y) $(z) if entity \
                 @e[type=marker,tag=arnis.car,tag=!arnis.car.gate,tag=!arnis.car.driven,tag=!arnis.car.parked,\
                 distance=..{},nbt={{data:{{s:$(s)}}}}] run return run function arnis:cars/gated\n",
                d(MERGE_GAP)
            )
        } else {
            String::new()
        };
        // A queue probe looking back from the entry can also see both
        // cars waiting side by side. pick sets s to the outgoing lane
        // before either moves. Exclude only peers still at this merge.
        let waiting = if has_merges {
            format!(
                "$execute if data entity @s data{{j:2b}} positioned $(x) $(y) $(z) run tag \
                 @e[type=marker,tag=arnis.car.way,tag=arnis.car.gate,tag=!arnis.car.driven,tag=!arnis.car.parked,\
                 distance=..{reach},nbt={{data:{{s:$(s),j:2b}}}}] remove arnis.car.way\n"
            )
        } else {
            String::new()
        };
        out.push((
            "data/arnis/function/cars/gate_at.mcfunction".to_string(),
            format!(
                "{merge}# The cars standing about the lane out of the junction and heading its way, this one\n\
                 # left out: those gate_queue looks for.\n\
                 $execute positioned $(x) $(y) $(z) as @e[type=marker,tag=arnis.car.still,distance=..{reach},y_rotation=$(gy)] run tag @s add arnis.car.way\n\
                 tag @s remove arnis.car.way\n\
                 {waiting}$execute positioned $(x) $(y) $(z) rotated $(gr) 0 run function arnis:cars/gate_queue\n\
                 $execute positioned $(x) $(y) $(z) run tag @e[type=marker,tag=arnis.car.way,distance=..{reach}] remove arnis.car.way\n",
            ),
        ));

        let mut clear = format!(
            "# Crossing traffic right in front, or anyone ahead inside a junction: give way, but\n\
             # not for ever, since cars can block each other in a circle there. Which goes first\n\
             # is down to its number. Cars standing at a red line are no one's business.\n\
             scoreboard players set #yield arnis.car 0\n\
             execute if score #jam arnis.car matches 1 run scoreboard players set #yield arnis.car 1\n\
             execute if score #t arnis.car matches 1.. if entity @s[tag=!arnis.car.long] rotated as @s positioned ^ ^ ^{crossing} if entity @e[type=marker,tag=arnis.car,tag=!arnis.car.held,distance=..{r}] run scoreboard players set #yield arnis.car 1\n\
             execute if score #t arnis.car matches 1.. if entity @s[tag=arnis.car.long] rotated as @s positioned ^ ^ ^{crossing_l} if entity @e[type=marker,tag=arnis.car,tag=!arnis.car.held,distance=..{r}] run scoreboard players set #yield arnis.car 1\n\
             execute if score #yield arnis.car matches 0 run scoreboard players set #w arnis.car 0\n\
             execute if score #yield arnis.car matches 1 run scoreboard players add #w arnis.car 1\n\
             scoreboard players operation #lim arnis.car = #id arnis.car\n\
             scoreboard players operation #lim arnis.car %= #32 arnis\n\
             scoreboard players add #lim arnis.car {GIVE_WAY_STEPS}\n\
             execute if score #yield arnis.car matches 1 if score #w arnis.car <= #lim arnis.car run scoreboard players set #t arnis.car 0\n\
             # Never through a player. A bus or truck looks from its longer front.\n\
             execute if entity @s[tag=!arnis.car.long] rotated as @s positioned ^ ^ ^{near} if entity @a[gamemode=!spectator,tag=!arnis.riding,distance=..{pr}] run scoreboard players set #t arnis.car 0\n\
             execute if entity @s[tag=!arnis.car.long] rotated as @s positioned ^ ^ ^{far} if entity @a[gamemode=!spectator,tag=!arnis.riding,distance=..{pr}] run scoreboard players set #t arnis.car 0\n\
             execute if entity @s[tag=arnis.car.long] rotated as @s positioned ^ ^ ^{near_l} if entity @a[gamemode=!spectator,tag=!arnis.riding,distance=..{pr}] run scoreboard players set #t arnis.car 0\n\
             execute if entity @s[tag=arnis.car.long] rotated as @s positioned ^ ^ ^{far_l} if entity @a[gamemode=!spectator,tag=!arnis.riding,distance=..{pr}] run scoreboard players set #t arnis.car 0\n",
            crossing = d(CROSSING_AT.0),
            crossing_l = d(CROSSING_AT.0 + LONG_EXTRA),
            r = d(CROSSING_AT.1),
            near = d(PLAYER_AT.0),
            far = d(PLAYER_AT.1),
            near_l = d(PLAYER_AT.0 + LONG_EXTRA),
            far_l = d(PLAYER_AT.1 + LONG_EXTRA),
            pr = d(PLAYER_AT.2),
        );
        if walkers {
            // Closer round than for players, so someone on the pavement alongside is no reason.
            let _ = write!(
                clear,
                "# Nor through anyone walking across.\n\
                 execute if entity @s[tag=!arnis.car.long] rotated as @s positioned ^ ^ ^{near} if entity @e[tag=arnis.walker,distance=..{wr}] run scoreboard players set #t arnis.car 0\n\
                 execute if entity @s[tag=!arnis.car.long] rotated as @s positioned ^ ^ ^{far} if entity @e[tag=arnis.walker,distance=..{wr}] run scoreboard players set #t arnis.car 0\n\
                 execute if entity @s[tag=arnis.car.long] rotated as @s positioned ^ ^ ^{near_l} if entity @e[tag=arnis.walker,distance=..{wr}] run scoreboard players set #t arnis.car 0\n\
                 execute if entity @s[tag=arnis.car.long] rotated as @s positioned ^ ^ ^{far_l} if entity @e[tag=arnis.walker,distance=..{wr}] run scoreboard players set #t arnis.car 0\n",
                near = d(PLAYER_AT.0),
                far = d(PLAYER_AT.1),
                near_l = d(PLAYER_AT.0 + LONG_EXTRA),
                far_l = d(PLAYER_AT.1 + LONG_EXTRA),
                wr = d(WALKER_AT),
            );
        }
        out.push((
            "data/arnis/function/cars/clear.mcfunction".to_string(),
            clear,
        ));

        let ease = format!(
            "# Red ahead: brake towards the stop line and stand on it.\n\
             $execute if entity @s[x=$(x),y=$(y),z=$(z),distance=..{}] run scoreboard players operation #t arnis.car < #q50 arnis.car\n\
             $execute if entity @s[x=$(x),y=$(y),z=$(z),distance=..{}] run scoreboard players operation #t arnis.car < #q25 arnis.car\n\
             $execute if entity @s[x=$(x),y=$(y),z=$(z),distance=..0.05] run scoreboard players set #t arnis.car 0\n",
            d(16.0),
            d(6.0),
        );
        out.push(("data/arnis/function/cars/ease.mcfunction".to_string(), ease));
        out
    }

    /// The functions that build a respawned car's body, as (path in the pack, text): the
    /// box a player clicks to get in, the model, standing `LIFT` over the road so it is lit
    /// by the air and not by the road it cuts into up a slope, and, on a display of its own
    /// so the pack can turn them up, the brake lights, which take no light from where they
    /// are. The colour comes in as its name, `red`.
    pub fn body_functions(&self) -> Vec<(String, String)> {
        self.variants()
            .map(|(kind, size, name)| {
                let k = size as f32;
                let model = kind.model();
                let (width, height) = kind.hitbox();
                let item = vehicle_models::item_model_named(model, "$(colour)");
                let text = format!(
                    "$summon interaction $(x) $(y) $(z) {{Tags:[\"arnis.car.part\",\"arnis.k_{name}\"],width:{:.2}f,height:{:.2}f}}\n\
                     $execute positioned $(x) $(y) $(z) run summon item_display ~ ~{LIFT} ~ {{Tags:[\"arnis.car.part\",\"arnis.car.lift\"],teleport_duration:2,view_range:{VIEW_RANGE}f,{}}}\n\
                     $summon item_display $(x) $(y) $(z) {{Tags:[\"arnis.car.part\",\"arnis.car.tail\"],teleport_duration:2,view_range:{VIEW_RANGE}f,{}}}\n",
                    width * k,
                    height * k,
                    vehicle_models::display_snbt(model, &item, size, false, LIFT, ""),
                    vehicle_models::display_snbt(
                        model,
                        &vehicle_models::brake_item_model(model),
                        size,
                        false,
                        0.0,
                        ",brightness:{sky:7,block:7}",
                    ),
                );
                (format!("data/arnis/function/cars/body/{name}.mcfunction"), text)
            })
            .collect()
    }

    /// What a car about to cross a junction into `t` checks first, so that it is not left
    /// standing in the junction: which way the lane runs on from where it is joined, to look
    /// for a queue there (`gr`), and the group of a stop too close past the junction for
    /// cars (`gc`) or buses and trucks (`gl`) to wait at clear of it.
    fn gate(&self, t: &Turn) -> String {
        let lane = &self.segments[t.lane];
        let mut out = String::new();
        let Some(entry) = lane.points.get(t.entry) else {
            return out;
        };
        // Which way the lane runs there: on to its next point, or in from the one before
        // where the car joins it at its end.
        let on = lane.points[t.entry..]
            .iter()
            .find_map(|q| unit(q.x - entry.x, q.z - entry.z))
            .or_else(|| {
                lane.points[..t.entry]
                    .iter()
                    .rev()
                    .find_map(|q| unit(entry.x - q.x, entry.z - q.z))
            });
        if let Some((dx, dz)) = on {
            // Plus nought, so a lane due south is 0, not -0.
            let yaw = (-dx).atan2(dz).to_degrees() + 0.0;
            let wrap = |a: f64| (a + 180.0).rem_euclid(360.0) - 180.0;
            let _ = write!(
                out,
                ",gr:{yaw:.1}f,gy:\"{:.1}..{:.1}\"",
                wrap(yaw - SAME_WAY_DEG),
                wrap(yaw + SAME_WAY_DEG)
            );
            if t.entry > 0 {
                out.push_str(",gb:1b");
            }
        }
        for (field, long) in [("gc", false), ("gl", true)] {
            let room = (Holds::from_long(long).reach() + GATE_SPARE) * self.size;
            let first = lane.points[t.entry..]
                .iter()
                .zip(&lane.arcs[t.entry..])
                .take_while(|&(_, &s)| s - lane.arcs[t.entry] < room)
                .find_map(|(p, _)| p.stop.filter(|_| p.holds.holds(long)));
            if let Some(g) = first {
                let _ = write!(out, ",{field}:{g}b");
                // A level crossing's stop there: which crossing, once.
                if let Some(x) = lane
                    .crossing
                    .filter(|_| g == STOP_GROUP && !out.contains(",gx:"))
                {
                    let _ = write!(out, ",gx:{x}");
                }
            }
        }
        out
    }

    /// Every look a car can have, for the resource pack.
    pub fn java_looks(&self) -> Vec<Look> {
        self.kinds()
            .flat_map(|kind| {
                kind.colours()
                    .iter()
                    .map(move |&(colour, _)| kind.look(colour))
            })
            .collect()
    }

    /// The function that picks a new car's kind, each as often as its weight.
    pub fn kind_function(&self) -> (String, String) {
        let total: u32 = KINDS.iter().map(|&(_, weight)| weight).sum();
        let mut text = format!(
            "execute store result score #r arnis.car run random value 0..{}\n",
            total - 1
        );
        let mut from = 0;
        for (kind, weight) in KINDS {
            let _ = writeln!(
                text,
                "execute if score #r arnis.car matches {from}..{} run data modify storage arnis:cars spawn merge value {{kind:\"{}\",long:{}b}}",
                from + weight - 1,
                kind.name(),
                u8::from(kind.is_long()),
            );
            from += weight;
        }
        (
            "data/arnis/function/cars/respawn_kind.mcfunction".to_string(),
            text,
        )
    }

    /// The functions, predicates and block tags that let a rider drive a car themselves.
    pub fn driving_files(&self, chase: Option<&Chase>) -> Vec<(String, String)> {
        let kinds: Vec<_> = self.kinds().map(Kind::driving_body).collect();
        let mut out = super::driving::pack_files(&kinds, self.size, self.scale, chase.is_some());
        out.extend(self.parking_functions());
        if let Some(chase) = chase {
            let setup = super::police::Setup {
                size: self.size,
                scale: self.scale,
                geometry: super::driving::geometry(&police_body(), self.size),
                refuges: super::police::pick_refuges(&chase.on_map, chase.spawn, |x, z| {
                    self.road_near(x, z, REFUGE_ROAD)
                }),
                roads: self.police_roads(),
            };
            out.extend(super::police::pack_files(&setup));
        }
        out
    }

    /// The lanes as the police find their way along them.
    pub(crate) fn police_roads(&self) -> super::police::Roads {
        let mut pre = vec![Vec::new(); self.segments.len()];
        for (s, seg) in self.segments.iter().enumerate() {
            for t in &seg.next {
                if !pre[t.lane].contains(&s) {
                    pre[t.lane].push(s);
                }
            }
        }
        super::police::Roads {
            len: self
                .segments
                .iter()
                .map(|seg| match (seg.arcs.first(), seg.arcs.last()) {
                    (Some(a), Some(b)) => ((b - a).round() as i32).max(1),
                    _ => 1,
                })
                .collect(),
            pre,
            rev: self.segments.iter().map(|seg| seg.reverse).collect(),
        }
    }

    /// The lane point nearest (x, z) on a lane cars drive, within `within` blocks.
    fn road_near(&self, x: f64, z: f64, within: f64) -> Option<[f64; 3]> {
        self.segments
            .iter()
            .filter(|seg| seg.carries_cars())
            .flat_map(|seg| seg.points.iter())
            .map(|p| ((p.x - x).hypot(p.z - z), p))
            .filter(|&(d, _)| d <= within)
            .min_by(|a, b| a.0.total_cmp(&b.0))
            .map(|(_, p)| [macro_coord(p.x), p.y, macro_coord(p.z)])
    }

    /// The function that says where a rider sits in the car of the box it runs as.
    pub fn seat_function(&self) -> (String, String) {
        let mut text = String::new();
        for (kind, size, name) in self.variants() {
            let (ahead, eye) = kind.seat();
            let _ = writeln!(
                text,
                "execute if entity @s[tag=arnis.k_{}] run data modify storage arnis:cars seat set value {{f:{:.2}d,u:{:.2}d}}",
                name,
                ahead * size,
                (eye * size - RIDER_EYE_OVER_SEAT).max(0.0),
            );
        }
        (
            "data/arnis/function/cars/seat_kind.mcfunction".to_string(),
            text,
        )
    }

    /// What the Bedrock script drives the cars by: every lane, the cars placed at the start
    /// and the scale constants. A lane's points are in tenths of a block each from the
    /// last, its turns are (lane, entry, crossing) and its caps (point, cap), all flat lists.
    /// The placed cars name their body by its place in `bodies`.
    pub fn bedrock_data(&self) -> serde_json::Value {
        let tenths = |v: f64| (v * 10.0).round() as i64;
        let lanes: Vec<serde_json::Value> = self
            .segments
            .iter()
            .map(|seg| {
                let mut p = Vec::with_capacity(seg.points.len() * 3);
                let mut last = (0, 0, 0);
                for q in &seg.points {
                    let at = (tenths(q.x), tenths(q.y), tenths(q.z));
                    p.extend([at.0 - last.0, at.1 - last.1, at.2 - last.2]);
                    last = at;
                }
                let next = seg
                    .next
                    .iter()
                    .flat_map(|t| [t.lane, t.entry, usize::from(t.crossing)]);
                let mut lane = json!({
                    "p": bedrock_addon::list(p),
                    "n": bedrock_addon::list(next),
                    "v": seg.speed,
                });
                if seg.merge_entry {
                    lane["merge"] = json!(MERGE_GAP * self.size);
                }
                let caps: Vec<i32> = seg
                    .points
                    .iter()
                    .enumerate()
                    .filter_map(|(k, q)| q.cap.map(|c| [k as i32, c]))
                    .flatten()
                    .collect();
                if !caps.is_empty() {
                    lane["m"] = json!(bedrock_addon::list(caps));
                }
                lane
            })
            .collect();
        let bodies = all_bodies();
        let hundredths = |v: f64| (v * 100.0).round() / 100.0;
        let start: Vec<serde_json::Value> = self
            .cars
            .iter()
            .map(|car| {
                let body = bodies
                    .iter()
                    .position(|&(kind, colour)| kind == car.kind && colour == car.colour)
                    .expect("every car is one of the bodies");
                json!([
                    car.segment,
                    car.target,
                    hundredths(car.pos.0),
                    hundredths(car.pos.1),
                    hundredths(car.pos.2),
                    body,
                    car.pace,
                ])
            })
            .collect();
        let names = |colours: &[(&'static str, u32)]| -> Vec<&'static str> {
            respawn_colours(colours)
                .into_iter()
                .map(colour_name)
                .collect()
        };
        json!({
            "size": self.size,
            "accel": self.accel(),
            "lanes": lanes,
            "start": start,
            "parking": self.parking.bedrock_data(self.size),
            "spots": self
                .spots
                .iter()
                .map(|((x, z), spots)| {
                    let flat = spots.iter().flat_map(|&(lane, point)| [lane, point]);
                    (format!("{x}_{z}"), json!(bedrock_addon::list(flat)))
                })
                .collect::<serde_json::Map<_, _>>(),
            "bodies": bodies.iter().map(|&(k, c)| body_name(k, c)).collect::<Vec<_>>(),
            "colours": KINDS
                .iter()
                .map(|&(kind, _)| (kind.name().to_string(), json!(names(kind.colours()))))
                .collect::<serde_json::Map<_, _>>(),
            "rules": {
                "look": LOOK.map(|(at, r, close)| json!([at, r, close])),
                "same_way": SAME_WAY_DEG,
                "long_extra": LONG_EXTRA,
                "traffic_lengths": TRAFFIC_LENGTHS,
                "stacked": STACKED,
                "close_ahead": [CLOSE_AHEAD.0, CLOSE_AHEAD.1],
                "long_close_ahead": [LONG_CLOSE_AHEAD.0, LONG_CLOSE_AHEAD.1],
                "long_kinds": KINDS
                    .iter()
                    .filter(|(kind, _)| kind.is_long())
                    .map(|(kind, _)| kind.name())
                    .collect::<Vec<_>>(),
                "crossing": [CROSSING_AT.0, CROSSING_AT.1],
                "player": [PLAYER_AT.0, PLAYER_AT.1, PLAYER_AT.2],
                "give_way": GIVE_WAY_STEPS,
                "pace": [PACE.0, PACE.1],
                "near": MAX_NEAR,
                "spot_cell": SPOT_CELL,
                "kinds": KINDS.map(|(kind, weight)| json!([kind.name(), weight])),
            },
        })
    }

    /// Every body a car can have on Bedrock, each with a seat; with `police`, the police
    /// car too, with its light bar.
    pub fn bedrock_bodies(&self, police: bool) -> Vec<Body> {
        let mut out: Vec<Body> = self
            .variants()
            .flat_map(|(kind, size, name)| {
                kind.colours().iter().map(move |&(colour, _)| {
                    let (ahead, eye) = kind.seat();
                    let (width, height) = kind.hitbox();
                    let cm = |v: f64| (v * 100.0).round() / 100.0;
                    Body {
                        name: format!("car_{name}_{}", colour_name(colour)),
                        fleet: Fleet::Car,
                        look: kind.look(colour),
                        size,
                        ride: Some(crate::bedrock_addon::Ride {
                            ahead: cm(ahead * size),
                            up: cm((eye * size - RIDER_EYE_OVER_SEAT).max(0.0)
                                - crate::vehicle_models::LIFT),
                            width: cm(f64::from(width) * size),
                            height: cm(f64::from(height) * size),
                            camera_radius: None,
                        }),
                        parts: Vec::new(),
                    }
                })
            })
            .collect();
        if police {
            let looks = super::police::looks();
            out.push(Body {
                name: super::police::CAR_MODEL.to_string(),
                fleet: Fleet::Car,
                look: looks[0].clone(),
                size: self.size,
                ride: None,
                // The bar flashes by the client's own clock, so the server sends nothing for it.
                parts: crate::bedrock_addon::PART_KEYS
                    .iter()
                    .zip(&looks[1..])
                    .zip([
                        "!q.property('arnis:siren')",
                        "q.property('arnis:siren') && math.mod(q.life_time, 0.6) < 0.3",
                        "q.property('arnis:siren') && math.mod(q.life_time, 0.6) >= 0.3",
                    ])
                    .map(|((key, look), shown)| crate::bedrock_addon::Part {
                        key,
                        look: look.clone(),
                        shown,
                    })
                    .collect(),
            });
        }
        out
    }

    /// What the Bedrock script needs to let players drive the cars: the driving's numbers
    /// and each kind's size; with `chase`, the police chase's.
    pub fn bedrock_drive(&self, chase: Option<&Chase>) -> serde_json::Value {
        let kinds: serde_json::Map<String, serde_json::Value> = self
            .variants()
            .map(|(kind, size, name)| {
                (
                    name,
                    super::driving::bedrock_kind(&kind.driving_body(), size),
                )
            })
            .collect();
        let police = chase.map(|chase| {
            let refuges = super::police::pick_refuges(&chase.on_map, chase.spawn, |x, z| {
                self.road_near(x, z, REFUGE_ROAD)
            });
            super::police::bedrock_rules(
                self.scale,
                super::driving::bedrock_kind(&police_body(), self.size),
                &refuges,
                &self.police_roads(),
            )
        });
        serde_json::json!({
            "rules": super::driving::bedrock_rules(self.scale),
            "kinds": kinds,
            "police": police,
        })
    }

    /// Places the cars whose lanes come from this way.
    pub fn place_way(&self, editor: &mut WorldEditor, way: u64) {
        self.parking.place_grid(editor, way, self.size);
        if editor.format() == crate::world_editor::WorldFormat::BedrockMcWorld {
            return;
        }
        for &c in self.by_way.get(&way).into_iter().flatten() {
            let car = &self.cars[c];
            let seg = &self.segments[car.segment];
            let t = seg.points[car.target];
            let (x, y, z) = car.pos;
            let yaw = (-(t.x - x)).atan2(t.z - z).to_degrees() as f32;
            let rotation = Value::List(vec![Value::Float(yaw), Value::Float(0.0)]);
            let speed = seg.speed * car.pace / 1000;

            let mut data = HashMap::from([
                ("s".to_string(), Value::Int(car.segment as i32)),
                ("i".to_string(), Value::Int(car.target as i32)),
                ("x".to_string(), Value::Double(macro_coord(t.x))),
                ("y".to_string(), Value::Double(t.y)),
                ("z".to_string(), Value::Double(macro_coord(t.z))),
                ("v".to_string(), Value::Int(speed)),
                (
                    "c".to_string(),
                    Value::Int(t.cap.map_or(speed, |m| m.min(speed))),
                ),
                ("p".to_string(), Value::Int(car.pace)),
                ("w".to_string(), Value::Int(0)),
                ("q".to_string(), Value::Int(0)),
                ("b".to_string(), Value::Byte(0)),
            ]);
            if let Some(g) = t.stop {
                data.insert("g".to_string(), Value::Byte(g as i8));
                if let Some(k) = t.holds.code() {
                    data.insert("k".to_string(), Value::Byte(k));
                }
                if let Some(x) = seg.crossing.filter(|_| g == STOP_GROUP) {
                    data.insert("lx".to_string(), Value::Int(x as i32));
                }
            }
            if let Some(m) = t.cap {
                data.insert("m".to_string(), Value::Int(m));
            }
            let mut tags = vec![Value::String("arnis.car".to_string())];
            if car.kind.is_long() {
                tags.push(Value::String("arnis.car.long".to_string()));
            }
            let marker = HashMap::from([
                ("data".to_string(), Value::Compound(data)),
                ("Tags".to_string(), Value::List(tags)),
                ("Rotation".to_string(), rotation.clone()),
            ]);
            let seed = c as i64 * 32;
            editor.add_entity_exact("minecraft:marker", x, y, z, seed, marker);
            let (width, height) = car.kind.hitbox();
            let hitbox = HashMap::from([
                ("width".to_string(), Value::Float(width * self.size as f32)),
                (
                    "height".to_string(),
                    Value::Float(height * self.size as f32),
                ),
                (
                    "Tags".to_string(),
                    Value::List(vec![
                        Value::String("arnis.car.part".to_string()),
                        Value::String(format!("arnis.k_{}", car.kind.name())),
                    ]),
                ),
                ("Rotation".to_string(), rotation.clone()),
            ]);
            editor.add_entity_exact("minecraft:interaction", x, y, z, seed + 31, hitbox);
            let look = car.kind.look(car.colour);
            let shown = [
                (vehicle_models::item_model(&look), None),
                (
                    vehicle_models::brake_item_model(look.model),
                    Some(Value::String("arnis.car.tail".to_string())),
                ),
            ];
            for (k, (item, tag)) in shown.into_iter().enumerate() {
                // The model stands over the road, the brake lights, lit as they are, on it.
                let lift = if tag.is_some() { 0.0 } else { LIFT };
                let mut nbt =
                    vehicle_models::lifted_display_nbt(look.model, &item, self.size, false, lift);
                let mut tags = vec![Value::String("arnis.car.part".to_string())];
                tags.extend(tag.clone());
                if tag.is_none() {
                    tags.push(Value::String("arnis.car.lift".to_string()));
                }
                nbt.insert("Tags".to_string(), Value::List(tags));
                // Steps come every second tick; the client glides between them.
                nbt.insert("teleport_duration".to_string(), Value::Int(2));
                nbt.insert("view_range".to_string(), Value::Float(VIEW_RANGE));
                if tag.is_some() {
                    nbt.insert(
                        "brightness".to_string(),
                        Value::Compound(HashMap::from([
                            ("sky".to_string(), Value::Int(7)),
                            ("block".to_string(), Value::Int(7)),
                        ])),
                    );
                }
                nbt.insert("Rotation".to_string(), rotation.clone());
                editor.add_entity_exact(
                    "minecraft:item_display",
                    x,
                    y + lift,
                    z,
                    seed + 1 + k as i64,
                    nbt,
                );
            }
        }
    }
}

/// The colour list a respawned car draws from, each colour as often as its weight.
fn respawn_colours(colours: &[(&'static str, u32)]) -> Vec<&'static str> {
    colours
        .iter()
        .flat_map(|(c, w)| std::iter::repeat_n(*c, (*w as usize).div_ceil(4)))
        .collect()
}

/// The police estate has its own outline and its pursuit controller is tuned to this radius.
fn police_body() -> super::driving::Body {
    super::driving::Body {
        name: Kind::Estate.name(),
        length: super::police::PROBE_LENGTH,
        width: super::police::PROBE_WIDTH,
        radius: 1.2 * super::police::PROBE_LENGTH,
    }
}

impl Kind {
    fn name(self) -> &'static str {
        match self {
            Kind::Sedan => "sedan",
            Kind::Hatchback => "hatchback",
            Kind::Estate => "estate",
            Kind::Suv => "suv",
            Kind::City => "city",
            Kind::Van => "van",
            Kind::Pickup => "pickup",
            Kind::Truck => "truck",
            Kind::Bus => "bus",
            Kind::Formula => "formula",
            Kind::Gt => "gt",
        }
    }

    /// The colours this kind comes in, weighted.
    fn colours(self) -> &'static [(&'static str, u32)] {
        match self {
            Kind::Sedan | Kind::Hatchback | Kind::Estate | Kind::Suv | Kind::City => &CAR_COLOURS,
            Kind::Van => &VAN_COLOURS,
            Kind::Pickup => &PICKUP_COLOURS,
            Kind::Truck => &TRUCK_COLOURS,
            Kind::Bus => &BUS_COLOURS,
            Kind::Formula => parking::FORMULA_COLOURS,
            Kind::Gt => parking::GT_COLOURS,
        }
    }

    /// Buses and trucks, which need more room in a queue.
    fn is_long(self) -> bool {
        matches!(self, Kind::Truck | Kind::Bus)
    }

    /// Full lock follows the wheelbase. Cars can cut a tighter corner in town, while a
    /// truck or bus still needs room to swing out. The radius is to the vehicle's centre.
    fn driving_body(self) -> super::driving::Body {
        let (length, width) = self.size_m();
        super::driving::Body {
            name: self.name(),
            length,
            width,
            radius: if self.is_long() {
                1.2 * length
            } else {
                (1.05 * length).max(4.0)
            },
        }
    }

    /// Where a rider sits, in metres: ahead of the car's middle, and how high their eyes
    /// are over the road, to look out of the windows of this kind.
    fn seat(self) -> (f64, f64) {
        match self {
            Kind::Sedan => (0.4, 1.15),
            Kind::Hatchback => (0.1, 1.2),
            Kind::Estate => (0.3, 1.15),
            Kind::Suv => (0.25, 1.35),
            Kind::City => (0.05, 1.2),
            Kind::Van => (1.25, 1.42),
            Kind::Pickup => (0.95, 1.28),
            Kind::Truck => (2.7, 1.95),
            Kind::Bus => (3.9, 2.0),
            Kind::Formula => (0.1, 1.02),
            Kind::Gt => (0.1, 1.05),
        }
    }

    /// Width and height at 1:1 of the box a player clicks to get in, or as a spectator to
    /// follow the car: square, so over half the length of a bus or a truck. The spectator
    /// is then handed on to the car's model, which glides where the box jumps.
    fn hitbox(self) -> (f32, f32) {
        match self {
            Kind::Sedan => (2.4, 1.45),
            Kind::Hatchback => (2.4, 1.5),
            Kind::Estate => (2.4, 1.5),
            Kind::Suv => (2.5, 1.7),
            Kind::City => (2.4, 1.5),
            Kind::Van => (2.6, 1.8),
            Kind::Pickup => (2.8, 1.6),
            Kind::Truck => (4.2, 2.7),
            Kind::Bus => (5.2, 2.6),
            Kind::Formula => (2.7, 1.15),
            Kind::Gt => (2.5, 1.35),
        }
    }

    /// Length and width at 1:1, mirrors left out: what the kind's model is built to, what
    /// a stop line's points are placed by and the tests of queues and look-aheads go by.
    const fn size_m(self) -> (f64, f64) {
        match self {
            Kind::Sedan => (4.6, 1.82),
            Kind::Hatchback => (4.0, 1.76),
            Kind::Estate => (4.7, 1.8),
            Kind::Suv => (4.5, 1.86),
            Kind::City => (3.6, 1.65),
            Kind::Van => (4.9, 1.95),
            Kind::Pickup => (5.3, 1.95),
            Kind::Truck => (7.6, 2.4),
            Kind::Bus => (10.0, 2.5),
            Kind::Formula => (5.25, 2.0),
            Kind::Gt => (4.75, 2.0),
        }
    }

    /// The vehicle model this kind is drawn with (`assets/vehicles`).
    fn model(self) -> &'static str {
        match self {
            Kind::Sedan => "car_sedan",
            Kind::Hatchback => "car_hatchback",
            Kind::Estate => "car_estate",
            Kind::Suv => "car_suv",
            Kind::City => "car_city",
            Kind::Van => "car_van",
            Kind::Pickup => "car_pickup",
            Kind::Truck => "car_truck",
            Kind::Bus => "car_bus",
            Kind::Formula => "car_formula",
            Kind::Gt => "car_gt",
        }
    }

    /// How a car of this kind in `colour` looks.
    fn look(self, colour: &'static str) -> Look {
        Look::plain(self.model(), colour_name(colour), colour)
    }
}

/// Every kind of car in each of its colours.
fn all_bodies() -> Vec<(Kind, &'static str)> {
    KINDS
        .iter()
        .flat_map(|&(kind, _)| kind.colours().iter().map(move |(c, _)| (kind, *c)))
        .collect()
}

/// Whether a kind parks on lots, decks and at pumps: lorries and buses have depots.
fn parks(kind: Kind) -> bool {
    !kind.is_long() && !kind.racing()
}

#[cfg(test)]
fn parked_look(h: u64, headroom: f64) -> Option<Look> {
    parked_kind(h, headroom).map(|(kind, colour)| kind.look(colour))
}

fn parked_kind(h: u64, headroom: f64) -> Option<(Kind, &'static str)> {
    let fits: Vec<(Kind, u32)> = KINDS
        .iter()
        .copied()
        .filter(|&(kind, _)| parks(kind))
        .filter(|&(kind, _)| vehicle_models::model(kind.model()).top_m() <= headroom)
        .collect();
    if fits.is_empty() {
        return None;
    }
    let kind = pick(&fits, h);
    Some((kind, pick(kind.colours(), h >> 24)))
}

/// `red` for red concrete.
fn colour_name(block: &str) -> &str {
    block
        .trim_start_matches("minecraft:")
        .trim_end_matches("_concrete")
}

/// The Bedrock entity name of a car body, as the script also puts it together.
fn body_name(kind: Kind, colour: &str) -> String {
    format!("car_{}_{}", kind.name(), colour_name(colour))
}

/// Splits a stretch until no waypoint is more than `MAX_SPAN` from the next and the
/// ground in between is within a block of the straight line, so cars keep to the road.
fn refine(
    a: f64,
    b: f64,
    y_at: &impl Fn(f64) -> f64,
    depth: u32,
    out: &mut Vec<(f64, Stop, Option<i32>)>,
) {
    if depth >= 6 || b - a < 3.0 {
        return;
    }
    let pieces = ((b - a) / MAX_SPAN).ceil() as usize;
    if pieces > 1 {
        let step = (b - a) / pieces as f64;
        for j in 0..pieces {
            let end = a + step * (j + 1) as f64;
            refine(end - step, end, y_at, depth + 1, out);
            if j + 1 < pieces {
                out.push((end, None, None));
            }
        }
        return;
    }
    // The ground under the straight line about every block along it, split where it is
    // furthest off: up a hill that steepens, the middle can be on the line and a car still
    // cut into the road on either side of it.
    let (ya, yb) = (y_at(a), y_at(b));
    let n = (b - a).floor() as usize;
    let (worst, at) = (1..n)
        .map(|i| a + (b - a) * i as f64 / n as f64)
        .map(|s| ((y_at(s) - (ya + (yb - ya) * (s - a) / (b - a))).abs(), s))
        .fold((0.0, (a + b) / 2.0), |m, d| if d.0 > m.0 { d } else { m });
    if worst >= 1.0 {
        refine(a, at, y_at, depth + 1, out);
        out.push((at, None, None));
        refine(at, b, y_at, depth + 1, out);
    }
}

/// The stations with each one's height, and a point on either side of every step the road
/// takes between two of them, both at the step's top. A car's height follows the straight
/// line between points, which across a step cuts into its top block: a car waiting there sat
/// half sunk in the road. Risen to the top before the step, it stands on it.
fn with_steps(
    stations: Vec<(f64, Stop, Option<i32>)>,
    y_at: &impl Fn(f64) -> f64,
) -> Vec<(f64, Stop, Option<i32>, f64)> {
    const PROBE: f64 = 0.25;
    let mut out: Vec<(f64, Stop, Option<i32>, f64)> = Vec::with_capacity(stations.len());
    for (s, stop, cap) in stations {
        let mut y = y_at(s);
        if let Some(&(a, ..)) = out.last() {
            let mut prev = (a, y_at(a));
            let mut t = a + PROBE;
            loop {
                let at = t.min(s);
                let here = y_at(at);
                if here != prev.1 {
                    let top = here.max(prev.1);
                    // A point put in on the way to the next station keeps to its cap, as the
                    // cars bound for it do.
                    match out.last_mut() {
                        Some(last) if prev.0 - last.0 < 0.05 => last.3 = last.3.max(top),
                        _ => out.push((prev.0, None, cap, top)),
                    }
                    if s - at < 0.05 {
                        y = y.max(top);
                    } else {
                        out.push((at, None, cap, top));
                    }
                }
                if at >= s {
                    break;
                }
                prev = (at, here);
                t += PROBE;
            }
        }
        out.push((s, stop, cap, y));
    }
    out
}

/// The stricter of two speed caps.
fn lower(a: Option<i32>, b: Option<i32>) -> Option<i32> {
    match (a, b) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (a, b) => a.or(b),
    }
}

/// Takes the kinks out of a lane: drops a point the offset line folded back over, and
/// rounds sharp corners so cars swing round them rather than turn on the spot, a hairpin
/// on a circle of at least `radius`.
fn tidy(seg: &mut Segment, radius: f64) {
    let dir = |p: &Waypoint, q: &Waypoint| unit(q.x - p.x, q.z - p.z);
    let gap = |p: &Waypoint, q: &Waypoint| (q.x - p.x).hypot(q.z - p.z);
    let turn =
        |pts: &[Waypoint], k: usize| match (dir(&pts[k - 1], &pts[k]), dir(&pts[k], &pts[k + 1])) {
            (Some(a), Some(b)) => (a.0 * b.0 + a.1 * b.1).clamp(-1.0, 1.0).acos().to_degrees(),
            _ => 180.0,
        };
    while let Some(k) = (1..seg.points.len().saturating_sub(1)).find(|&k| {
        let pts = &seg.points;
        pts[k].stop.is_none()
            && turn(pts, k) > 120.0
            && gap(&pts[k - 1], &pts[k]).min(gap(&pts[k], &pts[k + 1])) < 3.0
    }) {
        let gone = seg.points.remove(k);
        seg.arcs.remove(k);
        let kept = &mut seg.points[k];
        kept.cap = lower(kept.cap, gone.cap);
    }

    let (old, old_arcs) = (
        std::mem::take(&mut seg.points),
        std::mem::take(&mut seg.arcs),
    );
    for (k, (&p, &s)) in old.iter().zip(&old_arcs).enumerate() {
        let corner = (k > 0 && k + 1 < old.len() && p.stop.is_none())
            .then(|| {
                let (a, b) = (dir(&old[k - 1], &p)?, dir(&p, &old[k + 1])?);
                let d = (0.45 * gap(&old[k - 1], &p).min(gap(&p, &old[k + 1]))).min(3.0);
                (turn(&old, k) > 40.0 && d >= 0.5).then_some((a, b, d))
            })
            .flatten();
        let Some((a, b, d)) = corner else {
            seg.points.push(p);
            seg.arcs.push(s);
            continue;
        };
        let hairpin = turn(&old, k) > 150.0;
        // A hairpin's legs leave no room to turn between, so it turns round on its own
        // circle from as far back as that reaches, rather than past the tip.
        let d = if hairpin {
            let legs = gap(&old[k - 1], &p).min(gap(&p, &old[k + 1]));
            (0.45 * legs)
                .min(turn_round_reach(0.0, radius) - 1.0)
                .max(d)
        } else {
            d
        };
        // From `d` before the corner to `d` after it.
        let (from, to) = (
            (p.x - a.0 * d, p.z - a.1 * d),
            (p.x + b.0 * d, p.z + b.1 * d),
        );
        let mut points = vec![(from.0, from.1, 0.0)];
        if !hairpin {
            let r = d * 2.0 / 3.0;
            points.extend(curve(
                from,
                (from.0 + a.0 * r, from.1 + a.1 * r),
                (to.0 - b.0 * r, to.1 - b.1 * r),
                to,
            ));
        } else {
            // Short legs leave room only for a tighter circle, one that still ends by the tip.
            let across = ((to.0 - from.0) * -a.1 + (to.1 - from.1) * a.0).abs();
            let mut r = radius;
            while r > 0.5 && turn_round_reach(across, r) > d + 1.0 {
                r -= 0.25;
            }
            points.extend(turn_round(from, a, to, r));
        }
        points.push((to.0, to.1, 1.0));
        for (x, z, t) in points {
            seg.points.push(Waypoint {
                x: (x * 10.0).round() / 10.0,
                z: (z * 10.0).round() / 10.0,
                ..p
            });
            seg.arcs.push(s + d * (2.0 * t - 1.0));
        }
    }
}

/// Points along the cubic curve from `from` to `to` pulled by `c1` and `c2`: one for about
/// every 25 degrees it turns, or every few blocks where it hardly does, none within half a
/// block of the last, and neither end. Each comes with how far along it lies, 0 to 1.
fn curve(from: (f64, f64), c1: (f64, f64), c2: (f64, f64), to: (f64, f64)) -> Vec<(f64, f64, f64)> {
    const FINE: usize = 128;
    let at = |t: f64| {
        let u = 1.0 - t;
        let bez = |p0: f64, p1: f64, p2: f64, p3: f64| {
            u * u * u * p0 + 3.0 * u * u * t * p1 + 3.0 * u * t * t * p2 + t * t * t * p3
        };
        (bez(from.0, c1.0, c2.0, to.0), bez(from.1, c1.1, c2.1, to.1))
    };
    let gap = |p: (f64, f64), q: (f64, f64)| (p.0 - q.0).hypot(p.1 - q.1);
    let mut out = Vec::new();
    let (mut last, mut was) = (from, from);
    let mut heading: Option<(f64, f64)> = None;
    let (mut turned, mut run) = (0.0, 0.0);
    for k in 1..FINE {
        let t = k as f64 / FINE as f64;
        let p = at(t);
        run += gap(p, was);
        if let Some(h) = unit(p.0 - was.0, p.1 - was.1) {
            if let Some(g) = heading {
                turned += (g.0 * h.0 + g.1 * h.1).clamp(-1.0, 1.0).acos().to_degrees();
            }
            heading = Some(h);
        }
        was = p;
        if (turned >= 25.0 || run >= 4.0) && gap(p, last) >= 0.5 && gap(p, to) >= 0.5 {
            out.push((p.0, p.1, t));
            (last, turned, run) = (p, 0.0, 0.0);
        }
    }
    out
}

/// Slows a car after a turn to less than a step per point, since a point it reaches in
/// one step is passed without turning towards it and its turn adds to the next.
fn pace(seg: &mut Segment) {
    for k in 2..seg.points.len() {
        let (a, b, c) = (seg.points[k - 2], seg.points[k - 1], seg.points[k]);
        let (Some(into), Some(out)) = (unit(b.x - a.x, b.z - a.z), unit(c.x - b.x, c.z - b.z))
        else {
            continue;
        };
        if into.0 * out.0 + into.1 * out.1 > 30.0_f64.to_radians().cos() {
            continue;
        }
        let room = ((c.x - b.x).hypot(c.z - b.z) * 950.0) as i32;
        let cap = room.max(100);
        if cap < seg.speed {
            seg.points[k].cap = lower(c.cap, Some(cap));
        }
    }
}

/// Lengths in blocks that decide how cars use dead ends.
#[derive(Clone, Copy)]
struct Reach {
    /// A dead end shorter than this is no way on.
    stub: f64,
    /// A network of roads shorter than this in all carries no cars.
    scrap: f64,
    /// Smallest radius a car turns round on.
    turn_round: f64,
}

/// Where each lane may go on from its end: any lane leaving that junction but the way
/// back, or the way back at a dead end. With nowhere to go, as off the edge of the area,
/// the car leaves.
fn link(
    segments: &mut [Segment],
    lanes: &[Lane],
    world: &XZBBox,
    reach: Reach,
    speed_at: impl Fn(f64) -> i32,
) {
    let usable = |s: &Segment| s.points.len() >= 2;
    let mut starting: FnvHashMap<u64, Vec<usize>> = FnvHashMap::default();
    for (i, lane) in lanes.iter().enumerate() {
        if usable(&segments[i]) {
            starting.entry(lane.nodes[0].id).or_default().push(i);
        }
    }
    // Any lane of the same piece going the other way.
    let goes_back = |i: usize, j: usize| {
        lanes[i].piece == lanes[j].piece && lanes[i].backward != lanes[j].backward
    };
    // A road's lanes all start at the same node, and a car keeps to the nearest one of each.
    let keep_to_nearest = |i: usize, mut next: Vec<usize>| {
        let from = segments[i].points.last().map_or((0.0, 0.0), |p| (p.x, p.z));
        let gap = |j: usize| {
            segments[j]
                .points
                .first()
                .map_or(f64::MAX, |p| (p.x - from.0).hypot(p.z - from.1))
        };
        next.sort_by(|&a, &b| gap(a).total_cmp(&gap(b)));
        let mut seen: Vec<(usize, bool)> = Vec::new();
        next.retain(|&j| {
            let road = (lanes[j].piece, lanes[j].backward);
            !seen.contains(&road) && {
                seen.push(road);
                true
            }
        });
        next
    };
    let ways_on: Vec<Vec<usize>> = lanes
        .iter()
        .enumerate()
        .map(|(i, lane)| {
            let end = lane.nodes[lane.nodes.len() - 1].id;
            let mut next: Vec<usize> = keep_to_nearest(
                i,
                starting
                    .get(&end)
                    .into_iter()
                    .flatten()
                    .copied()
                    .filter(|&j| !goes_back(i, j))
                    .collect(),
            );
            if next.is_empty() && segments[i].turns_back {
                next.extend(lane.reverse.filter(|&r| usable(&segments[r])));
            }
            next
        })
        .collect();
    let length = |s: &Segment| s.arcs.last().unwrap_or(&0.0) - s.arcs.first().unwrap_or(&0.0);
    // Never the lane up to a level crossing, however short: its stops are not to be skipped.
    let short: Vec<bool> = segments
        .iter()
        .map(|s| length(s) < SHORT_LANE && s.crossing.is_none())
        .collect();
    // Measured before any lane is bent round into its way back, which lengthens it.
    for s in segments.iter_mut() {
        s.stub = s.turns_back && length(s) < reach.stub;
    }
    let stub: Vec<bool> = segments.iter().map(|s| s.stub).collect();
    for i in 0..lanes.len() {
        // A lane too short to drive is part of its junction: cars cross it onto the ones after.
        let mut next = Vec::new();
        let mut through_short = false;
        let mut todo: Vec<(usize, u32)> = ways_on[i].iter().map(|&j| (j, 0)).collect();
        while let Some((j, depth)) = todo.pop() {
            if short[j] && depth < 3 && !ways_on[j].is_empty() {
                through_short = true;
                todo.extend(
                    ways_on[j]
                        .iter()
                        .filter(|&&k| k != i && !goes_back(i, k))
                        .map(|&k| (k, depth + 1)),
                );
            } else if !next.contains(&j) {
                next.push(j);
            }
        }
        // In and straight back out of a stub would spin the car round at the junction.
        if next.iter().any(|&j| !stub[j]) {
            next.retain(|&j| !stub[j]);
        }
        // How far on the lanes after this one may begin: across a junction, or the tracks.
        let across = if segments[i].crossing.is_some() {
            LEVEL_CROSSING_REACH
        } else {
            CROSSING_REACH
        };
        let entries: Vec<(usize, Option<(usize, f64)>)> = next
            .iter()
            .map(|&j| (j, entry(&segments[i].points, &segments[j].points, across)))
            .collect();
        let forward: Vec<(usize, usize)> = entries
            .iter()
            .filter_map(|&(j, e)| e.map(|(e, _)| (j, e)))
            .collect();
        let turns = match entries.as_slice() {
            // The only way on, and a sharp one: the lane itself bends round into it.
            &[(j, e)] if e.is_none_or(|(_, turn)| turn > SHARP_DEG) => {
                if bend_into(segments, i, j, world, reach.turn_round, &speed_at) {
                    let e = entry(&segments[i].points, &segments[j].points, across);
                    vec![(j, e.map_or(0, |(e, _)| e))]
                } else {
                    forward
                }
            }
            // Every way on is too sharp to drive onto: bend round into the gentlest of them
            // rather than turn on the spot.
            _ if forward.is_empty() => {
                let gentlest = next.iter().copied().min_by(|&p, &q| {
                    sharpness(segments, i, p).total_cmp(&sharpness(segments, i, q))
                });
                match gentlest {
                    Some(j) if bend_into(segments, i, j, world, reach.turn_round, &speed_at) => {
                        let e = entry(&segments[i].points, &segments[j].points, across);
                        vec![(j, e.map_or(0, |(e, _)| e))]
                    }
                    _ => entries.iter().map(|&(j, _)| (j, 0)).collect(),
                }
            }
            _ => forward,
        };
        let seg = &segments[i];
        let crossing = |lane: usize, entry: usize| {
            let (a, b) = (seg.points.last(), segments[lane].points.get(entry));
            (seg.into_junction || through_short)
                && a.zip(b)
                    .is_some_and(|(a, b)| (b.x - a.x).hypot(b.z - a.z) <= across)
        };
        let turns: Vec<Turn> = turns
            .into_iter()
            .map(|(lane, entry)| Turn {
                lane,
                entry,
                crossing: crossing(lane, entry),
            })
            .collect();
        segments[i].next = turns;
    }

    // A piece of road cut off from the rest, in a car park or behind a gate, leaves a car
    // nothing to do but go round and round: there is no way on anywhere in it.
    let mut root: Vec<usize> = (0..segments.len()).collect();
    fn find(root: &mut [usize], mut k: usize) -> usize {
        while root[k] != k {
            root[k] = root[root[k]];
            k = root[k];
        }
        k
    }
    for (i, seg) in segments.iter().enumerate() {
        for t in &seg.next {
            let (a, b) = (find(&mut root, i), find(&mut root, t.lane));
            root[a] = b;
        }
    }
    let mut driven: FnvHashMap<usize, f64> = FnvHashMap::default();
    for (i, seg) in segments.iter().enumerate() {
        *driven.entry(find(&mut root, i)).or_default() += length(seg);
    }
    // Unless it runs off the area, where it goes on into roads left out.
    let near =
        |v: f64, lo: i32, hi: i32| v < lo as f64 + EDGE_REACH || v > (hi + 1) as f64 - EDGE_REACH;
    // A drawn outline's edge counts too: roads are cut there as at the rectangle's.
    let r = EDGE_REACH.ceil() as i32;
    let off_outline = |p: &Waypoint| {
        let (x, z) = (p.x.floor() as i32, p.z.floor() as i32);
        world.outline().is_some() && !world.covers_rect(x - r, z - r, x + r, z + r)
    };
    let at_edge = |p: &Waypoint| {
        near(p.x, world.min_x(), world.max_x())
            || near(p.z, world.min_z(), world.max_z())
            || off_outline(p)
    };
    let mut open: FnvHashSet<usize> = FnvHashSet::default();
    for (i, seg) in segments.iter().enumerate() {
        if seg.points.first().is_some_and(at_edge) || seg.points.last().is_some_and(at_edge) {
            open.insert(find(&mut root, i));
        }
    }
    for (i, seg) in segments.iter_mut().enumerate() {
        let network = find(&mut root, i);
        // Both ways along each road.
        if !open.contains(&network) && driven[&network] < 2.0 * reach.scrap {
            seg.next.clear();
        }
    }
}

/// The first point of lane `to` a car at the end of `from` can drive to without turning
/// round: ahead of it, within `reach`, and not so far round that the lane then leads
/// back. Also how far the car turns in all, in degrees.
fn entry(from: &[Waypoint], to: &[Waypoint], reach: f64) -> Option<(usize, f64)> {
    let (&end, rest) = from.split_last()?;
    let heading = rest
        .iter()
        .rev()
        .find_map(|p| unit(end.x - p.x, end.z - p.z))?;
    let turn =
        |a: (f64, f64), b: (f64, f64)| (a.0 * b.0 + a.1 * b.1).clamp(-1.0, 1.0).acos().to_degrees();
    let fits = |e: usize, room: f64| {
        let (dx, dz) = (to[e].x - end.x, to[e].z - end.z);
        let far = dx.hypot(dz);
        let leg = unit(dx, dz).filter(|_| far >= room && far <= reach)?;
        let onto = turn(heading, leg);
        let on = to
            .get(e + 1)
            .and_then(|n| unit(n.x - to[e].x, n.z - to[e].z))
            .map_or(0.0, |on| turn(leg, on));
        (onto < 90.0 && on <= 90.0 && onto + on <= ENTRY_TURN_DEG).then_some((e, onto + on))
    };
    // Preferably a step or more away, so the car turns onto it before turning on.
    (0..to.len())
        .find_map(|e| fits(e, 1.0))
        .or_else(|| (0..to.len()).find_map(|e| fits(e, 0.0)))
}

/// How far round, in degrees, lane `j` starts off from the way lane `i` ends.
fn sharpness(segments: &[Segment], i: usize, j: usize) -> f64 {
    let heading = |p: &[Waypoint]| {
        p.windows(2)
            .find_map(|w| unit(w[1].x - w[0].x, w[1].z - w[0].z))
    };
    let mut end = segments[i].points.clone();
    end.reverse();
    match (heading(&end), heading(&segments[j].points)) {
        (Some(a), Some(b)) => (-a.0 * b.0 - a.1 * b.1)
            .clamp(-1.0, 1.0)
            .acos()
            .to_degrees(),
        _ => 180.0,
    }
}

/// Extends lane `i` along a curve that leaves it straight on and meets lane `j` going its
/// way, for a turn too sharp to take on the spot. False, with the lane as it was, where
/// the curve would leave the area.
fn bend_into(
    segments: &mut [Segment],
    i: usize,
    j: usize,
    world: &XZBBox,
    radius: f64,
    speed_at: impl Fn(f64) -> i32,
) -> bool {
    let seg = &segments[i];
    let Some((&a, rest)) = seg.points.split_last() else {
        return false;
    };
    let Some(h) = rest.iter().rev().find_map(|p| unit(a.x - p.x, a.z - p.z)) else {
        return false;
    };
    let to = &segments[j].points;
    let along = |k: usize| {
        let (p, q) = if k + 1 < to.len() {
            (to[k], to[k + 1])
        } else {
            (to[k.saturating_sub(1)], to[k])
        };
        unit(q.x - p.x, q.z - p.z)
    };
    let Some(out) = along(0) else {
        return false;
    };
    let turn = (h.0 * out.0 + h.1 * out.1)
        .clamp(-1.0, 1.0)
        .acos()
        .to_degrees();
    // Turning round starts early enough that its loop ends about where the lane does.
    let (a, h, keep, held) = if turn > 150.0 {
        let b = to[0];
        let gap = ((b.x - a.x) * -h.1 + (b.z - a.z) * h.0).abs();
        let first = seg.arcs.first().copied().unwrap_or(0.0);
        let last = seg.arcs.last().copied().unwrap_or(0.0);
        let shift = (turn_round_reach(gap, radius) - 1.0).clamp(0.0, (last - first - 0.5).max(0.0));
        let at = last - shift;
        let k = seg
            .arcs
            .partition_point(|&s| s < at)
            .clamp(1, seg.points.len() - 1);
        let (p, q) = (seg.points[k - 1], seg.points[k]);
        let span = seg.arcs[k] - seg.arcs[k - 1];
        let t = if span > 0.0 {
            ((at - seg.arcs[k - 1]) / span).clamp(0.0, 1.0)
        } else {
            1.0
        };
        let start = Waypoint {
            x: p.x + (q.x - p.x) * t,
            y: p.y + (q.y - p.y) * t,
            z: p.z + (q.z - p.z) * t,
            stop: None,
            holds: Holds::All,
            cap: q.cap,
        };
        (
            start,
            unit(q.x - p.x, q.z - p.z).unwrap_or(h),
            Some((k, at)),
            // A stop line on the part cut off moves to where the turn starts, for everyone.
            seg.points[k..].iter().find_map(|p| p.stop),
        )
    } else {
        (a, h, None, None)
    };
    let (meet, out, onto_meet) = if turn > 150.0 {
        // Turning round: alongside, then up the far side to where the lane starts.
        let b = to[0];
        let back = ((b.x - a.x) * out.0 + (b.z - a.z) * out.1).clamp(0.0, 30.0);
        let meet = (b.x - out.0 * back, b.y, b.z - out.1 * back);
        (meet, out, back > 0.5)
    } else {
        // Onto the lane where there is room to swing round and arrive going its way.
        let k = (0..to.len())
            .find(|&k| {
                let (dx, dz) = (to[k].x - a.x, to[k].z - a.z);
                dx.hypot(dz) >= 3.0 && along(k).is_some_and(|o| dx * o.0 + dz * o.1 > 0.0)
            })
            .unwrap_or(to.len() - 1);
        let Some(out) = along(k) else {
            return false;
        };
        ((to[k].x, to[k].y, to[k].z), out, false)
    };
    let cap = speed_at((70.0 - 0.6 * turn).max(U_TURN_KMH));
    let cap = (cap < seg.speed).then_some(cap);
    let mut points = if turn > 150.0 {
        turn_round((a.x, a.z), h, (meet.0, meet.2), radius)
    } else {
        // Control points two thirds of the gap out.
        let reach = ((meet.0 - a.x).hypot(meet.2 - a.z) * 2.0 / 3.0).clamp(1.0, 5.0);
        curve(
            (a.x, a.z),
            (a.x + h.0 * reach, a.z + h.1 * reach),
            (meet.0 - out.0 * reach, meet.2 - out.1 * reach),
            (meet.0, meet.2),
        )
    };
    if onto_meet {
        points.push((meet.0, meet.2, 1.0));
    }
    // Where the lane is cut short, the turn round starts on a point of its own.
    if keep.is_some() {
        points.insert(0, (a.x, a.z, 0.0));
    }
    let mut along = keep.map_or(seg.arcs.last().copied().unwrap_or(0.0), |(_, at)| at);
    let mut was = (a.x, a.z);
    let mut added = Vec::new();
    for (x, z, t) in points {
        if !world.contains(&XZPoint::new(x.floor() as i32, z.floor() as i32)) {
            return false;
        }
        along += (x - was.0).hypot(z - was.1);
        was = (x, z);
        let p = Waypoint {
            x: (x * 10.0).round() / 10.0,
            y: a.y + (meet.1 - a.y) * t,
            z: (z * 10.0).round() / 10.0,
            stop: None,
            holds: Holds::All,
            cap,
        };
        added.push((p, along));
    }
    if let Some((first, _)) = added.first_mut() {
        first.stop = first.stop.or(held);
    }
    let seg = &mut segments[i];
    if let Some((k, _)) = keep {
        seg.points.truncate(k);
        seg.arcs.truncate(k);
    }
    for (p, s) in added {
        seg.points.push(p);
        seg.arcs.push(s);
    }
    true
}

/// Radius, swing out and the run while swinging out of a turn round between lanes `gap`
/// apart, on a circle of at least `radius`.
fn turn_round_shape(gap: f64, radius: f64) -> (f64, f64, f64) {
    let r = radius.max(gap / 2.0);
    let swing = r - gap / 2.0;
    // Long enough that swinging out barely turns the car the wrong way first.
    let run = if swing > 0.25 {
        (3.0 * swing).max(1.5)
    } else {
        0.0
    };
    (r, swing, run)
}

/// How far ahead of its start a turn round between lanes `gap` apart reaches.
fn turn_round_reach(gap: f64, radius: f64) -> f64 {
    let (r, _, run) = turn_round_shape(gap, radius);
    run + r
}

/// Points round a dead end from `a`, heading `h`, onto the way back at `meet`, neither end
/// included, each with how far along it lies, 0 to 1: a half circle of at least `radius`
/// round the middle of the road. Where the lanes lie closer than that, the car first
/// swings out to its own side to make room.
fn turn_round(a: (f64, f64), h: (f64, f64), meet: (f64, f64), radius: f64) -> Vec<(f64, f64, f64)> {
    let across = (meet.0 - a.0) * -h.1 + (meet.1 - a.1) * h.0;
    let n = if across >= 0.0 {
        (-h.1, h.0)
    } else {
        (h.1, -h.0)
    };
    let gap = across.abs();
    let (r, swing, run) = turn_round_shape(gap, radius);
    let at = |along: f64, side: f64| {
        (
            a.0 + h.0 * along + n.0 * side,
            a.1 + h.1 * along + n.1 * side,
        )
    };
    let bend = |from, c1, c2, to| curve(from, c1, c2, to).into_iter().map(|(x, z, _)| (x, z));
    let mut path = vec![a];
    if run > 0.0 {
        path.extend(bend(
            a,
            at(run / 2.0, 0.0),
            at(run / 2.0, -swing),
            at(run, -swing),
        ));
    }
    const ARC_STEPS: usize = 8;
    for k in 0..=ARC_STEPS {
        let t = std::f64::consts::PI * k as f64 / ARC_STEPS as f64;
        path.push(at(run + r * t.sin(), gap / 2.0 - r * t.cos()));
    }
    if run > 0.0 {
        path.extend(bend(
            at(run, gap + swing),
            at(run / 2.0, gap + swing),
            at(run / 2.0, gap),
            at(0.0, gap),
        ));
    }
    path.push(meet);
    path.dedup_by(|p, q| (p.0 - q.0).hypot(p.1 - q.1) < 0.5);
    let gap_to = |p: (f64, f64), q: (f64, f64)| (q.0 - p.0).hypot(q.1 - p.1);
    let total: f64 = path.windows(2).map(|w| gap_to(w[0], w[1])).sum();
    let mut along = 0.0;
    let mut out = Vec::new();
    for k in 1..path.len().saturating_sub(1) {
        along += gap_to(path[k - 1], path[k]);
        out.push((path[k].0, path[k].1, along / total.max(1e-9)));
    }
    out
}

/// Spreads cars over every lane by how busy its road is, thinning them all evenly when
/// the area would hold more than `MAX_CARS`.
fn place_cars(segments: &[Segment], scale: f64) -> Vec<Car> {
    let length = |s: &Segment| {
        s.arcs.last().copied().unwrap_or(0.0) - s.arcs.first().copied().unwrap_or(0.0)
    };
    let wanted: f64 = segments
        .iter()
        .filter(|s| s.carries_cars())
        .map(|s| length(s) / scale * s.density)
        .sum();
    let thin = if wanted > MAX_CARS as f64 {
        MAX_CARS as f64 / wanted
    } else {
        1.0
    };
    let mut cars = Vec::new();
    let mut owed = 0.5;
    for (i, seg) in segments.iter().enumerate() {
        if !seg.carries_cars() {
            continue;
        }
        let len = length(seg);
        owed += len / scale * seg.density * thin;
        let n = owed.floor() as usize;
        owed -= n as f64;
        for j in 0..n {
            if cars.len() >= MAX_CARS {
                return cars;
            }
            let s = seg.arcs[0] + len * (j as f64 + 0.5) / n as f64;
            let target = seg
                .arcs
                .partition_point(|&a| a <= s)
                .clamp(1, seg.points.len() - 1);
            let (a, b) = (seg.points[target - 1], seg.points[target]);
            let span = seg.arcs[target] - seg.arcs[target - 1];
            let t = if span > 0.0 {
                ((s - seg.arcs[target - 1]) / span).clamp(0.0, 1.0)
            } else {
                0.0
            };
            let roll = hash(i as u64, j as u64);
            let kind = pick(&KINDS, roll);
            let colours = kind.colours();
            cars.push(Car {
                segment: i,
                target,
                pos: (
                    a.x + (b.x - a.x) * t,
                    a.y + (b.y - a.y) * t,
                    a.z + (b.z - a.z) * t,
                ),
                kind,
                colour: pick(colours, roll >> 16),
                // From 12 % under the lane speed to 12 % over it.
                pace: PACE.0 + ((roll >> 40) % (PACE.1 - PACE.0 + 1) as u64) as i32,
            });
        }
    }
    cars
}

/// Where new cars can join the traffic: every lane's spots as far apart as its cars are in
/// full traffic, each at a point of the lane, so the count around a player is what the roads
/// there should hold however thin the placed cars had to be spread.
fn spots(segments: &[Segment], scale: f64) -> BTreeMap<(i32, i32), Vec<(usize, usize)>> {
    let mut grid: BTreeMap<(i32, i32), Vec<(usize, usize)>> = BTreeMap::new();
    let mut owed = 0.5;
    for (i, seg) in segments.iter().enumerate() {
        if !seg.carries_cars() {
            continue;
        }
        let (first, last) = (seg.arcs[0], seg.arcs[seg.arcs.len() - 1]);
        let len = last - first;
        owed += len / scale * seg.density;
        let n = owed.floor() as usize;
        owed -= n as f64;
        let mut was = None;
        for j in 0..n {
            let s = first + len * (j as f64 + 0.5) / n as f64;
            let point = seg
                .arcs
                .partition_point(|&a| a <= s)
                .clamp(1, seg.points.len() - 1)
                - 1;
            if was == Some(point) {
                continue;
            }
            was = Some(point);
            let p = seg.points[point];
            let cell = (
                (p.x / SPOT_CELL).floor() as i32,
                (p.z / SPOT_CELL).floor() as i32,
            );
            grid.entry(cell).or_default().push((i, point));
        }
    }
    grid
}

/// Display entities are drawn out to 64 blocks times this, and sent out to 160 blocks.
const VIEW_RANGE: f32 = 3.0;

#[cfg(test)]
mod tests {
    use super::*;

    /// Up a road that climbs in two steep pitches with level ground between, the middle of
    /// the stretch is on the straight line; the waypoints still keep the line within a
    /// block of the road all along, so a car neither cuts into it nor goes dark there.
    #[test]
    fn waypoints_keep_to_a_road_that_climbs_in_pitches() {
        let y_at = |s: f64| match s {
            s if s < 6.0 => 65.0,
            s if s < 14.0 => 70.0,
            _ => 75.0,
        };
        assert_eq!(y_at(10.0), (y_at(0.0) + y_at(20.0)) / 2.0);
        let mut out = Vec::new();
        refine(0.0, 20.0, &y_at, 0, &mut out);
        let mut at = vec![0.0];
        at.extend(out.iter().map(|o| o.0));
        at.push(20.0);
        for pair in at.windows(2) {
            let (a, b) = (pair[0], pair[1]);
            if b - a < 3.0 {
                continue;
            }
            let n = (b - a).floor() as usize;
            for i in 1..n {
                let s = a + (b - a) * i as f64 / n as f64;
                let line = y_at(a) + (y_at(b) - y_at(a)) * (s - a) / (b - a);
                assert!((y_at(s) - line).abs() < 1.0, "{a}..{b} at {s}: {at:?}");
            }
        }
    }

    /// A car between two waypoints rides the straight line; across a step it never cuts
    /// into the higher block, up the step or down it.
    #[test]
    fn a_car_never_sinks_into_a_step() {
        for (lo, hi) in [(65.0, 66.0), (66.0, 65.0)] {
            let y_at = |s: f64| if s < 6.3 { lo } else { hi };
            let stations = vec![(0.0, None, None), (4.0, None, None), (10.0, None, None)];
            let points = with_steps(stations, &y_at);
            for pair in points.windows(2) {
                let (a, ya, b, yb) = (pair[0].0, pair[0].3, pair[1].0, pair[1].3);
                assert!(b > a, "{points:?}");
                for i in 0..=20 {
                    let s = a + (b - a) * f64::from(i) / 20.0;
                    let line = ya + (yb - ya) * (s - a) / (b - a);
                    assert!(
                        line >= y_at(s) - 1e-9,
                        "{lo}->{hi} at {s}: {line} {points:?}"
                    );
                }
            }
            // The stations themselves are kept, at the ground's height where flat.
            assert_eq!(points.first().map(|p| p.3), Some(lo));
            assert_eq!(points.last().map(|p| p.3), Some(hi));
        }
        // The points put in at a step keep to the cap of the station they lead to.
        let y_at = |s: f64| if s < 6.3 { 65.0 } else { 66.0 };
        let stations = vec![
            (0.0, None, None),
            (4.0, None, None),
            (10.0, None, Some(300)),
        ];
        let points = with_steps(stations, &y_at);
        assert!(points.len() > 3, "{points:?}");
        for p in &points[2..] {
            assert_eq!(p.2, Some(300), "{points:?}");
        }
        assert_eq!(points[1].2, None);
    }

    fn node(id: u64, x: i32, z: i32, tags: &[(&str, &str)]) -> ProcessedNode {
        ProcessedNode {
            id,
            tags: tags
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
            x,
            z,
        }
    }

    fn road(id: u64, nodes: Vec<ProcessedNode>, extra: &[(&str, &str)]) -> ProcessedElement {
        let mut tags: HashMap<String, String> = extra
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        tags.entry("highway".into()).or_insert("residential".into());
        ProcessedElement::Way(ProcessedWay { id, nodes, tags })
    }

    fn world() -> XZBBox {
        XZBBox::rect_from_min_max(-2000, -2000, 2000, 2000).unwrap()
    }

    fn flat(_: &ProcessedWay, _: i32, _: i32) -> i32 {
        64
    }

    fn open(_: i32, _: i32) -> bool {
        false
    }

    #[test]
    fn a_wide_road_gets_a_lane_for_each_of_its_lanes() {
        let tagged = |tags: &[(&str, &str)], half: i32, oneway: i8| {
            let way = road(
                5,
                vec![node(1, 0, 0, &[]), node(2, 100, 0, &[])],
                &[&[("highway", "primary")], tags].concat(),
            );
            let ProcessedElement::Way(way) = &way else {
                unreachable!()
            };
            lanes_each_way(way, half, oneway)
        };
        // A wide one-way avenue, a two-way road with lanes each way, and the plain cases.
        assert_eq!(tagged(&[("lanes", "4")], 7, 1), (4, 0));
        assert_eq!(tagged(&[("lanes", "4")], 7, -1), (0, 4));
        assert_eq!(tagged(&[("lanes", "4")], 7, 0), (2, 2));
        assert_eq!(tagged(&[("lanes", "3")], 7, 0), (2, 1));
        assert_eq!(tagged(&[("lanes", "2")], 5, 0), (1, 1));
        assert_eq!(tagged(&[("lanes", "1")], 5, 1), (1, 0));
        // Tags that ask for more than the road has room for get what fits.
        assert_eq!(tagged(&[("lanes", "6")], 2, 1), (1, 0));
        assert_eq!(tagged(&[("lanes", "8")], 16, 1), (MAX_LANES, 0));
        assert_eq!(
            tagged(
                &[
                    ("lanes", "5"),
                    ("lanes:forward", "3"),
                    ("lanes:backward", "2")
                ],
                9,
                0
            ),
            (3, 2)
        );

        // A one-way road's lanes spread across it, with none on the kerb.
        let offsets: Vec<f64> = (0..3).map(|k| lane_offset(5, 3, k, false)).collect();
        assert!(offsets[0] < 0.0 && offsets[1].abs() < 0.01 && offsets[2] > 0.0);
        assert!(offsets[2] + CAR_HALF_WIDTH < 5.5);
        for pair in offsets.windows(2) {
            assert!(pair[1] - pair[0] >= f64::from(MIN_LANE_WIDTH));
        }
        // A single lane on a two-way road keeps its place, and one on a one-way road the middle.
        assert_eq!(lane_offset(5, 1, 0, true), 3.0);
        assert_eq!(lane_offset(5, 1, 0, false), 0.0);
    }

    #[test]
    fn a_one_way_fork_arm_keeps_cars_on_its_centreline() {
        for sign in ["yes", "-1"] {
            let way = road(
                7,
                vec![node(1, 0, 10, &[]), node(2, 120, 10, &[])],
                &[("lanes", "2"), ("oneway", sign)],
            );
            let arms = std::iter::once((7, None)).collect();
            let net = CarNetwork::build_with_heads(
                &[way],
                1.0,
                false,
                false,
                None,
                None,
                None,
                &arms,
                &world(),
                flat,
                open,
            );
            assert_eq!(net.segments.len(), 1);
            let lane = &net.segments[0].points;
            assert!(lane.iter().all(|p| (p.z - 10.5).abs() < 0.01));
            assert_eq!(lane[0].x < lane[lane.len() - 1].x, sign == "yes");
        }
    }

    #[test]
    fn parallel_lanes_take_turns_entering_a_single_fork_arm() {
        let tags = [
            ("highway", "primary"),
            ("oneway", "yes"),
            ("lanes", "2"),
            ("width", "8"),
        ];
        let ways = [
            road(1, vec![node(1, 0, 0, &[]), node(2, 60, 0, &[])], &tags),
            road(2, vec![node(2, 60, 0, &[]), node(3, 80, 0, &[])], &tags),
            road(3, vec![node(3, 80, 0, &[]), node(4, 280, 0, &[])], &tags),
        ];
        let build =
            |roads: &[ProcessedElement], arms: &_, height: fn(&ProcessedWay, i32, i32) -> i32| {
                CarNetwork::build_with_heads(
                    roads,
                    1.0,
                    false,
                    false,
                    None,
                    None,
                    None,
                    arms,
                    &world(),
                    height,
                    open,
                )
            };
        let ordinary = build(&ways, &FnvHashMap::default(), flat);
        assert_eq!(ordinary.segments.len(), 6);
        assert!(ordinary.segments.iter().all(|s| !s.merge_entry));
        assert!(!ordinary.storage_function().contains("j:2b"));
        let arms = [(2, None)].into_iter().collect();
        let fork = build(&ways, &arms, flat);
        assert_eq!(fork.segments.len(), 5);
        let data = fork.bedrock_data();
        for (i, seg) in fork.segments.iter().enumerate() {
            assert_eq!(seg.merge_entry, seg.way == 2);
            assert_eq!(
                data["lanes"][i]["merge"].as_f64(),
                (seg.way == 2).then_some(MERGE_GAP)
            );
            if seg.way == 1 {
                assert!(seg.points.last().unwrap().x < 58.0);
                assert_eq!(seg.next.len(), 1);
                assert!(fork.segments[seg.next[0].lane].merge_entry);
            }
        }
        assert_eq!(fork.storage_function().matches("j:2b,gk:1b").count(), 2);

        // A steep approach must keep its last road step. The first point
        // ahead, where a car looks for the other, must still be close.
        let slope = build(
            &ways,
            &arms,
            |w, x, _| if w.id == 1 { (60 - x) / 2 } else { 0 },
        );
        for lane in slope.segments.iter().filter(|s| s.way == 1) {
            let end = lane.points.last().unwrap();
            assert!(end.x >= 60.0);
            let turn = &lane.next[0];
            let target = &slope.segments[turn.lane].points[turn.entry];
            assert!(target.x > end.x && (target.x - end.x).hypot(target.z - end.z) < MERGE_GAP);
        }

        // A short approach must not disappear as a side effect of moving its stop.
        let mut split = ways.to_vec();
        split[0] = road(1, vec![node(5, 54, 0, &[]), node(2, 60, 0, &[])], &tags);
        split.push(road(
            4,
            vec![node(1, 0, 0, &[]), node(5, 54, 0, &[])],
            &tags,
        ));
        let short = build(&split, &arms, flat);
        for lane in short.segments.iter().filter(|s| s.way == 4) {
            assert_eq!(short.segments[lane.next[0].lane].way, 1);
        }
    }

    #[test]
    fn cars_waiting_at_the_same_merge_do_not_block_the_exit_queue() {
        let tags = [("oneway", "yes"), ("lanes", "2"), ("width", "16")];
        let ways = [
            road(1, vec![node(1, -300, 0, &[]), node(2, 60, 0, &[])], &tags),
            road(2, vec![node(2, 60, 0, &[]), node(3, 100, 0, &[])], &tags),
        ];
        let net = CarNetwork::build_with_heads(
            &ways,
            3.0,
            false,
            false,
            None,
            None,
            None,
            &[(2, None)].into_iter().collect(),
            &world(),
            |w, x, _| {
                if w.id == 1 {
                    ((60 - x) / 2).min(6)
                } else {
                    i32::from(x >= 65)
                }
            },
            open,
        );
        // A step on the way out puts the first backward queue probe
        // within reach of both cars still standing at the gate.
        let probe = LOOK[0].1 * net.size;
        let exit = net.segments.iter().position(|s| s.merge_entry).unwrap();
        let approaches: Vec<_> = net.segments.iter().filter(|s| s.way == 1).collect();
        assert_eq!(approaches.len(), 2);
        for lane in approaches {
            let turn = &lane.next[0];
            assert_eq!(turn.lane, exit);
            assert!(net.gate(turn).contains("gb:1b"));
            let start = lane.points.last().unwrap();
            let target = net.segments[exit].points[turn.entry];
            let gap = (target.x - probe - start.x).hypot(target.z - start.z);
            assert!(gap.hypot(target.y - start.y) < probe);
        }
        let at = net
            .look_functions(false)
            .into_iter()
            .find(|(path, _)| path.ends_with("cars/gate_at.mcfunction"))
            .unwrap()
            .1;
        let (marked, queue) = at.split_once("run function arnis:cars/gate_queue").unwrap();
        let (before, after) = marked.split_once("run tag @s add arnis.car.way").unwrap();
        // Already entering traffic still holds the gate. Only other
        // waiters for this lane are removed before the queue is checked.
        assert!(before.contains("tag=!arnis.car.gate"));
        let peers = after
            .lines()
            .find(|line| line.contains("tag=arnis.car.gate"))
            .unwrap();
        assert!(peers.starts_with("$execute if data entity @s data{j:2b}"));
        assert!(peers.ends_with("nbt={data:{s:$(s),j:2b}}] remove arnis.car.way"));
        let reach = |line: &str| {
            line.split_once("distance=..")
                .unwrap()
                .1
                .split([',', ']'])
                .next()
                .unwrap()
                .parse::<f64>()
                .unwrap()
        };
        assert_eq!(reach(peers), reach(queue));
    }

    #[test]
    fn a_turn_does_not_cut_off_the_bottom_of_a_fork_ramp() {
        let junction = node(2, 20, 10, &[("highway", "traffic_signals")]);
        for sign in ["yes", "-1"] {
            let tags = [("lanes", "2"), ("oneway", sign)];
            let ways = [
                road(7, vec![node(1, 0, 10, &[]), junction.clone()], &tags),
                road(8, vec![node(3, 0, 17, &[]), junction.clone()], &tags),
                road(
                    9,
                    vec![junction.clone(), node(4, 100, 10, &[])],
                    &[("lanes", "4"), ("oneway", sign)],
                ),
            ];
            let arms = [(7, Some(junction.id)), (8, None)].into_iter().collect();
            let network = CarNetwork::build_with_heads(
                &ways,
                1.0,
                false,
                true,
                None,
                None,
                None,
                &arms,
                &world(),
                |w, x, _| if w.id == 7 { (20 - x) / 2 } else { 0 },
                open,
            );
            let end = |id| {
                let lane = &network
                    .segments
                    .iter()
                    .find(|s| s.way == id)
                    .unwrap()
                    .points;
                if sign == "yes" {
                    lane.last().unwrap()
                } else {
                    &lane[0]
                }
            };
            assert_eq!(end(7).y, 1.0);
            assert_eq!(end(7).x, 20.5);
            assert!(end(8).x < 19.0, "the level lane keeps its turning room");
            if sign == "yes" {
                let ramp = network.segments.iter().find(|s| s.way == 7).unwrap();
                let stop = ramp
                    .points
                    .iter()
                    .find(|p| p.stop.is_some() && p.holds == Holds::Cars)
                    .unwrap();
                assert!(
                    stop.x + Holds::Cars.reach() < 19.0,
                    "wait outside the junction"
                );
            }
        }
    }

    #[test]
    fn a_side_turn_after_a_merge_stays_on_the_near_arm() {
        let tags = [("highway", "primary"), ("lanes", "2"), ("oneway", "yes")];
        let arms = [(7, Some(2)), (8, None)].into_iter().collect();
        for side in [-1, 1] {
            let junction = node(2, 20, 10, &[]);
            let exit = node(4, 32, 10, &[]);
            let mut ways = [
                road(7, vec![node(1, 0, 10, &[]), junction.clone()], &tags),
                road(
                    8,
                    vec![node(3, 0, 10 + side * 7, &[]), junction.clone()],
                    &tags,
                ),
                road(
                    9,
                    vec![junction, exit.clone(), node(5, 150, 10, &[])],
                    &[
                        ("highway", "primary"),
                        ("lanes", "4"),
                        ("width", "13"),
                        ("oneway", "yes"),
                    ],
                ),
                road(10, vec![exit, node(6, 32, 10 + side * 120, &[])], &tags),
            ];
            if side < 0 {
                ways.swap(0, 1);
            }
            let build = |obstacle| {
                CarNetwork::build_with_heads(
                    &ways,
                    1.0,
                    side < 0,
                    false,
                    None,
                    None,
                    None,
                    &arms,
                    &world(),
                    |w, x, _| if w.id == 7 { (20 - x) / 2 } else { 0 },
                    |x, z| obstacle && x == 16 && z == 10 - side,
                )
            };
            let net = build(false);
            let arm = |way| net.segments.iter().find(|s| s.way == way).unwrap();
            let leads_to = |way, target| {
                arm(way)
                    .next
                    .iter()
                    .any(|t| net.segments[t.lane].way == target)
            };
            assert!(leads_to(7, 9) && leads_to(8, 9));
            assert!(leads_to(8, 10) && !leads_to(7, 10));
            let ramp = arm(7).points.last().unwrap();
            assert!((ramp.z - 10.5) * f64::from(side) <= -1.0);
            assert!((arm(8).points.last().unwrap().z - ramp.z).abs() >= 3.0);

            // An obstruction partway along the shifted lane, away from
            // either end, leaves the original centreline in place.
            let blocked = build(true);
            let ramp = blocked.segments.iter().find(|s| s.way == 7).unwrap();
            assert!(ramp.points.iter().all(|p| p.z == 10.5));
        }
    }

    #[test]
    fn cars_keep_to_their_lane_and_never_turn_back_from_one() {
        let way = |id, from: i32, to: i32| {
            road(
                id,
                vec![node(id * 10, from, 0, &[]), node(id * 10 + 1, to, 0, &[])],
                &[("lanes", "4")],
            )
        };
        // The second way goes on from where the first ends; the two share a node.
        let mut second = way(2, 200, 400);
        if let ProcessedElement::Way(w) = &mut second {
            w.nodes[0].id = 11;
        }
        let net = CarNetwork::build(
            &[way(1, 0, 200), second],
            1.0,
            false,
            false,
            &world(),
            flat,
            open,
        );
        assert_eq!(net.segments.len(), 8, "two lanes each way on each way");
        let side = |s: &Segment| s.points[0].z;
        for (i, seg) in net.segments.iter().enumerate() {
            for j in seg.next.iter().map(|t| t.lane) {
                let next = &net.segments[j];
                if next.way != seg.way {
                    assert!(
                        (side(seg) - side(next)).abs() < 0.6,
                        "lane {i} jumps across the road"
                    );
                }
                // Same way, going the other way, only as a turn round at a dead end.
                let heading = |s: &Segment| s.points[s.points.len() - 1].x - s.points[0].x;
                if next.way == seg.way && !seg.turns_back {
                    assert!(heading(seg) * heading(next) > 0.0, "lane {i} turns back");
                }
            }
        }
    }

    #[test]
    fn cars_stay_in_drawn_areas_and_never_cross_the_gap() {
        // Two areas with a gap between them, one long road through both.
        let world = world()
            .with_outline(vec![
                vec![vec![
                    (-2000.0, -50.0),
                    (-300.0, -50.0),
                    (-300.0, 50.0),
                    (-2000.0, 50.0),
                ]],
                vec![vec![
                    (300.0, -50.0),
                    (2000.0, -50.0),
                    (2000.0, 50.0),
                    (300.0, 50.0),
                ]],
            ])
            .unwrap();
        let way = road(
            1,
            vec![node(10, -1500, 0, &[]), node(11, 1500, 0, &[])],
            &[("lanes", "2")],
        );
        let net = CarNetwork::build(&[way], 1.0, false, false, &world, flat, open);
        assert!(!net.segments.is_empty());
        for seg in &net.segments {
            let (a, b) = (seg.points[0].x, seg.points[seg.points.len() - 1].x);
            assert!(
                a.signum() == b.signum(),
                "a lane runs across the gap: {a} -> {b}"
            );
            for w in seg.points.windows(2) {
                assert!(
                    (w[1].x - w[0].x).abs() < 50.0,
                    "a jump of {}",
                    w[1].x - w[0].x
                );
            }
            for p in &seg.points {
                let at = XZPoint::new(p.x.floor() as i32, p.z.floor() as i32);
                assert!(world.contains(&at), "{at:?}");
            }
        }
    }

    #[test]
    fn buses_and_trucks_keep_their_length_behind_what_is_ahead() {
        let net = CarNetwork::build(&crossroads(false), 1.0, false, false, &world(), flat, open);
        let looks = net.look_functions(false);
        let text = |name: &str| {
            looks
                .iter()
                .find(|(p, _)| p.ends_with(name))
                .map(|(_, t)| t.clone())
                .unwrap()
        };
        // A long one looks further ahead, and anyone looks further for a long one.
        let (car, long) = (text("look/h0.mcfunction"), text("look/l0.mcfunction"));
        assert!(car.contains(&format!(
            "^{:.2} if entity @e[type=marker,tag=arnis.car.long",
            LOOK[0].0 + LONG_EXTRA
        )));
        assert!(long.contains(&format!(
            "^{:.2} if entity @e[type=marker,tag=arnis.car,",
            LOOK[0].0 + LONG_EXTRA
        )));
        // Two buses: the follower is held from further off than their bodies need.
        let bus = 10.0;
        let held_from = LOOK
            .iter()
            .filter(|&&(_, _, close)| close == 3)
            .map(|&(at, r, _)| at + 2.0 * LONG_EXTRA + r)
            .fold(0.0, f64::max);
        assert!(held_from >= bus + 1.0, "{held_from}");
        assert!(
            text("look.mcfunction").contains("tag=arnis.car.long] run function arnis:cars/look/l0")
        );
    }

    #[test]
    fn a_rider_sits_towards_the_front_at_window_height() {
        for (kind, _) in KINDS {
            let (ahead, eye) = kind.seat();
            assert!(ahead >= 0.0, "{}", kind.name());
            assert!((1.0..2.2).contains(&eye), "{}", kind.name());
        }
        let net = CarNetwork::build(&crossroads(false), 1.0, false, false, &world(), flat, open);
        let (path, text) = net.seat_function();
        assert!(path.ends_with("cars/seat_kind.mcfunction"));
        assert_eq!(text.lines().count(), KINDS.len());
        assert!(text.contains("arnis.k_bus"));
    }

    #[test]
    fn a_lane_keeps_out_of_a_building_standing_on_the_road() {
        // Traffic drives on the right, here towards +z along x = 0, so a car's right is -x
        // going one way and +x the other. A wall along part of the road's +x side.
        let way = road(
            5,
            (0..=10)
                .map(|i| node(i + 1, 0, i as i32 * 20, &[]))
                .collect(),
            &[("width", "8")],
        );
        // An 8 m road: its lanes 2.5 either side of the middle, room to move in by one.
        let wall = |x: i32, z: i32| x >= 3 && (40..=100).contains(&z);
        let net = CarNetwork::build(
            std::slice::from_ref(&way),
            1.0,
            false,
            false,
            &world(),
            flat,
            wall,
        );
        let plain = CarNetwork::build(&[way], 1.0, false, false, &world(), flat, open);
        // The side away from the wall stays where it was, and the side beside it moved in.
        let side = |net: &CarNetwork, sign: f64| -> Vec<(f64, f64)> {
            net.segments
                .iter()
                .flat_map(|s| s.points.iter().map(|p| (p.x, p.z)))
                .filter(|p| p.0 * sign > 0.5)
                .collect()
        };
        let wall_side = side(&net, 1.0);
        assert!(!wall_side.is_empty());
        for &(x, z) in &wall_side {
            if (40.0..=100.0).contains(&z) {
                assert!(x + CAR_HALF_WIDTH < 3.0, "still in the wall at {x},{z}");
                assert!(
                    x - 0.5 >= ONCOMING_OFFSET,
                    "in the way of oncoming cars at {x},{z}"
                );
            }
        }
        let beside_the_wall = |net: &CarNetwork| -> Vec<(f64, f64)> {
            side(net, -1.0)
                .into_iter()
                .filter(|p| (40.0..=100.0).contains(&p.1))
                .collect()
        };
        assert_eq!(beside_the_wall(&net), beside_the_wall(&plain));
        // Away from the wall the lane keeps its usual place.
        let usual = 3.0;
        assert!(wall_side
            .iter()
            .any(|&(x, z)| (130.0..=180.0).contains(&z) && (x - usual).abs() < 0.01));
    }

    /// A kind's body: its length and width, in blocks at 1:1.
    fn footprint(kind: Kind) -> (f64, f64) {
        kind.size_m()
    }

    /// What a driver makes of the car ahead `gap` blocks off, middle to middle, as the
    /// pack's `look/h` and `look/l` functions lay it out: 3 stop, 2 and 1 ease off.
    fn sees_ahead(follower: Kind, leader: Kind, gap: f64) -> u8 {
        let own = if follower.is_long() { LONG_EXTRA } else { 0.0 };
        for &(at, r, close) in &LOOK {
            for (extra, applies) in [(0.0, true), (LONG_EXTRA, leader.is_long())] {
                if applies && (gap - (at + own + extra)).abs() <= r {
                    return close;
                }
            }
        }
        0
    }

    /// Drives a queue along one straight lane towards a car standing at a red light, a step
    /// at a time as `step.mcfunction` does, and returns the closest any two bodies came.
    fn drive_a_queue(kinds: &[Kind], kmh: f64) -> (f64, Vec<f64>) {
        let accel = ((ACCEL_MPS2 * 0.1 * 0.1 * 1000.0).round() as i32).max(1);
        // The fastest drivers, so they catch up with whatever is ahead.
        let lane = step_speed(kmh * LIMIT_SHARE, 1.0) * PACE.1 / 1000;
        // Middles along the lane, the one standing at the line first, 40 blocks apart.
        let mut at: Vec<f64> = (0..kinds.len()).map(|i| -40.0 * i as f64).collect();
        let mut speed: Vec<i32> = (0..kinds.len())
            .map(|i| if i == 0 { 0 } else { lane })
            .collect();
        let mut closest = f64::MAX;
        for _ in 0..3000 {
            for i in 1..kinds.len() {
                let gap = at[i - 1] - at[i];
                let mut t = lane;
                match sees_ahead(kinds[i], kinds[i - 1], gap) {
                    3 => t = 0,
                    2 => t = t.min(lane / 4),
                    1 => t = t.min(lane / 2),
                    _ => {}
                }
                speed[i] = (speed[i] + accel).min(t);
                at[i] += f64::from(speed[i].max(0)) / 1000.0;
            }
            for i in 1..kinds.len() {
                let room = (footprint(kinds[i]).0 + footprint(kinds[i - 1]).0) / 2.0;
                closest = closest.min(at[i - 1] - at[i] - room);
            }
        }
        let gaps = (1..kinds.len())
            .map(|i| at[i - 1] - at[i] - (footprint(kinds[i]).0 + footprint(kinds[i - 1]).0) / 2.0)
            .collect();
        (closest, gaps)
    }

    /// Drives cars along one lane from where they stand, in order of their ids, with the
    /// stacked rule and the look ahead, and returns where each one got to.
    fn drive_from(cars: &[(Kind, f64)], kmh: f64, steps: usize) -> Vec<f64> {
        let accel = ((ACCEL_MPS2 * 0.1 * 0.1 * 1000.0).round() as i32).max(1);
        let lane = step_speed(kmh * LIMIT_SHARE, 1.0);
        let mut at: Vec<f64> = cars.iter().map(|c| c.1).collect();
        let mut speed = vec![lane; cars.len()];
        for _ in 0..steps {
            for i in 0..cars.len() {
                let (c, r) = CLOSE_AHEAD;
                let (lc, lr) = LONG_CLOSE_AHEAD;
                let in_front = |j: usize| {
                    let d = at[j] - at[i];
                    j != i && ((d - c).abs() <= r || cars[i].0.is_long() && (d - lc).abs() <= lr)
                };
                let older_beside = |j: usize| {
                    let d = at[j] - at[i];
                    d.abs() <= STACKED && (d + c).abs() > r
                };
                let close = if (0..cars.len()).any(in_front) || (0..i).any(older_beside) {
                    3
                } else {
                    (0..cars.len())
                        .filter(|&j| j != i && at[j] > at[i])
                        .map(|j| sees_ahead(cars[i].0, cars[j].0, at[j] - at[i]))
                        .max()
                        .unwrap_or(0)
                };
                let t = match close {
                    3 => 0,
                    2 => lane / 4,
                    1 => lane / 2,
                    _ => lane,
                };
                speed[i] = (speed[i] + accel).min(t);
                at[i] += f64::from(speed[i].max(0)) / 1000.0;
            }
        }
        at
    }

    #[test]
    fn cars_on_one_spot_come_apart_and_none_is_left_waiting() {
        let mixes: [&[(Kind, f64)]; 4] = [
            &[(Kind::Sedan, 0.0), (Kind::Sedan, 0.0)],
            // The older one a little behind, as two lanes merge.
            &[
                (Kind::Van, -0.6),
                (Kind::Hatchback, 0.0),
                (Kind::Sedan, 0.3),
            ],
            &[(Kind::Bus, 0.0), (Kind::Sedan, 0.1), (Kind::Truck, -0.2)],
            &[
                (Kind::Sedan, 0.5),
                (Kind::Pickup, 0.0),
                (Kind::Bus, 0.2),
                (Kind::Sedan, -0.4),
            ],
        ];
        for cars in mixes {
            for kmh in [30.0, 50.0, 100.0] {
                let at = drive_from(cars, kmh, 1500);
                assert!(at.iter().all(|&a| a > 100.0), "{cars:?} at {kmh}: {at:?}");
                let mut order: Vec<usize> = (0..cars.len()).collect();
                order.sort_by(|&a, &b| at[b].total_cmp(&at[a]));
                for w in order.windows(2) {
                    let room = (footprint(cars[w[0]].0).0 + footprint(cars[w[1]].0).0) / 2.0;
                    let gap = at[w[0]] - at[w[1]] - room;
                    assert!(gap >= 0.3, "{cars:?} at {kmh}: {gap:.2} between {w:?}");
                }
            }
        }
        // Right in front reaches on to where the look ahead starts, leaves out the car's own
        // middle, and with the spot it shares takes in every gap from nothing up.
        let nearest_look = LOOK
            .iter()
            .map(|&(at, r, _)| at - r)
            .fold(f64::MAX, f64::min);
        let (c, r) = CLOSE_AHEAD;
        assert!(c + r >= nearest_look && c - r > 0.0);
        assert!(STACKED >= c - r);
        // A bus or truck's own window goes on to where its longer look ahead starts, and stays
        // beyond the spot it shares, so neither of two there waits for the other.
        let (lc, lr) = LONG_CLOSE_AHEAD;
        assert!(lc - lr <= c + r && lc + lr >= nearest_look + LONG_EXTRA);
        assert!(lc - lr > STACKED);
        // Lanes side by side and oncoming ones are neither right in front nor one spot.
        for reach in [STACKED, r, lr] {
            assert!(reach < 2.0 * CAR_HALF_WIDTH);
        }
        let net = CarNetwork::build(&crossroads(false), 1.0, false, false, &world(), flat, open);
        let look = net
            .look_functions(false)
            .into_iter()
            .find(|(p, _)| p.ends_with("cars/look.mcfunction"))
            .unwrap()
            .1;
        assert!(look.lines().next().is_some_and(|l| l.starts_with('#')));
        assert!(look.contains(&format!(
            "execute rotated as @s positioned ^ ^ ^{c:.2} if entity @e[type=marker,tag=arnis.car,distance=..{r:.2}] run return run"
        )));
        assert!(look.contains(&format!(
            "execute rotated as @s as @e[type=marker,tag=arnis.car,distance=..{STACKED:.2}] if score @s arnis.car < #id arnis.car positioned ^ ^ ^-{c:.2} unless entity @s[distance=..{r:.2}] run return run"
        )));
        let bedrock = include_str!("../../assets/minecraft/bedrock_addon/scripts/cars.js");
        assert!(bedrock
            .contains("const older = (o) => o.id < car.id && distance(o, behind) > closeRound;"));
        let rules = &net.bedrock_data()["rules"];
        assert_eq!(rules["stacked"], STACKED);
        assert_eq!(rules["close_ahead"][1], CLOSE_AHEAD.1);
    }

    #[test]
    fn a_queue_never_runs_into_what_is_ahead_whatever_the_kinds_and_speed() {
        for (leader, _) in KINDS {
            for (follower, _) in KINDS {
                for kmh in [30.0, 50.0, 70.0, 100.0, 130.0] {
                    let (closest, gaps) = drive_a_queue(&[leader, follower], kmh);
                    assert!(
                        closest >= 0.3,
                        "{follower:?} behind {leader:?} at {kmh} km/h came within {closest:.2}"
                    );
                    // And it does close up, rather than stop a street short.
                    assert!(
                        gaps[0] <= 6.0,
                        "{follower:?} behind {leader:?}: {:.1}",
                        gaps[0]
                    );
                }
            }
        }
        // A long queue of every kind, each braking for the one braking ahead of it.
        let mixed = [
            Kind::Sedan,
            Kind::Bus,
            Kind::Hatchback,
            Kind::Truck,
            Kind::Van,
            Kind::Bus,
            Kind::Pickup,
            Kind::Truck,
            Kind::Sedan,
        ];
        for kmh in [50.0, 100.0] {
            let (closest, gaps) = drive_a_queue(&mixed, kmh);
            assert!(closest >= 0.3, "{closest:.2} at {kmh} km/h");
            assert!(gaps.iter().all(|&g| g <= 6.0), "{gaps:?}");
        }
    }

    /// Points every block along a lane's line, between `from` and `to` in z.
    fn along(seg: &Segment, from: f64, to: f64) -> Vec<(f64, f64)> {
        seg.points
            .windows(2)
            .flat_map(|w| {
                let n = (w[1].x - w[0].x).hypot(w[1].z - w[0].z).ceil().max(1.0) as usize;
                (0..n).map(move |i| {
                    let t = i as f64 / n as f64;
                    (
                        w[0].x + (w[1].x - w[0].x) * t,
                        w[0].z + (w[1].z - w[0].z) * t,
                    )
                })
            })
            .filter(|p| (from..=to).contains(&p.1))
            .collect()
    }

    #[test]
    fn lanes_side_by_side_or_oncoming_never_touch() {
        let mut cases: Vec<Vec<(&str, &str)>> = vec![vec![]];
        for highway in ["residential", "tertiary", "secondary", "primary"] {
            for lanes in ["2", "3", "4", "6"] {
                cases.push(vec![("highway", highway), ("lanes", lanes)]);
                cases.push(vec![
                    ("highway", highway),
                    ("lanes", lanes),
                    ("oneway", "yes"),
                ]);
            }
        }
        cases.push(vec![
            ("highway", "primary"),
            ("lanes:forward", "2"),
            ("lanes:backward", "1"),
        ]);
        for tags in cases {
            let way = road(
                5,
                (0..=10)
                    .map(|i| node(i + 1, 0, i as i32 * 20, &[]))
                    .collect(),
                &tags,
            );
            // Open, and then with buildings standing on the road closer and closer in.
            for kerb in [
                None,
                Some(8),
                Some(6),
                Some(5),
                Some(4),
                Some(3),
                Some(2),
                Some(1),
            ] {
                let wall =
                    |x: i32, z: i32| kerb.is_some_and(|k| x.abs() >= k) && (40..=140).contains(&z);
                let net = CarNetwork::build(
                    std::slice::from_ref(&way),
                    1.0,
                    false,
                    false,
                    &world(),
                    flat,
                    wall,
                );
                for (i, a) in net.segments.iter().enumerate() {
                    for b in net.segments.iter().skip(i + 1) {
                        let theirs = along(b, 0.0, 200.0);
                        for (x, z) in along(a, 30.0, 170.0) {
                            let apart = theirs
                                .iter()
                                .map(|q| (q.0 - x).hypot(q.1 - z))
                                .fold(f64::MAX, f64::min);
                            assert!(
                                apart >= 2.0 * CAR_HALF_WIDTH - 1e-9,
                                "{tags:?}, walls from {kerb:?}: lanes {apart:.2} apart at {x:.1},{z:.1}"
                            );
                        }
                    }
                }
            }
        }
    }

    /// A placed car: its middle, its heading and its kind.
    type Placed = ((f64, f64), (f64, f64), Kind);

    /// Whether two cars' bodies, each a rectangle about its middle along its heading, meet.
    fn bodies_meet(a: Placed, b: Placed) -> bool {
        let corners = |((x, z), (dx, dz), kind): Placed| {
            let (l, w) = footprint(kind);
            let (sx, sz) = (-dz, dx);
            [(1.0, 1.0), (1.0, -1.0), (-1.0, -1.0), (-1.0, 1.0)].map(|(f, s)| {
                (
                    x + dx * f * l / 2.0 + sx * s * w / 2.0,
                    z + dz * f * l / 2.0 + sz * s * w / 2.0,
                )
            })
        };
        let (ca, cb) = (corners(a), corners(b));
        let axes = [a.1, (-a.1 .1, a.1 .0), b.1, (-b.1 .1, b.1 .0)];
        axes.iter().all(|&(ax, az)| {
            let span = |c: &[(f64, f64); 4]| {
                c.iter()
                    .map(|p| p.0 * ax + p.1 * az)
                    .fold((f64::MAX, f64::MIN), |(lo, hi), v| (lo.min(v), hi.max(v)))
            };
            let ((alo, ahi), (blo, bhi)) = (span(&ca), span(&cb));
            ahi > blo && bhi > alo
        })
    }

    #[test]
    fn cars_placed_at_the_start_stand_clear_of_each_other() {
        let wide = vec![road(
            90,
            vec![node(900, -300, 0, &[]), node(901, 300, 0, &[])],
            &[("highway", "primary"), ("lanes", "6")],
        )];
        for roads in [awkward_roads(), crossroads(true), wide] {
            let net = CarNetwork::build(&roads, 1.0, false, true, &world(), flat, open);
            assert!(net.car_count() > 5, "{}", net.car_count());
            let placed: Vec<Placed> = net
                .cars
                .iter()
                .map(|c| {
                    let seg = &net.segments[c.segment];
                    let (a, b) = (seg.points[c.target - 1], seg.points[c.target]);
                    let heading = unit(b.x - a.x, b.z - a.z).unwrap_or((1.0, 0.0));
                    ((c.pos.0, c.pos.2), heading, c.kind)
                })
                .collect();
            for (i, &a) in placed.iter().enumerate() {
                for &b in &placed[i + 1..] {
                    assert!(!bodies_meet(a, b), "{a:?} and {b:?} stand in each other");
                }
            }
        }
        // The check itself: two buses nose to tail a block apart meet, and side by side in
        // lanes 3.5 apart do not.
        let bus = |x: f64, z: f64| ((x, z), (1.0, 0.0), Kind::Bus);
        assert!(bodies_meet(bus(0.0, 0.0), bus(9.0, 0.0)));
        assert!(!bodies_meet(bus(0.0, 0.0), bus(0.0, 3.5)));
    }

    #[test]
    fn new_cars_start_clear_of_every_kind() {
        let longest = KINDS
            .iter()
            .map(|&(kind, _)| footprint(kind).0)
            .fold(0.0, f64::max);
        let java = include_str!(
            "../../assets/minecraft/datapack_extras/data/arnis/function/cars/respawn_at.mcfunction"
        );
        let gap: f64 = java
            .split("tag=arnis.car,distance=..")
            .nth(1)
            .and_then(|r| r.split(']').next())
            .and_then(|n| n.parse().ok())
            .expect("respawn_at keeps new cars apart");
        let bedrock = include_str!("../../assets/minecraft/bedrock_addon/scripts/cars.js");
        let bedrock_gap: f64 = bedrock
            .split("const RESPAWN_GAP = ")
            .nth(1)
            .and_then(|r| r.split(';').next())
            .and_then(|n| n.parse().ok())
            .expect("cars.js keeps new cars apart");
        // Middle to middle, two of the longest end to end.
        for g in [gap, bedrock_gap] {
            assert!(g >= longest + 1.0, "{g} for bodies {longest} long");
        }
    }

    #[test]
    fn a_rider_is_not_in_the_way_of_their_own_car() {
        let net = CarNetwork::build(&crossroads(false), 1.0, false, false, &world(), flat, open);
        let clear = net
            .look_functions(false)
            .into_iter()
            .find(|(p, _)| p.ends_with("cars/clear.mcfunction"))
            .unwrap()
            .1;
        let players: Vec<&str> = clear.lines().filter(|l| l.contains("@a[")).collect();
        assert_eq!(players.len(), 4);
        assert!(players.iter().all(|l| l.contains("tag=!arnis.riding")));
        // Who rides is known from the start of a ride and every second after.
        let seat = include_str!(
            "../../assets/minecraft/datapack_extras/data/arnis/function/cars/seat_new.mcfunction"
        );
        let respawn = include_str!(
            "../../assets/minecraft/datapack_extras/data/arnis/function/cars/respawn.mcfunction"
        );
        for text in [seat, respawn] {
            assert!(text.contains("on passengers run tag @s add arnis.riding"));
        }
        // Without the tag the seat of the longer kinds would stand in the car's own way.
        let (near, _, reach) = PLAYER_AT;
        let own = |kind: Kind| if kind.is_long() { LONG_EXTRA } else { 0.0 };
        assert!(KINDS
            .iter()
            .any(|&(kind, _)| (kind.seat().0 - near - own(kind)).abs() <= reach));
    }

    #[test]
    fn every_kind_looks_out_for_people_and_crossing_traffic_from_its_own_front() {
        let own = |kind: Kind| if kind.is_long() { LONG_EXTRA } else { 0.0 };
        for (kind, _) in KINDS {
            let front = footprint(kind).0 / 2.0;
            // From its bumper on, with no gap, to a few metres out.
            let (near, far, r) = PLAYER_AT;
            assert!(near + own(kind) - r <= front, "{kind:?}");
            assert!(far - near <= 2.0 * r);
            assert!(far + own(kind) + r - front >= 4.0, "{kind:?}");
            let (at, r) = CROSSING_AT;
            assert!(at + own(kind) + r - front >= 1.5, "{kind:?}");
        }
        let net = CarNetwork::build(&crossroads(false), 1.0, false, false, &world(), flat, open);
        let clear = net
            .look_functions(false)
            .into_iter()
            .find(|(p, _)| p.ends_with("cars/clear.mcfunction"))
            .unwrap()
            .1;
        for at in [CROSSING_AT.0, PLAYER_AT.0, PLAYER_AT.1] {
            assert!(clear.contains(&format!(
                "[tag=!arnis.car.long] rotated as @s positioned ^ ^ ^{at:.2} "
            )));
            assert!(clear.contains(&format!(
                "[tag=arnis.car.long] rotated as @s positioned ^ ^ ^{:.2} ",
                at + LONG_EXTRA
            )));
        }
        let bedrock = include_str!("../../assets/minecraft/bedrock_addon/scripts/cars.js");
        assert!(bedrock.contains("const front = car.long ? this.rules.long_extra * k : 0;"));
        assert_eq!(bedrock.matches("* k + front)").count(), 3);
    }

    fn crossroads(signal: bool) -> Vec<ProcessedElement> {
        let mid: &[(&str, &str)] = if signal {
            &[("highway", "traffic_signals")]
        } else {
            &[]
        };
        vec![
            road(
                1,
                vec![
                    node(1, -100, 0, &[]),
                    node(9, 0, 0, mid),
                    node(2, 100, 0, &[]),
                ],
                &[],
            ),
            road(
                2,
                vec![
                    node(3, 0, -100, &[]),
                    node(9, 0, 0, mid),
                    node(4, 0, 100, &[]),
                ],
                &[],
            ),
        ]
    }

    #[test]
    fn a_crossroads_gives_eight_lanes_that_turn_into_each_other_but_never_straight_back() {
        let net = CarNetwork::build(&crossroads(false), 1.0, false, false, &world(), flat, open);
        assert_eq!(net.segments.len(), 8);
        for (i, seg) in net.segments.iter().enumerate() {
            assert!(!seg.next.is_empty(), "lane {i} leads nowhere");
            assert!(seg.points.iter().all(|p| p.y == 65.0));
        }
        assert_eq!(net.segments.iter().filter(|s| s.next.len() == 3).count(), 4);
        // Turns at the crossing cross it; those at the dead ends just turn round.
        for seg in &net.segments {
            assert!(seg.next.iter().all(|t| t.crossing == (seg.next.len() == 3)));
        }
    }

    #[test]
    fn cars_turn_across_the_lanes_not_the_corners_past_the_parking_rows() {
        let parked = [
            ("parking:both", "lane"),
            ("parking:both:orientation", "perpendicular"),
        ];
        let elements = vec![
            road(
                1,
                vec![
                    node(1, -100, 0, &[]),
                    node(9, 0, 0, &[]),
                    node(2, 100, 0, &[]),
                ],
                &parked,
            ),
            road(
                2,
                vec![
                    node(3, 0, -100, &[]),
                    node(9, 0, 0, &[]),
                    node(4, 0, 100, &[]),
                ],
                &parked,
            ),
        ];
        let ProcessedElement::Way(way) = &elements[0] else {
            unreachable!()
        };
        let lanes = highway_lane_range("residential", &way.tags, 1.0);
        assert!(lanes + 2 < highway_block_range("residential", &way.tags, 1.0));
        let net = CarNetwork::build(&elements, 1.0, false, false, &world(), flat, open);
        // Each jump from a lane's end to the next lane's entry runs over one road's lanes or
        // the other's, never over the corner between them, where the parking rows' kerbs meet.
        let reach = lanes as f64 + 1.5;
        let mut jumps = 0;
        for seg in &net.segments {
            let a = seg.points.last().unwrap();
            for turn in &seg.next {
                let b = &net.segments[turn.lane].points[turn.entry];
                for k in 0..=20 {
                    let t = k as f64 / 20.0;
                    let (x, z) = (a.x + (b.x - a.x) * t - 0.5, a.z + (b.z - a.z) * t - 0.5);
                    assert!(
                        x.abs() <= reach || z.abs() <= reach,
                        "({:.1}, {:.1}) -> ({:.1}, {:.1}) passes ({x:.1}, {z:.1})",
                        a.x,
                        a.z,
                        b.x,
                        b.z
                    );
                }
                jumps += 1;
            }
        }
        assert!(jumps >= 12, "{jumps}");
    }

    #[test]
    fn eastbound_traffic_keeps_right_which_is_south_and_left_where_they_drive_on_the_left() {
        let east = |left: bool| {
            let net = CarNetwork::build(&crossroads(false), 1.0, left, false, &world(), flat, open);
            net.segments
                .iter()
                .find(|s| s.points[1].x > s.points[0].x && s.points[0].z.abs() < 3.0)
                .map(|s| s.points[0].z)
                .unwrap()
        };
        assert!(east(false) > 0.5);
        assert!(east(true) < -0.5);
    }

    #[test]
    fn lanes_into_a_signal_end_on_a_stop_line_for_their_group() {
        let net = CarNetwork::build(&crossroads(true), 1.0, false, true, &world(), flat, open);
        let into: Vec<&Segment> = net
            .segments
            .iter()
            .filter(|s| s.points.iter().any(|p| p.stop.is_some()))
            .collect();
        assert_eq!(into.len(), 4);
        let mut groups = Vec::new();
        for seg in into {
            // The lane ends at the junction, where the front of every car stops: cars on one
            // point, buses and trucks on one further back, each by the longest of its kind.
            let end = seg.points.last().unwrap();
            for holds in [Holds::Cars, Holds::Long] {
                let p = seg
                    .points
                    .iter()
                    .find(|p| p.stop.is_some() && p.holds == holds)
                    .unwrap();
                let front = (end.x - p.x).hypot(end.z - p.z);
                assert!((front - holds.reach()).abs() < 0.15, "{holds:?}: {front}");
                groups.push(p.stop);
            }
        }
        assert_eq!(groups.iter().filter(|&&g| g == Some(1)).count(), 4);
        assert_eq!(Holds::Cars.reach(), Kind::Pickup.size_m().0 / 2.0);
        assert_eq!(Holds::Long.reach(), Kind::Bus.size_m().0 / 2.0);
        let free = CarNetwork::build(&crossroads(true), 1.0, false, false, &world(), flat, open);
        assert!(free
            .segments
            .iter()
            .flat_map(|s| &s.points)
            .all(|p| p.stop.is_none()));
    }

    /// A car stops only for a light it can see. Where the planner found no kerb to stand
    /// a head on (here: paving all round), the signal holds nobody; with kerbs, every
    /// approach gets its head and its stop line.
    #[test]
    fn cars_stop_only_where_a_head_faces_them() {
        let elements = crossroads(true);
        let mask = |paved: &dyn Fn(i32, i32) -> bool| {
            let bbox = XZBBox::rect_from_min_max(-120, -120, 120, 120).unwrap();
            let mut mask = crate::floodfill_cache::RoadMaskBitmap::new(&bbox);
            for x in -120..=120 {
                for z in -120..=120 {
                    if paved(x, z) {
                        mask.set(x, z);
                    }
                }
            }
            mask
        };
        let stops = |paved: &dyn Fn(i32, i32) -> bool| {
            let heads = SignalIndex::build(&elements, 1.0, false, &mask(paved), true);
            let net = CarNetwork::build_with_heads(
                &elements,
                1.0,
                false,
                true,
                Some(&heads),
                None,
                None,
                &FnvHashMap::default(),
                &world(),
                flat,
                open,
            );
            net.segments
                .iter()
                .flat_map(|s| &s.points)
                .filter(|p| p.stop.is_some())
                .count()
        };
        assert_eq!(stops(&|_, _| true), 0);
        let half = highway_block_range("residential", &HashMap::new(), 1.0);
        // A point for cars and one for buses and trucks on each approach.
        assert_eq!(stops(&|x, z| x.abs() <= half || z.abs() <= half), 8);
    }

    /// Every car stands with its front just short of the line painted for the signal, not
    /// over it: the line lies back from the junction, behind the crossing road.
    #[test]
    fn cars_stop_short_of_the_painted_stop_line() {
        for mid_road in [false, true] {
            let mut elements = crossroads(!mid_road);
            for e in &mut elements {
                if let ProcessedElement::Way(w) = e {
                    // Roads with lane lines, which get stop lines too.
                    w.tags
                        .insert("highway".to_string(), "secondary".to_string());
                    // Or a signalised crossing on the way in from the south.
                    if mid_road && w.id == 2 {
                        let crossing = [("highway", "crossing"), ("crossing", "traffic_signals")];
                        w.nodes.insert(2, node(90, 0, 40, &crossing));
                    }
                }
            }
            let painted =
                RoadMarkingIndex::build(&elements, 1.0, crate::decals::region::SignRegion::Europe);
            let lines: Vec<StopLine> = [1, 2]
                .iter()
                .flat_map(|&id| painted.stop_lines(id).to_vec())
                .collect();
            assert!(!lines.is_empty());
            let net = CarNetwork::build_with_heads(
                &elements,
                1.0,
                false,
                true,
                None,
                Some(&painted),
                None,
                &FnvHashMap::default(),
                &world(),
                flat,
                open,
            );
            let mut checked = 0;
            for seg in &net.segments {
                for (k, p) in seg.points.iter().enumerate() {
                    if p.stop.is_none() || p.holds == Holds::All {
                        continue;
                    }
                    let q = seg.points[(k + 1).min(seg.points.len() - 1)];
                    let Some((ux, uz)) = unit(q.x - p.x, q.z - p.z) else {
                        continue;
                    };
                    let front = (p.x + ux * p.holds.reach(), p.z + uz * p.holds.reach());
                    // The line across this lane ahead: its cell within a lane's width aside.
                    let ahead = lines
                        .iter()
                        .filter_map(|l| {
                            let (dx, dz) = (l.x as f64 + 0.5 - front.0, l.z as f64 + 0.5 - front.1);
                            let side = (dx * -uz + dz * ux).abs();
                            (side < 4.0).then_some(dx * ux + dz * uz)
                        })
                        .filter(|&d| d > -3.0)
                        .min_by(|a, b| a.total_cmp(b));
                    let d = ahead.unwrap_or_else(|| panic!("no line ahead of {p:?}"));
                    // Front to the middle of the line's row: its half row and a little room.
                    assert!(
                        (d - LINE_GAP).abs() < 0.3,
                        "mid-road {mid_road}: front {d:.2} short of the line, {:?}",
                        p.holds
                    );
                    checked += 1;
                }
            }
            assert!(checked >= 4, "{checked}");
        }
    }

    /// A stop line counts only across this lane, between its start and the signal: not one
    /// on the far side of the road, further along the way past the lane's end, or before it.
    #[test]
    fn a_stop_line_is_taken_only_where_it_crosses_this_lane() {
        // A lane heading south down x = 3, right of a way along x = 0.
        let path = Path::new(vec![(3.0, 0.0), (3.0, 50.0)]);
        let line = |z: i32, side: i8| StopLine {
            x: -1,
            z,
            dir: (0.0, 1.0),
            side,
        };
        let find = |lines: &[StopLine]| path.painted_line(lines, (5.0, 40.0), 40.0, 4.0);
        // On the lane's half of the road: facing south, east is the way's left.
        assert_eq!(find(&[line(30, -1)]), Some(30.5));
        assert_eq!(find(&[line(30, 1)]), None);
        assert_eq!(find(&[line(30, 0)]), Some(30.5));
        // The nearest short of the signal wins; past it, before the lane, or off it, none.
        assert_eq!(find(&[line(20, -1), line(30, -1)]), Some(30.5));
        assert_eq!(find(&[line(45, -1)]), None);
        assert_eq!(find(&[line(2, -1)]), None);
        assert_eq!(find(&[line(70, -1)]), None);
        assert_eq!(
            find(&[StopLine {
                x: 20,
                ..line(30, -1)
            }]),
            None
        );
        // A line across the road the other way is a crossing road's.
        assert_eq!(
            find(&[StopLine {
                dir: (1.0, 0.0),
                ..line(30, -1)
            }]),
            None
        );
    }

    /// One lane across a junction into another: a car about to cross checks which way the
    /// lane out runs, and whether a stop on it is too close past the junction to wait at.
    fn gate_for(stop_at: f64) -> String {
        let net = gate_net(stop_at);
        net.gate(&net.segments[0].next[0])
    }

    fn gate_net(stop_at: f64) -> CarNetwork {
        let at = |z: f64, stop: Option<(u8, Holds)>| Waypoint {
            x: 0.5,
            y: 65.0,
            z,
            stop: stop.map(|(g, _)| g),
            holds: stop.map_or(Holds::All, |(_, h)| h),
            cap: None,
        };
        let lane = |points: Vec<Waypoint>, next: Vec<Turn>| Segment {
            way: 1,
            arcs: points.iter().map(|p| p.z).collect(),
            points,
            next,
            into_junction: false,
            merge_entry: false,
            crossing: None,
            turns_back: false,
            stub: false,
            reverse: None,
            speed: 500,
            density: 0.0,
        };
        CarNetwork {
            segments: vec![
                lane(
                    vec![at(-30.0, None), at(-10.0, None)],
                    vec![Turn {
                        lane: 1,
                        entry: 0,
                        crossing: true,
                    }],
                ),
                lane(
                    {
                        // As the lanes are built: a stop short of the lane's start is on it.
                        let mut points = vec![at(0.0, None)];
                        for holds in [Holds::Long, Holds::Cars] {
                            let z = (stop_at - holds.reach()).max(0.0);
                            let p = points.last_mut().unwrap();
                            if z - p.z < 0.5 {
                                p.holds = if p.stop.is_some() {
                                    p.holds.and(holds)
                                } else {
                                    holds
                                };
                                p.stop = Some(2);
                            } else {
                                points.push(at(z, Some((2, holds))));
                            }
                        }
                        points.push(at(40.0, None));
                        points
                    },
                    Vec::new(),
                ),
            ],
            parking: Parking::default(),
            cars: Vec::new(),
            by_way: FnvHashMap::default(),
            spots: BTreeMap::new(),
            size: 1.0,
            scale: 1.0,
        }
    }

    #[test]
    fn a_car_crosses_a_junction_only_with_room_to_wait_past_it() {
        // The lane out runs south, which is no turn at all.
        // The cars standing there that count head within a quarter turn or so of it.
        let way = ",gr:0.0f,gy:\"-67.5..67.5\"";
        // Far enough on, the light past the junction is no reason to wait.
        assert_eq!(gate_for(30.0), way);
        // Room for a car to stand clear of the junction, but not a bus.
        assert_eq!(gate_for(7.0), format!("{way},gl:2b"));
        // Room for neither.
        assert_eq!(gate_for(3.5), format!("{way},gc:2b,gl:2b"));
        // The queue: as far on as a bus and half the longest that can stand there reach.
        let net = CarNetwork::build(&crossroads(false), 1.0, false, false, &world(), flat, open);
        let gate = net
            .look_functions(false)
            .into_iter()
            .find(|(p, _)| p.ends_with("cars/gate_queue.mcfunction"))
            .unwrap()
            .1;
        let spots = |who: &str, tag: &str, back: bool| {
            gate.lines()
                .filter(|l| {
                    l.contains(who)
                        && l.contains(&format!("{tag},distance"))
                        && l.contains("^ ^ ^-") == back
                })
                .count()
        };
        let reach = |own: Holds, held: Holds| 2.0 * own.reach() + held.reach() + GATE_SPARE;
        let covered = |n: usize| 2.0 * LOOK[0].1 * n as f64;
        let (long, car) = (Holds::Long, Holds::Cars);
        let n = spots("@s[tag=arnis.car.long]", "tag=arnis.car.long", false);
        assert!(covered(n) >= reach(long, long) && covered(n - 1) < reach(long, long));
        let n = spots("@s[tag=!arnis.car.long]", "tag=arnis.car.way", false);
        assert!(covered(n) >= reach(car, car));
        // Behind where it joins, as far as the two halves reach.
        let n = spots("@s[tag=arnis.car.long]", "tag=arnis.car.long", true);
        assert!(covered(n) >= long.reach() * 2.0);
        let n = spots("@s[tag=!arnis.car.long]", "tag=arnis.car.way", true);
        assert!(covered(n) >= car.reach() * 2.0);
        // Joined at its last point, the lane runs the way it comes in, and the car looks back
        // over where it joins too, as it does only where it joins partway along.
        let mut net = gate_net(30.0);
        net.segments[0].next[0].entry = net.segments[1].points.len() - 1;
        assert_eq!(net.gate(&net.segments[0].next[0]), format!("{way},gb:1b"));
        assert!(gate
            .lines()
            .filter(|l| l.contains("^ ^ ^-"))
            .all(|l| l.starts_with("execute if data entity @s data{gb:1b} ")));
        assert!(gate.lines().skip(3).all(|l| l.starts_with("execute ")
            && l.ends_with("run return run function arnis:cars/gated")));
        // The cars it looks for are marked first, as far out as its furthest spot, and never
        // the car itself.
        let at = net
            .look_functions(false)
            .into_iter()
            .find(|(p, _)| p.ends_with("cars/gate_at.mcfunction"))
            .unwrap()
            .1;
        let furthest = 2.0 * long.reach() + long.reach() + GATE_SPARE + 2.0 * LOOK[0].1;
        assert!(at.contains(
            "y_rotation=$(gy)] run tag @s add arnis.car.way\ntag @s remove arnis.car.way\n"
        ));
        let marked: f64 = at
            .split("distance=..")
            .nth(1)
            .unwrap()
            .split(',')
            .next()
            .unwrap()
            .parse()
            .unwrap();
        assert!(
            marked >= furthest - 2.0 * LOOK[0].1 && marked <= furthest + 0.01,
            "{marked}"
        );
    }

    #[test]
    fn speeds_follow_maxspeed_and_the_road_class() {
        assert_eq!(parse_maxspeed("50"), Some(50.0));
        assert_eq!(parse_maxspeed("30 mph").map(|v| v.round()), Some(48.0));
        assert_eq!(parse_maxspeed("DE:zone30"), Some(30.0));
        assert_eq!(parse_maxspeed("DE:urban"), Some(50.0));
        assert_eq!(parse_maxspeed("signals"), None);
        // 36 km/h is one block per two-tick step on a 1:1 world.
        assert_eq!(step_speed(36.0, 1.0), 1000);
        let primary = road(
            5,
            vec![node(1, 0, 0, &[]), node(2, 200, 0, &[])],
            &[("highway", "primary")],
        );
        let net = CarNetwork::build(&[primary], 1.0, false, false, &world(), flat, open);
        assert_eq!(net.segments[0].speed, step_speed(50.0 * LIMIT_SHARE, 1.0));
        for junk in ["inf", "NaN", "100000", "-5 mph", "zone0"] {
            let tags = HashMap::from([("maxspeed".to_string(), junk.to_string())]);
            assert_eq!(limit_kmh("primary", &tags), 50.0, "{junk}");
        }
    }

    #[test]
    fn a_right_angle_bend_is_taken_slowly() {
        let bend = road(
            5,
            vec![
                node(1, 0, 0, &[]),
                node(2, 60, 0, &[]),
                node(3, 60, 60, &[]),
            ],
            &[("highway", "primary")],
        );
        let net = CarNetwork::build(&[bend], 1.0, false, false, &world(), flat, open);
        let cap = net.segments[0]
            .points
            .iter()
            .filter_map(|p| p.cap)
            .min()
            .unwrap();
        assert!(cap <= step_speed(20.0, 1.0), "{cap}");
    }

    #[test]
    fn hills_get_waypoints_and_flat_straights_do_not() {
        let straight = road(5, vec![node(1, 0, 0, &[]), node(2, 200, 0, &[])], &[]);
        let net = CarNetwork::build(
            std::slice::from_ref(&straight),
            1.0,
            false,
            false,
            &world(),
            flat,
            open,
        );
        // Leaving out the turn at the dead end.
        let turning = Some(step_speed(U_TURN_KMH, 1.0));
        let on_road = |net: &CarNetwork| {
            net.segments[0]
                .points
                .iter()
                .filter(|p| p.cap != turning)
                .count()
        };
        let flat_points = on_road(&net);
        assert!(flat_points <= 11, "{flat_points}");
        let hill = |_: &ProcessedWay, x: i32, _: i32| 64 + ((x as f64 / 15.0).sin() * 6.0) as i32;
        let net = CarNetwork::build(&[straight], 1.0, false, false, &world(), hill, open);
        assert!(on_road(&net) > flat_points);
    }

    #[test]
    fn cars_spread_over_the_whole_area_and_never_exceed_the_cap() {
        // A grid far bigger than the cap allows for.
        let mut roads = Vec::new();
        for i in 0..40u64 {
            let at = i as i32 * 90 - 1800;
            roads.push(road(
                100 + i,
                vec![
                    node(1000 + i, -1800, at, &[]),
                    node(2000 + i, 1800, at, &[]),
                ],
                &[("highway", "primary")],
            ));
        }
        let net = CarNetwork::build(&roads, 1.0, false, false, &world(), flat, open);
        assert!(net.car_count() <= MAX_CARS);
        assert!(net.car_count() > MAX_CARS * 9 / 10);
        let first_lane = net.cars.iter().map(|c| c.segment).min().unwrap();
        let last_lane = net.cars.iter().map(|c| c.segment).max().unwrap();
        assert!(last_lane - first_lane > net.segments.len() / 2);
    }

    #[test]
    fn closed_and_underground_roads_carry_no_cars() {
        for extra in [
            [("tunnel", "yes"), ("layer", "-1")],
            [("access", "private"), ("name", "x")],
            [("highway", "busway"), ("name", "x")],
        ] {
            let way = road(7, vec![node(1, -100, 0, &[]), node(2, 100, 0, &[])], &extra);
            let net = CarNetwork::build(&[way], 1.0, false, false, &world(), flat, open);
            assert_eq!(net.car_count(), 0, "{extra:?}");
        }
    }

    #[test]
    fn the_storage_function_writes_every_lane_with_its_speed() {
        let net = CarNetwork::build(&crossroads(true), 1.0, false, true, &world(), flat, open);
        let text = net.storage_function();
        assert_eq!(text.lines().count(), 5 + 2 + 1 + 2);
        assert_eq!(text.matches("{p:[").count(), net.segments.len());
        assert!(text.contains(",g:1b"));
        assert!(text.contains(&format!(",v:{}}}", net.segments[0].speed)));
    }

    #[test]
    fn a_big_network_loads_in_a_few_commands_with_its_lanes_in_order() {
        let point = Waypoint {
            x: 0.5,
            y: 65.0,
            z: 0.5,
            stop: None,
            holds: Holds::All,
            cap: None,
        };
        let n: usize = 100_000;
        let net = CarNetwork {
            segments: (0..n)
                .map(|i| Segment {
                    way: 1,
                    points: vec![point, point],
                    arcs: vec![0.0, 0.0],
                    next: Vec::new(),
                    into_junction: false,
                    merge_entry: false,
                    crossing: None,
                    turns_back: false,
                    stub: false,
                    reverse: None,
                    speed: i as i32,
                    density: 0.0,
                })
                .collect(),
            parking: Parking::default(),
            cars: Vec::new(),
            by_way: FnvHashMap::default(),
            spots: BTreeMap::new(),
            size: 1.0,
            scale: 1.0,
        };
        let text = net.storage_function();
        assert_eq!(
            text.lines().count(),
            5 + 2 * n.div_ceil(LANES_PER_LINE) + 1 + 1
        );
        let speeds: Vec<i32> = text
            .split(",v:")
            .skip(1)
            .map(|s| s.split(|c: char| !c.is_ascii_digit()).next().unwrap())
            .map(|v| v.parse().unwrap())
            .collect();
        assert_eq!(speeds, (0..n as i32).collect::<Vec<_>>());
    }

    #[test]
    fn no_waypoint_lies_on_a_whole_x_or_z_for_the_pack_to_shift() {
        // A crossroads on whole blocks puts many lane points on whole coordinates.
        let net = CarNetwork::build(&crossroads(true), 1.0, false, true, &world(), flat, open);
        let text = net.storage_function();
        let mut seen = 0;
        for key in ["x:", "z:"] {
            for part in text.split(key).skip(1) {
                let v: f64 = part.split('d').next().unwrap().parse().unwrap();
                assert!(v.fract() != 0.0, "{key}{v} is whole");
                seen += 1;
            }
        }
        assert!(seen > 20);
        for car in &net.cars {
            let t = net.segments[car.segment].points[car.target];
            assert!(macro_coord(t.x).fract() != 0.0 && macro_coord(t.z).fract() != 0.0);
        }
        assert_eq!(macro_coord(48.0), 48.01);
        assert_eq!(macro_coord(-12.0), -11.99);
        assert_eq!(macro_coord(48.104), 48.1);
    }

    #[test]
    fn cars_stand_on_the_road_facing_their_lane_with_a_tail_light_the_pack_can_find() {
        let net = CarNetwork::build(&crossroads(false), 1.0, false, false, &world(), flat, open);
        assert!(net.car_count() > 0);
        for car in &net.cars {
            assert_eq!(car.pos.1, 65.0);
            assert!((880..=1120).contains(&car.pace));
        }
        for (kind, _) in KINDS {
            assert!(vehicle_models::model(kind.model()).has_brake(), "{kind:?}");
        }
    }

    #[test]
    fn a_respawned_body_is_its_click_box_its_model_and_its_brake_lights() {
        let net = CarNetwork::build(&crossroads(false), 1.0, false, false, &world(), flat, open);
        let bodies = net.body_functions();
        assert_eq!(bodies.len(), KINDS.len());
        let sedan = &bodies
            .iter()
            .find(|(p, _)| p == "data/arnis/function/cars/body/sedan.mcfunction")
            .unwrap()
            .1;
        let lines: Vec<&str> = sedan.lines().collect();
        assert_eq!(lines.len(), 3);
        assert!(lines[0].starts_with("$summon interaction $(x) $(y) $(z) {Tags:[\"arnis.car.part\",\"arnis.k_sedan\"],width:2.40f,height:1.45f}"));
        assert!(lines[1].starts_with("$execute positioned $(x) $(y) $(z) run summon item_display ~ ~1 ~ {Tags:[\"arnis.car.part\",\"arnis.car.lift\"],teleport_duration:2,view_range:3f,"));
        assert!(lines[1].contains("\"minecraft:item_model\":\"arnis:vehicle/car_sedan_$(colour)\""));
        assert!(lines[2].contains("\"arnis.car.tail\"],teleport_duration:2,view_range:3f"));
        assert!(lines[2].contains("\"minecraft:item_model\":\"arnis:vehicle/car_sedan_brake\""));
        assert!(lines[2].ends_with(",brightness:{sky:7,block:7}}"));
        for line in &lines {
            assert_eq!(
                line.matches('{').count(),
                line.matches('}').count(),
                "{line}"
            );
        }
        assert!(net
            .storage_function()
            .contains("colours set value {sedan:[\"white\""));
        // The pack has a model for every colour a car is respawned in.
        let looks: Vec<String> = net.java_looks().iter().map(|l| l.name()).collect();
        for (kind, _) in KINDS {
            for colour in respawn_colours(kind.colours()) {
                let name = format!("{}_{}", kind.model(), colour_name(colour));
                assert!(looks.contains(&name), "{name}");
            }
        }
    }

    #[test]
    fn traffic_probes_use_world_scale_for_both_body_sizes_but_not_for_block_heights() {
        for (size, sedan, bus, axle, rear) in [
            (0.5, 1150, 2500, "0.69", "3.00"),
            (1.0, 2300, 5000, "1.38", "6.00"),
            (2.0, 4600, 10000, "2.76", "12.00"),
        ] {
            let net =
                CarNetwork::build(&crossroads(false), size, false, false, &world(), flat, open);
            let functions = net.road_checks();
            let road = &functions[0].1;
            let support = &functions[1].1;
            assert!(road.contains(&format!(
                "tag=!arnis.car.long] run scoreboard players add #scan arnis.car {sedan}\n"
            )));
            assert!(road.contains(&format!(
                "tag=arnis.car.long] run scoreboard players add #scan arnis.car {bus}\n"
            )));
            assert!(support.contains(&format!("positioned ^ ^ ^{axle} if block ~ ~-0.1 ~")));
            assert!(support.contains(&format!("positioned ^ ^ ^-{rear} if block ~ ~-0.1 ~")));
            assert_eq!(support.matches("if block ~ ~-2.1 ~").count(), 4);
            let data = net.bedrock_data();
            assert_eq!(
                data["rules"]["traffic_lengths"],
                serde_json::json!([4.6, 10.0])
            );
            assert_eq!(data["size"], size);
        }
    }

    #[test]
    fn the_look_functions_scale_with_the_cars() {
        let net = CarNetwork::build(&crossroads(false), 2.0, false, false, &world(), flat, open);
        let looks = net.look_functions(false);
        // Look's eight, the dispatch, conflict and its sixteen ways through, the gate's two,
        // clear, ease, road and support.
        assert_eq!(looks.len(), 2 * 8 + 1 + 1 + PATH_SLICES + 2 + 4);
        let h0 = &looks
            .iter()
            .find(|(p, _)| p.ends_with("h0.mcfunction"))
            .unwrap()
            .1;
        assert!(h0.contains("^ ^ ^6.00"), "{h0}");
        // The queue check in a junction looks where look does, at the same scale.
        let conflict = &looks
            .iter()
            .find(|(p, _)| p.ends_with("cars/conflict.mcfunction"))
            .unwrap()
            .1;
        assert!(
            conflict.contains("^ ^ ^6.00") && conflict.contains("^ ^ ^12.00"),
            "{conflict}"
        );
        // Every slice of a turn has its own way through, which ends in the conflict.
        assert!(conflict.ends_with(&format!(
            "matches {} run return run function arnis:cars/path/p{}\n",
            PATH_SLICES - 1,
            PATH_SLICES - 1
        )));
        // On the same way through by heading, a queue: the first slice points north, and
        // its range wraps round the half turn.
        let p0 = &looks
            .iter()
            .find(|(p, _)| p.ends_with("cars/path/p0.mcfunction"))
            .unwrap()
            .1;
        assert!(
            p0.contains("execute if entity @s[tag=!arnis.car.long] rotated as @s positioned ^ ^ ^6.00 if entity @e[type=marker,tag=arnis.car,distance=..3.40,y_rotation=150.0..-150.0]"),
            "{p0}"
        );
        assert!(p0.ends_with("scoreboard players set #jam arnis.car 1\n"));
        // Anyone standing in the lane past the junction heading much this car's way is a
        // queue too, from look's spots on.
        assert!(
            p0.contains("execute if entity @s[tag=!arnis.car.long] rotated as @s positioned ^ ^ ^6.00 if entity @e[type=marker,tag=arnis.car.still,tag=!arnis.car.cross,distance=..3.40,y_rotation=112.5..-112.5]"),
            "{p0}"
        );
        // A heading of -349 degrees is 11, in the slice round 0, which points south.
        let slice = |yaw: f64| {
            let p = (yaw * 10.0).floor() as i32 + 1913;
            p.div_euclid(225).rem_euclid(PATH_SLICES as i32)
        };
        assert!(conflict.contains("scoreboard players add #p arnis.car 1913\n"));
        assert!(conflict.contains("scoreboard players set #div arnis.car 225\n"));
        assert_eq!(slice(-349.0), 8);
        assert_eq!(slice(-180.0), 0);
        assert_eq!(slice(179.0), 0);
        // Bucket 0 points north, so its range wraps round the half turn.
        assert!(h0.contains("y_rotation=112.5..-112.5"), "{h0}");
    }

    #[test]
    fn a_new_car_is_of_every_kind_as_often_as_its_weight() {
        let net = CarNetwork::build(&crossroads(false), 1.0, false, false, &world(), flat, open);
        let (path, text) = net.kind_function();
        assert_eq!(path, "data/arnis/function/cars/respawn_kind.mcfunction");
        assert!(
            text.starts_with("execute store result score #r arnis.car run random value 0..99\n")
        );
        assert!(text.contains(
            "matches 0..29 run data modify storage arnis:cars spawn merge value {kind:\"sedan\",long:0b}"
        ));
        assert!(text.contains(
            "matches 97..99 run data modify storage arnis:cars spawn merge value {kind:\"bus\",long:1b}"
        ));
    }

    /// Parked cars are the cars of the road, lorries and buses left out, as often as they
    /// drive, and under a deck only those that fit.
    #[test]
    fn parked_cars_are_road_cars_that_fit_their_space() {
        let pool = CarNetwork::build(&[], 1.0, false, false, &world(), flat, open).parked_looks();
        let mut seen = HashMap::new();
        for h in 0..20_000u64 {
            let h = h.wrapping_mul(0x9E37_79B9_7F4A_7C15);
            let look = parked_look(h, f64::MAX).unwrap();
            assert!(
                !matches!(look.model, "car_truck" | "car_bus"),
                "{}",
                look.model
            );
            *seen.entry(look.model).or_insert(0u32) += 1;
            let low = parked_look(h, 1.6).unwrap();
            assert!(
                vehicle_models::model(low.model).top_m() <= 1.6,
                "{}",
                low.model
            );
            assert!(pool.contains(&look));
        }
        assert_eq!(seen.len(), 7);
        assert!(seen["car_sedan"] > seen["car_city"]);
        assert!(parked_look(1, 1.0).is_none());
    }

    #[test]
    fn a_second_player_approaching_the_same_bay_cannot_spawn_another_hitbox() {
        let net = CarNetwork::build(&[], 1.0, false, false, &world(), flat, open);
        let (_, near) = net
            .parking_functions()
            .into_iter()
            .find(|(path, _)| path.ends_with("/near.mcfunction"))
            .unwrap();
        assert!(near.starts_with(
            "execute if entity @e[type=interaction,tag=arnis.bay,distance=..0.02] run return 0\n"
        ));
        assert!(near.contains("run summon interaction"));
    }

    #[test]
    fn every_car_can_be_clicked_and_is_seen_as_far_as_it_is_sent() {
        let k = 2.0;
        let net = CarNetwork::build(&crossroads(false), k, false, false, &world(), flat, open);
        for (kind, _) in KINDS {
            let (width, height) = kind.hitbox();
            assert!(width >= 2.4 && height >= 1.4, "{kind:?}");
            // A spectator clicks most of the way along a long one.
            let (length, _) = kind.size_m();
            assert!(f64::from(width) >= length / 2.0, "{kind:?}");
        }
        for (path, text) in net.body_functions() {
            for line in text.lines().filter(|l| l.contains("item_display")) {
                assert!(
                    line.contains(&format!("view_range:{VIEW_RANGE}f")),
                    "{path}"
                );
            }
        }
        const { assert!(VIEW_RANGE * 64.0 >= 160.0) };
    }

    /// A crossroads whose every approach has its signal 8 blocks out, on two-way roads, with
    /// no signal in the middle and the direction of none tagged.
    fn approach_signals(tags: &[(&str, &str)]) -> Vec<ProcessedElement> {
        let mut signal = vec![("highway", "traffic_signals")];
        signal.extend_from_slice(tags);
        vec![
            road(
                1,
                vec![
                    node(1, -100, 0, &[]),
                    node(11, -8, 0, &signal),
                    node(9, 0, 0, &[]),
                    node(12, 8, 0, &signal),
                    node(2, 100, 0, &[]),
                ],
                &[],
            ),
            road(
                2,
                vec![
                    node(3, 0, -100, &[]),
                    node(13, 0, -8, &signal),
                    node(9, 0, 0, &[]),
                    node(14, 0, 8, &signal),
                    node(4, 0, 100, &[]),
                ],
                &[],
            ),
        ]
    }

    /// (lanes that hold a stop line, those that head into the junction among them).
    fn stops(net: &CarNetwork) -> (usize, usize) {
        let held: Vec<&Segment> = net
            .segments
            .iter()
            .filter(|s| s.points.iter().any(|p| p.stop.is_some()))
            .collect();
        (held.len(), held.iter().filter(|s| s.into_junction).count())
    }

    #[test]
    fn a_car_leaving_a_junction_ignores_the_signal_for_those_coming_the_other_way() {
        let net = CarNetwork::build(
            &approach_signals(&[]),
            1.0,
            false,
            true,
            &world(),
            flat,
            open,
        );
        assert_eq!(stops(&net), (4, 4));
    }

    #[test]
    fn a_signal_tagged_for_a_direction_is_taken_at_its_word() {
        let tagged = [("traffic_signals:direction", "both")];
        let net = CarNetwork::build(
            &approach_signals(&tagged),
            1.0,
            false,
            true,
            &world(),
            flat,
            open,
        );
        assert_eq!(stops(&net).0, 8);
    }

    #[test]
    fn a_signal_on_a_one_way_road_holds_its_only_traffic_however_close_to_the_junction() {
        let mut roads = approach_signals(&[]);
        if let ProcessedElement::Way(w) = &mut roads[0] {
            w.tags.insert("oneway".to_string(), "yes".to_string());
        }
        let net = CarNetwork::build(&roads, 1.0, false, true, &world(), flat, open);
        // Eastbound, the one past the junction still holds it; north-south as before.
        let east: Vec<&Segment> = net
            .segments
            .iter()
            .filter(|s| s.way == 1 && s.points.iter().any(|p| p.stop.is_some()))
            .collect();
        assert_eq!(east.len(), 2);
    }

    #[test]
    fn crosswalk_signals_round_a_junction_hold_only_those_coming_in() {
        // Mapped on each crosswalk rather than on the stop lines: leaving, cars go on.
        let net = CarNetwork::build(
            &approach_signals(&[("crossing", "traffic_signals")]),
            1.0,
            false,
            true,
            &world(),
            flat,
            open,
        );
        assert_eq!(stops(&net), (4, 4));
        // A crossing further down the road holds both ways, even with signals at the junction.
        let mut roads = approach_signals(&[]);
        if let ProcessedElement::Way(w) = &mut roads[0] {
            let mut far = node(15, 25, 0, &[("highway", "traffic_signals")]);
            far.tags
                .insert("crossing".to_string(), "traffic_signals".to_string());
            w.nodes.insert(4, far);
        }
        let net = CarNetwork::build(&roads, 1.0, false, true, &world(), flat, open);
        let at_the_crossing = net
            .segments
            .iter()
            .filter(|s| {
                s.points
                    .iter()
                    .any(|p| p.stop.is_some() && p.x > 18.0 && p.x < 32.0)
            })
            .count();
        assert_eq!(at_the_crossing, 2);
    }

    #[test]
    fn a_lone_signal_near_a_junction_is_a_crossing_that_holds_both_ways() {
        let signal = [("highway", "traffic_signals")];
        let roads = vec![
            road(
                1,
                vec![
                    node(1, -100, 0, &[]),
                    node(11, -8, 0, &signal),
                    node(9, 0, 0, &[]),
                    node(2, 100, 0, &[]),
                ],
                &[],
            ),
            road(2, vec![node(9, 0, 0, &[]), node(4, 0, 100, &[])], &[]),
        ];
        let net = CarNetwork::build(&roads, 1.0, false, true, &world(), flat, open);
        assert_eq!(stops(&net).0, 2);
    }

    #[test]
    fn a_signal_is_counted_for_the_nearer_of_two_junctions() {
        let signal = [("highway", "traffic_signals")];
        // A short block: 8 past one junction but only 6 before the next, whose own lane it holds.
        let roads = vec![
            road(
                1,
                vec![
                    node(1, -100, 0, &[]),
                    node(21, -8, 0, &signal),
                    node(9, 0, 0, &[]),
                    node(22, 8, 0, &signal),
                    node(10, 14, 0, &[]),
                    node(2, 100, 0, &[]),
                ],
                &[],
            ),
            road(2, vec![node(3, 0, -100, &[]), node(9, 0, 0, &[])], &[]),
            road(3, vec![node(10, 14, 0, &[]), node(5, 14, 100, &[])], &[]),
        ];
        let net = CarNetwork::build(&roads, 1.0, false, true, &world(), flat, open);
        let eastbound_held = net
            .segments
            .iter()
            .filter(|s| {
                s.points.iter().any(|p| p.stop.is_some())
                    && s.points[s.points.len() - 1].x > s.points[0].x
                    && s.points[0].x > -1.0
            })
            .count();
        assert_eq!(eastbound_held, 1);
    }

    #[test]
    fn every_way_is_driven_at_its_own_level_where_two_cross() {
        // A bridge at 80 over a road at 64, in the same columns.
        let roads = vec![
            road(1, vec![node(1, -100, 0, &[]), node(2, 100, 0, &[])], &[]),
            road(
                2,
                vec![node(3, 0, -100, &[]), node(4, 0, 100, &[])],
                &[("bridge", "yes")],
            ),
        ];
        let levels = |way: &ProcessedWay, _: i32, _: i32| if way.id == 2 { 80 } else { 64 };
        let net = CarNetwork::build(&roads, 1.0, false, false, &world(), levels, open);
        for seg in &net.segments {
            let want = if seg.way == 2 { 81.0 } else { 65.0 };
            assert!(seg.points.iter().all(|p| p.y == want), "way {}", seg.way);
        }
    }

    #[test]
    fn spots_lie_on_lanes_cars_can_start_on_in_the_cell_they_are_listed_by() {
        let net = CarNetwork::build(&awkward_roads(), 1.0, false, false, &world(), flat, open);
        assert!(!net.spots.is_empty());
        for (&(cx, cz), spots) in &net.spots {
            for &(lane, point) in spots {
                let seg = &net.segments[lane];
                assert!(seg.carries_cars());
                assert!(point + 1 < seg.points.len());
                let p = seg.points[point];
                assert_eq!((p.x / SPOT_CELL).floor() as i32, cx);
                assert_eq!((p.z / SPOT_CELL).floor() as i32, cz);
            }
        }
        let text = net.storage_function();
        assert!(text.contains("data modify storage arnis:cars grid set value {}"));
        let (&(cx, cz), spots) = net.spots.iter().next().unwrap();
        let (lane, point) = spots[0];
        assert!(text.contains(&format!("\"{cx}_{cz}\":[[I;{lane},{point}]")));
        let data = net.bedrock_data();
        assert_eq!(data["spots"].as_object().unwrap().len(), net.spots.len());
    }

    #[test]
    fn spots_follow_how_busy_a_road_is_not_how_thin_the_placed_cars_are() {
        let lane_spots = |highway: &str| {
            let way = road(
                5,
                vec![node(1, 0, 0, &[]), node(2, 1000, 0, &[])],
                &[("highway", highway)],
            );
            let net = CarNetwork::build(&[way], 1.0, false, false, &world(), flat, open);
            net.spots.values().map(Vec::len).sum::<usize>()
        };
        assert!(lane_spots("primary") > lane_spots("residential"));
        assert!(lane_spots("residential") > lane_spots("service"));
    }

    /// Drives every turn of the network as the pack does, `step` blocks a move and slower
    /// where a point caps it, and returns the largest swing between two moves in degrees.
    fn sharpest_swing(net: &CarNetwork, step: f64) -> f64 {
        let mut worst: f64 = 0.0;
        for (s, seg) in net.segments.iter().enumerate() {
            for &Turn { lane: n, entry, .. } in seg.next.iter().filter(|_| seg.points.len() >= 2) {
                let mut pos = (seg.points[0].x, seg.points[0].z);
                let mut heading: Option<f64> = None;
                for (lane, first) in [(s, 1), (n, entry)] {
                    for p in &net.segments[lane].points[first..] {
                        loop {
                            let d = step.min(p.cap.map_or(f64::MAX, |m| m as f64 / 1000.0));
                            let (dx, dz) = (p.x - pos.0, p.z - pos.1);
                            let dist = dx.hypot(dz);
                            if dist <= d {
                                pos = (p.x, p.z);
                                break;
                            }
                            let yaw = (-dx).atan2(dz).to_degrees();
                            if let Some(h) = heading {
                                let swing = (yaw - h + 540.0).rem_euclid(360.0) - 180.0;
                                worst = worst.max(swing.abs());
                            }
                            heading = Some(yaw);
                            pos = (pos.0 + dx / dist * d, pos.1 + dz / dist * d);
                        }
                    }
                }
            }
        }
        worst
    }

    /// A dual carriageway crossed by a two-way road, a road split into two ways at a corner,
    /// a hairpin bend and a fork at a sharp angle, all ending in dead ends.
    fn awkward_roads() -> Vec<ProcessedElement> {
        let main: &[(&str, &str)] = &[("highway", "primary"), ("oneway", "yes")];
        vec![
            road(
                10,
                vec![
                    node(1, -200, 3, &[]),
                    node(2, 0, 3, &[]),
                    node(3, 200, 3, &[]),
                ],
                main,
            ),
            road(
                11,
                vec![
                    node(4, 200, -3, &[]),
                    node(5, 0, -3, &[]),
                    node(6, -200, -3, &[]),
                ],
                main,
            ),
            road(
                12,
                vec![
                    node(7, 0, -150, &[]),
                    node(5, 0, -3, &[]),
                    node(2, 0, 3, &[]),
                    node(8, 0, 150, &[]),
                ],
                &[],
            ),
            road(
                13,
                vec![node(20, -300, 100, &[]), node(21, -150, 100, &[])],
                &[],
            ),
            road(
                14,
                vec![node(21, -150, 100, &[]), node(22, -150, 190, &[])],
                &[],
            ),
            road(
                15,
                vec![
                    node(30, 100, 100, &[]),
                    node(31, 180, 100, &[]),
                    node(32, 100, 112, &[]),
                ],
                &[],
            ),
            road(
                16,
                vec![node(40, 200, -100, &[]), node(41, 300, -100, &[])],
                &[],
            ),
            road(
                17,
                vec![node(41, 300, -100, &[]), node(42, 200, -90, &[])],
                &[],
            ),
            road(
                18,
                vec![node(41, 300, -100, &[]), node(43, 400, -100, &[])],
                &[],
            ),
        ]
    }

    #[test]
    fn no_turn_makes_a_car_swing_round_on_the_spot() {
        for left in [false, true] {
            let net = CarNetwork::build(&awkward_roads(), 1.0, left, false, &world(), flat, open);
            for step in [0.1, 0.3, 0.6, 1.0] {
                let swing = sharpest_swing(&net, step);
                assert!(swing <= 100.0, "{swing} at {step} a move, left {left}");
            }
        }
    }

    /// Drives every chain of three lanes as the pack does, 0.3 blocks a move, and returns
    /// the most the car turns, in degrees, within any `window` blocks of driving.
    fn tightest_turn(net: &CarNetwork, window: f64) -> f64 {
        let mut chains: Vec<Vec<(usize, usize)>> = Vec::new();
        for s in 0..net.segments.len() {
            for t in &net.segments[s].next {
                let tail = &net.segments[t.lane].next;
                if tail.is_empty() {
                    chains.push(vec![(s, 1), (t.lane, t.entry)]);
                }
                for u in tail {
                    chains.push(vec![(s, 1), (t.lane, t.entry), (u.lane, u.entry)]);
                }
            }
        }
        let mut worst: f64 = 0.0;
        for chain in chains {
            let first = &net.segments[chain[0].0].points[0];
            let mut pos = (first.x, first.z);
            // (heading change, distance) per move
            let mut moves: Vec<(f64, f64)> = Vec::new();
            let mut heading: Option<f64> = None;
            for (lane, from) in chain {
                for p in net.segments[lane].points.iter().skip(from) {
                    loop {
                        let (dx, dz) = (p.x - pos.0, p.z - pos.1);
                        let dist = dx.hypot(dz);
                        if dist <= 0.3 {
                            pos = (p.x, p.z);
                            break;
                        }
                        let yaw = (-dx).atan2(dz).to_degrees();
                        let swing =
                            heading.map_or(0.0, |h| (yaw - h + 540.0).rem_euclid(360.0) - 180.0);
                        heading = Some(yaw);
                        moves.push((swing, 0.3));
                        pos = (pos.0 + dx / dist * 0.3, pos.1 + dz / dist * 0.3);
                    }
                }
            }
            for start in 0..moves.len() {
                let (mut net_turn, mut driven) = (0.0f64, 0.0);
                for &(swing, d) in &moves[start..] {
                    net_turn += swing;
                    driven += d;
                    if driven > window {
                        break;
                    }
                    worst = worst.max(net_turn.abs());
                }
            }
        }
        worst
    }

    /// A road with a short stub off one side of it and a long dead end off the other.
    fn stub_roads() -> Vec<ProcessedElement> {
        vec![
            road(
                20,
                vec![
                    node(1, -150, 0, &[]),
                    node(2, 0, 0, &[]),
                    node(3, 150, 0, &[]),
                ],
                &[],
            ),
            road(21, vec![node(2, 0, 0, &[]), node(4, 0, 12, &[])], &[]),
            road(22, vec![node(2, 0, 0, &[]), node(5, 0, -120, &[])], &[]),
        ]
    }

    #[test]
    fn no_one_turns_into_a_short_stub_while_there_is_anywhere_else_to_go() {
        let net = CarNetwork::build(&stub_roads(), 1.0, false, false, &world(), flat, open);
        let into_stub = |j: usize| {
            let p = &net.segments[j].points;
            p[0].z > 0.5 && p.last().unwrap().z > p[0].z
        };
        let stub = (0..net.segments.len()).find(|&j| into_stub(j)).unwrap();
        assert!(net.segments[stub].turns_back);
        for seg in &net.segments {
            assert!(seg.next.iter().all(|t| t.lane != stub));
        }
        // The long dead end is still driven into, and the cars come back out of it.
        assert!(net
            .segments
            .iter()
            .any(|s| s.next.iter().any(|t| net.segments[t.lane].turns_back)));
    }

    // Two ways meeting where their last nodes lie a fraction of a block apart, as on the
    // Champs-Elysees, which rounds them onto one block or onto a step across the road.
    #[test]
    fn nodes_rounded_onto_neighbouring_blocks_do_not_fold_the_lane() {
        for (p, x) in [
            ((785, 600), (784, 600)),
            ((784, 599), (784, 599)),
            ((784, 600), (784, 599)),
        ] {
            let roads = vec![
                road(
                    1,
                    vec![
                        node(1, 900, 656, &[]),
                        node(2, 834, 624, &[]),
                        node(3, 786, 600, &[]),
                        node(4, p.0, p.1, &[]),
                        node(5, x.0, x.1, &[]),
                    ],
                    &[("highway", "primary")],
                ),
                road(
                    2,
                    vec![
                        node(5, x.0, x.1, &[]),
                        node(6, 770, 593, &[]),
                        node(7, 693, 556, &[]),
                        node(8, 600, 511, &[]),
                    ],
                    &[("highway", "primary")],
                ),
            ];
            let net = CarNetwork::build(&roads, 1.0, false, false, &world(), flat, open);
            for seg in &net.segments {
                let pts: Vec<&Waypoint> = seg
                    .points
                    .iter()
                    .filter(|q| q.x > 760.0 && q.x < 810.0)
                    .collect();
                let west = seg.points[0].x > seg.points.last().unwrap().x;
                for w in pts.windows(2) {
                    let dx = w[1].x - w[0].x;
                    assert!(
                        if west { dx <= 0.05 } else { dx >= -0.05 },
                        "a fold at {:?}",
                        w
                    );
                }
            }
        }
    }

    // A switchback mapped with one node at its tip and a short leg after it: the turn
    // round has to fit before the road ends there. The outer lane rounds the tip on its
    // own side of the road, a couple of blocks out.
    #[test]
    fn a_hairpin_with_a_short_leg_turns_round_before_the_tip() {
        let roads = vec![road(
            1,
            vec![
                node(1, 0, 0, &[]),
                node(2, 40, 0, &[]),
                node(3, 34, 2, &[]),
                node(4, -10, 10, &[]),
            ],
            &[],
        )];
        for left in [false, true] {
            let net = CarNetwork::build(&roads, 1.0, left, false, &world(), flat, open);
            let far = net
                .segments
                .iter()
                .flat_map(|s| &s.points)
                .map(|p| p.x)
                .fold(f64::MIN, f64::max);
            assert!(
                far <= 43.5,
                "a car runs on to x={far}, past the tip at 40, left {left}"
            );
        }
    }

    // A cul-de-sac whose junction lies just outside the area is a road going on, not a
    // scrap: cars still drive in, turn round and leave. Clipped to the edge, as parsed.
    #[test]
    fn a_dead_end_running_off_the_area_is_no_scrap() {
        let roads = vec![road(
            1,
            vec![node(1, 2000, 0, &[]), node(2, 1930, 0, &[])],
            &[("highway", "primary")],
        )];
        let net = CarNetwork::build(&roads, 1.0, false, false, &world(), flat, open);
        assert!(net.segments.iter().any(|s| !s.next.is_empty()));
        assert!(net.car_count() > 0);
    }

    // A signalised junction whose every exit doubles back: the lane turns round from short
    // of its end, and its stop line goes with it rather than with the part cut off.
    #[test]
    fn a_lane_turning_round_early_keeps_its_stop_line() {
        let main: &[(&str, &str)] = &[("highway", "primary"), ("oneway", "yes")];
        let roads = vec![
            road(
                1,
                vec![
                    node(1, 0, 0, &[]),
                    node(2, 100, 0, &[("highway", "traffic_signals")]),
                ],
                main,
            ),
            road(2, vec![node(2, 100, 0, &[]), node(3, 0, 8, &[])], main),
            road(3, vec![node(2, 100, 0, &[]), node(4, 0, -8, &[])], main),
        ];
        let net = CarNetwork::build(&roads, 1.0, false, true, &world(), flat, open);
        let lane = net
            .segments
            .iter()
            .find(|s| s.way == 1)
            .expect("the approach has a lane");
        assert!(!lane.next.is_empty(), "the approach leads on");
        assert!(
            lane.points.iter().any(|p| p.stop.is_some()),
            "the stop line is gone"
        );
    }

    #[test]
    fn a_scrap_of_road_with_a_dead_end_at_each_end_sends_no_one_round_it() {
        let scrap = road(30, vec![node(1, 0, 0, &[]), node(2, 8, 0, &[])], &[]);
        let net = CarNetwork::build(&[scrap], 1.0, false, false, &world(), flat, open);
        assert!(net.segments.iter().all(|s| s.next.is_empty()));
        assert_eq!(net.car_count(), 0);
    }

    #[test]
    fn a_car_turning_round_never_spins_on_the_spot() {
        for left in [false, true] {
            for roads in [stub_roads(), awkward_roads()] {
                let net = CarNetwork::build(&roads, 1.0, left, false, &world(), flat, open);
                // Half a turn inside a car length and a bit is spinning on the spot.
                let turn = tightest_turn(&net, 5.0);
                assert!(turn <= 170.0, "{turn} degrees in 5 blocks, left {left}");
            }
        }
    }

    #[test]
    fn a_dead_end_is_turned_round_in_a_curve_onto_the_way_back() {
        let way = road(5, vec![node(1, 0, 0, &[]), node(2, 100, 0, &[])], &[]);
        let net = CarNetwork::build(&[way], 1.0, false, false, &world(), flat, open);
        let east = net
            .segments
            .iter()
            .position(|s| s.points[1].x > s.points[0].x)
            .unwrap();
        let seg = &net.segments[east];
        assert!(seg.turns_back);
        assert_eq!(seg.next.len(), 1);
        assert_ne!(seg.next[0].lane, east);
        // The curve turns round at the end of the road, not past it, and slowly.
        let reach = seg.points.iter().map(|p| p.x).fold(f64::MIN, f64::max);
        assert!(reach > 100.0 && reach < 102.5, "{reach}");
        assert!(seg.points.last().unwrap().cap.is_some());
    }

    #[test]
    fn a_road_split_into_two_ways_is_driven_on_without_slowing() {
        let roads = vec![
            road(5, vec![node(1, 0, 0, &[]), node(2, 100, 0, &[])], &[]),
            road(6, vec![node(2, 100, 0, &[]), node(3, 200, 0, &[])], &[]),
        ];
        let net = CarNetwork::build(&roads, 1.0, false, false, &world(), flat, open);
        let east: Vec<usize> = (0..net.segments.len())
            .filter(|&i| net.segments[i].points[1].x > net.segments[i].points[0].x)
            .collect();
        let first = east
            .iter()
            .copied()
            .find(|&i| net.segments[i].points[0].x < 50.0)
            .unwrap();
        let seg = &net.segments[first];
        assert!(seg.points.iter().all(|p| p.cap.is_none()));
        assert!(seg.points.last().unwrap().x >= 100.0);
        assert_eq!(seg.next.len(), 1);
        assert!(east.contains(&seg.next[0].lane));
        // Driving on along a road is no junction to give way at.
        assert!(!seg.next[0].crossing);
    }

    #[test]
    fn cars_leave_where_the_area_cuts_a_road_off() {
        let world = XZBBox::rect_from_min_max(0, 0, 400, 400).unwrap();
        let way = road(5, vec![node(1, 0, 200, &[]), node(2, 200, 200, &[])], &[]);
        let net = CarNetwork::build(&[way], 1.0, false, false, &world, flat, open);
        let (out, back): (Vec<&Segment>, Vec<&Segment>) = net
            .segments
            .iter()
            .partition(|s| s.points[1].x < s.points[0].x);
        assert!(out[0].next.is_empty());
        assert_eq!(back[0].next.len(), 1);
    }

    #[test]
    fn bedrock_data_holds_every_lane_point_and_names_a_body_for_every_car() {
        let net = CarNetwork::build(&awkward_roads(), 1.0, false, false, &world(), flat, open);
        let data = net.bedrock_data();
        let lanes = data["lanes"].as_array().unwrap();
        assert_eq!(lanes.len(), net.segments.len());
        let numbers = |v: &serde_json::Value| -> Vec<i64> {
            let text = v.as_str().unwrap_or("");
            if text.is_empty() {
                return Vec::new();
            }
            text.split(',').map(|n| n.parse().unwrap()).collect()
        };
        for (lane, seg) in lanes.iter().zip(&net.segments) {
            let p = numbers(&lane["p"]);
            assert_eq!(p.len(), seg.points.len() * 3);
            let mut at = [0i64; 3];
            for (k, q) in seg.points.iter().enumerate() {
                for a in 0..3 {
                    at[a] += p[k * 3 + a];
                }
                let back = (
                    at[0] as f64 / 10.0,
                    at[1] as f64 / 10.0,
                    at[2] as f64 / 10.0,
                );
                assert!((back.0 - q.x).abs() < 0.051 && (back.1 - q.y).abs() < 0.051);
                assert!((back.2 - q.z).abs() < 0.051);
            }
            assert_eq!(lane["v"], seg.speed);
            let turns = numbers(&lane["n"]);
            assert_eq!(turns.len(), seg.next.len() * 3);
            for (t, turn) in turns.chunks(3).zip(&seg.next) {
                assert_eq!(
                    t,
                    [turn.lane as i64, turn.entry as i64, turn.crossing as i64]
                );
            }
            let caps: Vec<i64> = seg
                .points
                .iter()
                .enumerate()
                .filter_map(|(k, q)| q.cap.map(|c| [k as i64, c as i64]))
                .flatten()
                .collect();
            assert_eq!(numbers(&lane["m"]), caps);
        }
        let bodies: Vec<&str> = data["bodies"]
            .as_array()
            .unwrap()
            .iter()
            .map(|b| b.as_str().unwrap())
            .collect();
        let start = data["start"].as_array().unwrap();
        assert_eq!(start.len(), net.car_count());
        for (car, entry) in net.cars.iter().zip(start) {
            let body = bodies[entry[5].as_u64().unwrap() as usize];
            assert_eq!(body, body_name(car.kind, car.colour));
            assert_eq!(entry[0], car.segment);
            assert_eq!(entry[1], car.target);
        }
        // A respawned car's name is put together from these, so each has to be a body.
        let rules = &data["rules"];
        let kinds = rules["kinds"].as_array().unwrap();
        assert_eq!(kinds.len(), KINDS.len());
        for kind in kinds {
            let kind = kind[0].as_str().unwrap();
            for colour in data["colours"][kind].as_array().unwrap() {
                let name = format!("car_{kind}_{}", colour.as_str().unwrap());
                assert!(bodies.contains(&name.as_str()), "{name}");
            }
        }
        assert_eq!(rules["look"].as_array().unwrap().len(), LOOK.len());
        assert_eq!(rules["pace"], json!([PACE.0, PACE.1]));
        assert_eq!(data["accel"], net.accel());
    }

    #[test]
    fn smaller_cars_can_turn_in_less_room() {
        let radius = |kind: Kind| kind.driving_body().radius;
        assert!(radius(Kind::City) < radius(Kind::Hatchback));
        assert!(radius(Kind::Hatchback) < radius(Kind::Sedan));
        assert!((radius(Kind::Sedan) - 4.83).abs() < 0.01);
        assert!(radius(Kind::Sedan) < radius(Kind::Pickup));
        assert!(radius(Kind::Pickup) < radius(Kind::Truck));
        assert!(radius(Kind::Truck) < radius(Kind::Bus));
        assert_eq!(radius(Kind::Bus), 12.0);
        assert!((police_body().radius - 5.28).abs() < 0.01);
    }

    #[test]
    fn race_cars_have_bodies_and_seats_without_any_traffic_or_respawn_slots() {
        let elements = [road(
            5,
            vec![node(1, -200, 0, &[]), node(2, 200, 0, &[])],
            &[
                ("highway", "raceway"),
                ("sport", "motor"),
                ("surface", "asphalt"),
            ],
        )];
        let net = CarNetwork::build(&elements, 1.0, false, false, &world(), flat, open);
        assert!(net.java_looks().iter().any(|l| l.model == "car_formula"));
        for k in ["formula", "gt"] {
            assert!(net
                .bedrock_bodies(false)
                .iter()
                .any(|b| b.name.starts_with(&format!("car_{k}_")) && b.ride.is_some()));
            assert!(net.seat_function().1.contains(&format!("arnis.k_{k}]")));
            assert!(!net.kind_function().1.contains(k));
        }
        let blocked = CarNetwork::build(&elements, 1.0, false, false, &world(), flat, |_, _| true);
        assert!(!blocked
            .java_looks()
            .iter()
            .any(|l| l.model == "car_formula"));
    }

    #[test]
    fn every_car_body_has_a_model_of_its_kind_s_size_with_brake_lights() {
        let net = CarNetwork::build(&crossroads(false), 2.0, false, false, &world(), flat, open);
        let bodies = net.bedrock_bodies(false);
        let names: FnvHashSet<&str> = bodies.iter().map(|b| b.name.as_str()).collect();
        assert_eq!(names.len(), bodies.len(), "names are unique");
        assert_eq!(bodies.len(), all_bodies().len() + net.parked_looks().len());
        for body in &bodies {
            if let Some(name) = body.name.strip_prefix("car_park_") {
                assert!(names.contains(format!("car_{name}").as_str()));
                assert_eq!(body.size, 1.0);
                assert!(body.ride.is_some());
            } else {
                assert_eq!(body.size, 2.0);
            }
        }
        for kind in net.kinds().chain([Kind::Formula, Kind::Gt]) {
            let model = vehicle_models::model(kind.model());
            assert!(model.has_brake(), "{kind:?}");
            let [lo, hi] = model.meta().bounds;
            let (len, width) = kind.size_m();
            let built_len = (hi[2] - lo[2]) / 16.0;
            assert!(
                (built_len - len).abs() <= 0.3,
                "{kind:?}: {built_len} m long, not {len}"
            );
            // Mirrors may stand out a little either side.
            let built_width = (hi[0] - lo[0]) / 16.0;
            assert!(
                built_width >= width - 0.1 && built_width <= width + 0.5,
                "{kind:?}: {built_width} m wide"
            );
            assert!(model.wheels().len() >= 4, "{kind:?} turns its wheels");
        }
    }

    #[test]
    fn lanes_too_short_to_drive_are_crossed_as_part_of_the_junction() {
        let net = CarNetwork::build(&awkward_roads(), 1.0, false, false, &world(), flat, open);
        let short = |j: usize| {
            let a = &net.segments[j].arcs;
            a.last().unwrap_or(&0.0) - a.first().unwrap_or(&0.0) < SHORT_LANE
        };
        assert!((0..net.segments.len()).any(short));
        for seg in &net.segments {
            assert!(seg.next.iter().all(|t| !short(t.lane)));
        }
    }

    /// A level crossing breaks the lanes as a junction does: each ends on its stop points,
    /// a car's and a bus's, with their fronts short of the boom, and goes on past the
    /// tracks, across which a car sets off only with room to stand clear.
    #[test]
    fn cars_wait_short_of_a_level_crossing_and_cross_it_as_a_junction() {
        use crate::element_processing::level_crossings::scene;
        let elements = scene::elements(&[], &[]);
        let plan = scene::plan(&elements, false);
        let build = |crossings: Option<&CrossingPlan>| {
            CarNetwork::build_with_heads(
                &elements,
                1.0,
                false,
                false,
                None,
                None,
                crossings,
                &FnvHashMap::default(),
                &scene::world(),
                flat,
                open,
            )
        };
        let net = build(Some(&plan));
        let ending: Vec<&Segment> = net
            .segments
            .iter()
            .filter(|s| s.crossing.is_some())
            .collect();
        // One lane each way comes up to the tracks.
        assert_eq!(ending.len(), 2);
        // The node's block reaches from 1000 to 1001; the lanes run through its middle.
        let track = 1000.5;
        for seg in &ending {
            assert_eq!(seg.crossing, Some(0));
            assert!(seg.into_junction);
            let stops: Vec<&Waypoint> = seg
                .points
                .iter()
                .filter(|p| p.stop == Some(STOP_GROUP))
                .collect();
            let [long, car] = stops[..] else {
                panic!("a stop for buses and one for cars: {:?}", seg.points);
            };
            assert_eq!((long.holds, car.holds), (Holds::Long, Holds::Cars));
            // Each stands with its front 5.5 blocks short of the track's middle, the car on
            // the last point of the lane.
            assert_eq!(car, seg.points.last().unwrap());
            for stop in [long, car] {
                let front = (stop.z - track).abs() - stop.holds.reach();
                assert!((front - 5.5).abs() < 0.11, "{stop:?} stops {front} short");
            }
            // On over the tracks, as over a junction, to a lane that starts clear of them.
            let [turn] = seg.next[..] else {
                panic!("one way on: {:?}", seg.next);
            };
            assert!(turn.crossing);
            let entry = net.segments[turn.lane].points[turn.entry];
            assert!((entry.z - track) * (car.z - track) < 0.0, "the far side");
            assert!((entry.z - track).abs() >= 2.5 - 0.11, "{entry:?}");
        }
        let text = net.storage_function();
        // The stops name their crossing, and the way over it never gives up waiting for room.
        assert_eq!(text.matches(",g:3b,k:1b,lx:0").count(), 2);
        assert_eq!(text.matches(",g:3b,k:2b,lx:0").count(), 2);
        assert_eq!(text.matches(",gk:1b}").count(), 2);
        // Without a plan the street is one lane each way, right through.
        let plain = build(None);
        assert!(plain
            .segments
            .iter()
            .all(|s| s.crossing.is_none() && s.points.iter().all(|p| p.stop.is_none())));
        assert!(plain.segments.len() < net.segments.len());
        assert!(!plain.storage_function().contains("lx:"));
    }

    /// Six tracks side by side put the far side of the crossing further from the stop
    /// than any junction is wide. Cars still wait before the first and cross them all in
    /// one go, with room beyond, rather than drive on as along one lane and queue on them.
    #[test]
    fn a_wide_level_crossing_is_crossed_in_one_go() {
        use crate::element_processing::level_crossings::scene;
        let tracks: Vec<i32> = (0..6).map(|i| 1000 + 6 * i).collect();
        let mut elements: Vec<ProcessedElement> = tracks
            .iter()
            .enumerate()
            .map(|(i, &z)| {
                let id = 50 + i as u64;
                scene::way(
                    id,
                    vec![
                        scene::node(100 * id, 0, z, &[]),
                        scene::crossing(9 + i as u64, 1000, z, &[]),
                        scene::node(100 * id + 1, 2000, z, &[]),
                    ],
                    &[("railway", "rail")],
                )
            })
            .collect();
        let mut street = vec![scene::node(1, 1000, 880, &[])];
        street.extend(
            tracks
                .iter()
                .enumerate()
                .map(|(i, &z)| scene::crossing(9 + i as u64, 1000, z, &[])),
        );
        street.push(scene::node(2, 1000, 1150, &[]));
        elements.push(scene::way(1, street, &[("highway", "residential")]));
        let plan = scene::plan(&elements, false);
        assert_eq!(plan.crossing_count(), 1);
        let net = CarNetwork::build_with_heads(
            &elements,
            1.0,
            false,
            false,
            None,
            None,
            Some(&plan),
            &FnvHashMap::default(),
            &scene::world(),
            flat,
            open,
        );
        let ending: Vec<&Segment> = net
            .segments
            .iter()
            .filter(|s| s.crossing.is_some())
            .collect();
        assert_eq!(ending.len(), 2, "one lane each way comes up to the tracks");
        let (first, last) = (1000.5, 1030.5);
        for seg in ending {
            let stop = seg.points.last().unwrap();
            let [turn] = seg.next[..] else {
                panic!("one way on: {:?}", seg.next);
            };
            assert!(turn.crossing, "over the tracks as over a junction");
            let entry = net.segments[turn.lane].points[turn.entry];
            // From before all the tracks to past all of them, more than a junction's reach.
            let (near, far) = if stop.z < first {
                (first - stop.z, entry.z - last)
            } else {
                (stop.z - last, first - entry.z)
            };
            assert!(near > 5.0 && far > 2.0, "{stop:?} to {entry:?}");
            assert!((entry.z - stop.z).abs() > CROSSING_REACH);
        }
    }

    /// A side street that joins a few blocks before the tracks leaves the lane up to them
    /// hardly any room, and a lane too short to drive is crossed as part of its junction.
    /// Not this one: nobody gets over the tracks but from the stop points before them.
    #[test]
    fn a_junction_close_before_a_level_crossing_does_not_let_cars_past_its_stops() {
        use crate::element_processing::level_crossings::scene;
        // The street from the north meets a side street thirteen blocks short of the tracks.
        for (oneway, side_ends) in [("no", true), ("yes", true), ("no", false)] {
            let mut elements = scene::elements(&[("oneway", oneway)], &[]);
            if let ProcessedElement::Way(street) = &mut elements[1] {
                street.nodes.insert(1, scene::node(7, 1000, 987, &[]));
            }
            let mut side = vec![
                scene::node(8, 940, 987, &[]),
                scene::node(7, 1000, 987, &[]),
            ];
            if !side_ends {
                side.push(scene::node(6, 1060, 987, &[]));
            }
            elements.push(scene::way(3, side, &[("highway", "residential")]));
            let plan = scene::plan(&elements, false);
            let net = CarNetwork::build_with_heads(
                &elements,
                1.0,
                false,
                false,
                None,
                None,
                Some(&plan),
                &FnvHashMap::default(),
                &scene::world(),
                flat,
                open,
            );
            let track = 1000.5;
            let north = |p: &Waypoint| p.z < track;
            let mut over = 0;
            for seg in &net.segments {
                // No lane runs over the tracks itself.
                assert!(
                    seg.points.windows(2).all(|w| north(&w[0]) == north(&w[1])),
                    "{oneway} {side_ends}: a lane over the tracks: {:?}",
                    seg.points
                );
                let Some(last) = seg.points.last() else {
                    continue;
                };
                for turn in &seg.next {
                    let entry = &net.segments[turn.lane].points[turn.entry];
                    if north(last) == north(entry) {
                        continue;
                    }
                    over += 1;
                    // The way over the tracks starts on a stop point of the crossing, a
                    // car's, with a bus's behind it on the same lane.
                    assert_eq!(
                        seg.crossing,
                        Some(0),
                        "{oneway} {side_ends}: {:?}",
                        seg.points
                    );
                    assert_eq!((last.stop, last.holds), (Some(STOP_GROUP), Holds::Cars));
                    assert!(seg
                        .points
                        .iter()
                        .any(|p| p.stop == Some(STOP_GROUP) && p.holds == Holds::Long));
                    let front = (track - last.z).abs() - Holds::Cars.reach();
                    assert!((front - 5.5).abs() < 0.11, "stops {front} short");
                    assert!(turn.crossing);
                }
            }
            // Southbound over the tracks, and northbound too unless it is one way.
            assert_eq!(
                over,
                if oneway == "yes" { 1 } else { 2 },
                "{oneway} {side_ends}"
            );
            // Cars from the street and from the side street both get onto the lane up to
            // the tracks.
            let up_to = net
                .segments
                .iter()
                .position(|s| s.crossing.is_some() && s.points.iter().all(north))
                .unwrap();
            let feeders = net
                .segments
                .iter()
                .filter(|s| s.next.iter().any(|t| t.lane == up_to))
                .count();
            assert!(
                feeders >= 2,
                "{oneway} {side_ends}: {feeders} lanes lead to the tracks"
            );
        }
    }
}
