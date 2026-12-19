//! Town entrance signs: the town's name where a road enters it, in the country's colours,
//! with the name struck through on the back where the country does that for traffic leaving.
//! Signs mapped in OpenStreetMap (`traffic_sign=city_limit`) stand where they are mapped.
//! Elsewhere a sign goes up where a through road comes out of open country into continuous
//! building, named after the town, city or village the road is heading into. Java only, like
//! all signage; the panels are drawn by `crate::decals::guide`.

use crate::block_definitions::*;
use crate::coordinate_system::cartesian::XZBBox;
use crate::decals::guide::{GuidePanel, Kind, Layout, Line, Side, Tint};
use crate::decals::{font, DecalKey};
use crate::element_processing::bridges::BridgeSurfaceMap;
use crate::element_processing::guide_signs::{
    axes, clear_of_ways, facing_against, put, way_carries_signs, Style,
};
use crate::element_processing::highways::highway_block_range;
use crate::floodfill_cache::BuildingFootprintBitmap;
use crate::osm_parser::{ProcessedElement, ProcessedNode, ProcessedWay};
use crate::world_editor::WorldEditor;
use fnv::{FnvHashMap, FnvHashSet};
use std::collections::HashMap;

/// Spacing of the samples taken along roads, in metres.
const STEP_M: f64 = 16.0;
/// Side of a cell counting buildings, and how many in the 3 by 3 cells round a sample make
/// it built up: a village street, not a farm.
const CELL_M: f64 = 32.0;
const BUILT_MIN: u32 = 4;
/// Open country a road must cross before an entrance, building it must then run through,
/// and the longest break in that building still taken as one town, in metres.
const OPEN_M: f64 = 400.0;
const BUILT_M: f64 = 300.0;
const GAP_M: f64 = 64.0;
/// Share of a place's spread from its node inside which no entrance is taken.
const DEEP_INSIDE: f64 = 0.5;
/// The longest break in building on the way from an entrance to its town's centre.
const LONG_GAP_M: f64 = 250.0;
/// A mapped sign is put on the nearest road this close, in metres.
const SNAP_M: f64 = 25.0;
/// No sign of its own is worked out this close to a mapped one, nor two for the same town
/// and direction, in metres.
const KEEP_CLEAR_M: f64 = 300.0;
/// Edge of the map kept out of the building count, whose neighbours were not fetched.
const EDGE_M: f64 = 64.0;
/// Board of the sign, and the posts under it, as tall as the gap below the board.
const BOARD: Block = LIGHT_GRAY_CONCRETE;
const POST: Block = STONE_BRICK_WALL;
const POST_UNDER: i32 = 2;

// ---------- the country's look ----------

struct Look {
    bg: Tint,
    border: Tint,
    /// The back strikes the name through, for traffic leaving.
    ended: bool,
    /// The population under the name, as North American signs give it.
    population: bool,
}

fn look(style: &Style) -> Look {
    let plain = |bg, border, ended| Look {
        bg,
        border,
        ended,
        population: false,
    };
    match style.country().unwrap_or("") {
        "DE" => plain(Tint::Yellow, Tint::Black, true),
        "AT" => plain(Tint::White, Tint::Blue, true),
        "CH" | "LI" | "NL" => plain(Tint::Blue, Tint::White, true),
        "FR" | "MC" => plain(Tint::White, Tint::Red, true),
        "US" | "CA" | "PR" => Look {
            bg: Tint::Green,
            border: Tint::White,
            ended: false,
            population: true,
        },
        "GB" | "IE" => plain(Tint::White, Tint::Black, false),
        // The Vienna Convention: dark on white, struck through where the town ends.
        _ => plain(Tint::White, Tint::Black, style.european()),
    }
}

// ---------- plan ----------

/// One sign: where it stands on the road's centreline, the heading of traffic entering the
/// town there, the road's half width, and its faces.
#[derive(Clone, Debug)]
pub struct TownSite {
    x: i32,
    z: i32,
    dir: (f64, f64),
    half: i32,
    front: DecalKey,
    back: Option<DecalKey>,
}

/// The town signs of a run, by the way each stands on.
#[derive(Default)]
pub struct TownPlan {
    sites: HashMap<u64, Vec<TownSite>>,
    drives_on_left: bool,
}

impl TownPlan {
    /// Keeps the plan's map tiles within `max`: the struck-through backs go first, then
    /// whole towns, the last named first.
    pub fn trim(&mut self, max: u32) {
        let cost = |k: &DecalKey| k.dims().0 * k.dims().1;
        let unique: std::collections::BTreeSet<DecalKey> = self.keys().collect();
        if unique.iter().map(cost).sum::<u32>() <= max {
            return;
        }
        for site in self.sites.values_mut().flatten() {
            site.back = None;
        }
        let mut fronts: Vec<DecalKey> = self
            .sites
            .values()
            .flatten()
            .map(|s| s.front.clone())
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .collect();
        let mut left: u32 = fronts.iter().map(cost).sum();
        let mut dropped: std::collections::BTreeSet<DecalKey> = Default::default();
        while left > max {
            let Some(front) = fronts.pop() else {
                break;
            };
            left -= cost(&front);
            dropped.insert(front);
        }
        for sites in self.sites.values_mut() {
            sites.retain(|s| !dropped.contains(&s.front));
        }
        self.sites.retain(|_, s| !s.is_empty());
    }

    pub fn keys(&self) -> impl Iterator<Item = DecalKey> + '_ {
        self.sites
            .values()
            .flatten()
            .flat_map(|s| std::iter::once(s.front.clone()).chain(s.back.clone()))
    }

    fn sites_for(&self, way: u64) -> &[TownSite] {
        self.sites.get(&way).map_or(&[], Vec::as_slice)
    }

    #[cfg(test)]
    pub(crate) fn all(&self) -> impl Iterator<Item = (&u64, &TownSite)> {
        self.sites
            .iter()
            .flat_map(|(w, s)| s.iter().map(move |s| (w, s)))
    }
}

/// Through roads a town sign stands on.
fn signed_road(way: &ProcessedWay) -> Option<&str> {
    let tag = |k: &str| way.tags.get(k).map(String::as_str);
    let highway = tag("highway")?;
    (matches!(
        highway,
        "trunk" | "primary" | "secondary" | "tertiary" | "unclassified"
    ) && tag("motorroad") != Some("yes")
        && tag("area") != Some("yes")
        && way.nodes.len() >= 2)
        .then_some(highway)
}

/// Directions traffic may take along a way: forward, backward.
fn flows(way: &ProcessedWay) -> (bool, bool) {
    match way.tags.get("oneway").map(String::as_str) {
        Some("yes" | "true" | "1") => (true, false),
        Some("-1" | "reverse") => (false, true),
        _ if way.tags.get("junction").map(String::as_str) == Some("roundabout") => (true, false),
        _ => (true, true),
    }
}

/// Buildings counted per cell.
struct Density {
    cell: f64,
    counts: FnvHashMap<(i32, i32), u16>,
}

impl Density {
    fn of(elements: &[ProcessedElement], cell: f64) -> Density {
        let mut counts: FnvHashMap<(i32, i32), u16> = FnvHashMap::default();
        for element in elements {
            let ProcessedElement::Way(way) = element else {
                continue;
            };
            if way.nodes.len() < 3 || !way.tags.contains_key("building") {
                continue;
            }
            let n = way.nodes.len() as f64;
            let cx = way.nodes.iter().map(|p| p.x as f64).sum::<f64>() / n;
            let cz = way.nodes.iter().map(|p| p.z as f64).sum::<f64>() / n;
            let c = counts
                .entry(((cx / cell).floor() as i32, (cz / cell).floor() as i32))
                .or_default();
            *c = c.saturating_add(1);
        }
        Density { cell, counts }
    }

    /// Buildings in the 3 by 3 cells round (x, z).
    fn around(&self, x: f64, z: f64) -> u32 {
        let (cx, cz) = (
            (x / self.cell).floor() as i32,
            (z / self.cell).floor() as i32,
        );
        let mut sum = 0;
        for dz in -1..=1 {
            for dx in -1..=1 {
                sum += self.counts.get(&(cx + dx, cz + dz)).copied().unwrap_or(0) as u32;
            }
        }
        sum
    }
}

/// A place a sign may be named after, and how far out its signs may stand.
struct Place {
    x: f64,
    z: f64,
    name: String,
    reach: f64,
    /// About how far its building spreads from its node.
    radius: f64,
    population: Option<u64>,
}

/// The name a sign can letter: `name`, or a Latin one where the sign's fonts lack its script.
fn sign_name(tags: &HashMap<String, String>) -> Option<String> {
    ["name", "name:en", "int_name", "name:latn"]
        .iter()
        .filter_map(|k| tags.get(*k))
        .find(|n| !n.trim().is_empty() && font::road_supports(n))
        .cloned()
}

fn population(tags: &HashMap<String, String>) -> Option<u64> {
    tags.get("population")?
        .replace([',', '.', ' '], "")
        .parse()
        .ok()
}

/// One road sample: where, which road, the heading along the stroke, whether it is built up
/// (None where buildings were not fetched), and the directions traffic may pass it.
#[derive(Clone, Copy)]
struct Sample {
    x: f64,
    z: f64,
    road: usize,
    dir: (f64, f64),
    built: Option<bool>,
    along: bool,
    against: bool,
    signable: bool,
}

struct Road<'a> {
    way: &'a ProcessedWay,
    flows: (bool, bool),
}

/// Joins roads end to end where they go on as one road (same name or ref, or nothing else
/// meets there), as (road, forward) runs.
fn strokes(roads: &[Road]) -> Vec<Vec<(usize, bool)>> {
    let mut ends: FnvHashMap<u64, Vec<usize>> = FnvHashMap::default();
    for (r, road) in roads.iter().enumerate() {
        let nodes = &road.way.nodes;
        ends.entry(nodes[0].id).or_default().push(r);
        ends.entry(nodes[nodes.len() - 1].id).or_default().push(r);
    }
    let same_road = |a: &ProcessedWay, b: &ProcessedWay| {
        let key = |w: &ProcessedWay, k: &str| w.tags.get(k).cloned();
        (key(a, "ref").is_some() && key(a, "ref") == key(b, "ref"))
            || (key(a, "name").is_some() && key(a, "name") == key(b, "name"))
    };
    let mut used = vec![false; roads.len()];
    let mut out = Vec::new();
    for start in 0..roads.len() {
        if used[start] {
            continue;
        }
        used[start] = true;
        let mut run = vec![(start, true)];
        // On from the tail, then from the head the other way.
        for tail in [true, false] {
            loop {
                let &(r, fwd) = if tail {
                    run.last().unwrap()
                } else {
                    run.first().unwrap()
                };
                let nodes = &roads[r].way.nodes;
                let at_end = fwd == tail;
                let node = if at_end {
                    nodes[nodes.len() - 1].id
                } else {
                    nodes[0].id
                };
                let here = &ends[&node];
                let next = here
                    .iter()
                    .copied()
                    .filter(|&o| o != r && !used[o])
                    .find(|&o| here.len() == 2 || same_road(roads[r].way, roads[o].way));
                let Some(o) = next else {
                    break;
                };
                used[o] = true;
                let o_starts_here = roads[o].way.nodes[0].id == node;
                if tail {
                    run.push((o, o_starts_here));
                } else {
                    run.insert(0, (o, !o_starts_here));
                }
            }
        }
        out.push(run);
    }
    out
}

/// Samples every `step` blocks along a stroke.
fn sample(
    run: &[(usize, bool)],
    roads: &[Road],
    step: f64,
    built: &dyn Fn(f64, f64) -> Option<bool>,
) -> Vec<Sample> {
    let mut out = Vec::new();
    let mut carry = 0.0;
    for &(r, fwd) in run {
        let road = &roads[r];
        let nodes = &road.way.nodes;
        let (along, against) = if fwd {
            road.flows
        } else {
            (road.flows.1, road.flows.0)
        };
        let signable =
            way_carries_signs(road.way) && road.way.tags.get("bridge").is_none_or(|b| b == "no");
        let pts: Vec<&ProcessedNode> = if fwd {
            nodes.iter().collect()
        } else {
            nodes.iter().rev().collect()
        };
        for pair in pts.windows(2) {
            let (ax, az) = (pair[0].x as f64, pair[0].z as f64);
            let (bx, bz) = (pair[1].x as f64, pair[1].z as f64);
            let len = ((bx - ax).powi(2) + (bz - az).powi(2)).sqrt();
            if len < 1e-6 {
                continue;
            }
            let dir = ((bx - ax) / len, (bz - az) / len);
            let mut t = carry;
            while t < len {
                let (x, z) = (ax + dir.0 * t, az + dir.1 * t);
                out.push(Sample {
                    x,
                    z,
                    road: r,
                    dir,
                    built: built(x, z),
                    along,
                    against,
                    signable,
                });
                t += step;
            }
            carry = t - len;
        }
    }
    out
}

fn dist(a: (f64, f64), b: (f64, f64)) -> f64 {
    ((a.0 - b.0).powi(2) + (a.1 - b.1).powi(2)).sqrt()
}

/// The places traffic at `from` heading on to `ahead` may be entering, the nearest for its
/// size first: within reach, and the road getting closer.
fn candidates(places: &[Place], from: (f64, f64), ahead: (f64, f64), scale: f64) -> Vec<&Place> {
    let mut found: Vec<(f64, &Place)> = places
        .iter()
        .filter_map(|p| {
            let d0 = dist(from, (p.x, p.z));
            let d1 = dist(ahead, (p.x, p.z));
            let nearing = d1 < d0 - 30.0 * scale || d1 < 400.0 * scale;
            (d0 <= p.reach && nearing).then_some((d0 / p.reach, p))
        })
        .collect();
    found.sort_by(|a, b| a.0.total_cmp(&b.0));
    found.into_iter().map(|(_, p)| p).collect()
}

/// Keys a town limit sign is mapped under, and the values that make one: the generic tag
/// and the German codes for the start (310) and end (311) of a town. The data filters
/// fetch these too.
pub(crate) const TOWN_LIMIT_KEYS: &[&str] = &[
    "traffic_sign",
    "traffic_sign:forward",
    "traffic_sign:backward",
];
pub(crate) const TOWN_LIMIT_VALUES: &[&str] = &["city_limit", "DE:310", "DE:311"];

/// Whether a `traffic_sign` value includes a town limit sign.
pub(crate) fn is_town_limit_value(v: &str) -> bool {
    TOWN_LIMIT_VALUES.iter().any(|t| v.contains(t))
}

/// Whether a mapped sign's tags make it a town limit sign.
pub(crate) fn is_town_limit(tags: &HashMap<String, String>) -> bool {
    TOWN_LIMIT_KEYS
        .iter()
        .any(|k| tags.get(*k).is_some_and(|v| is_town_limit_value(v)))
}

/// For a mapped sign on a way, whether traffic entering the town goes along the way
/// (`Some(true)`), against it, or the tags do not say.
fn mapped_entry(tags: &HashMap<String, String>) -> Option<bool> {
    let tag = |k: &str| tags.get(k).map(String::as_str);
    let has = |k: &str| tag(k).is_some_and(is_town_limit_value);
    let applies_forward = match (has("traffic_sign:forward"), has("traffic_sign:backward")) {
        (true, false) => Some(true),
        (false, true) => Some(false),
        _ => match tag("traffic_sign:direction").or(tag("direction")) {
            Some("forward") => Some(true),
            Some("backward") => Some(false),
            _ => None,
        },
    }?;
    // An end sign faces traffic leaving: tagged so, or mapped only as the German end sign.
    let only_end = TOWN_LIMIT_KEYS
        .iter()
        .filter_map(|k| tag(k))
        .filter(|v| is_town_limit_value(v))
        .all(|v| v.contains("DE:311") && !v.contains("DE:310") && !v.contains("city_limit"));
    Some(if tag("city_limit") == Some("end") || only_end {
        !applies_forward
    } else {
        applies_forward
    })
}

/// A sign found: where, the heading of traffic entering, the town, and the road.
type Found = (f64, f64, (f64, f64), String, usize);

/// Works out every town sign of the run. `bounds` is the area whose buildings were fetched.
pub fn plan(elements: &[ProcessedElement], style: Style, scale: f64, bounds: &XZBBox) -> TownPlan {
    let roads: Vec<Road> = elements
        .iter()
        .filter_map(|e| match e {
            ProcessedElement::Way(w) if signed_road(w).is_some() => Some(Road {
                way: w,
                flows: flows(w),
            }),
            _ => None,
        })
        .collect();
    if roads.is_empty() {
        return TownPlan::default();
    }
    let scale = scale.max(0.05);
    let step = (STEP_M * scale).max(2.0);
    let density = Density::of(elements, (CELL_M * scale).max(4.0));
    let edge = EDGE_M * scale;
    let (x0, x1) = (bounds.min_x() as f64 + edge, bounds.max_x() as f64 - edge);
    let (z0, z1) = (bounds.min_z() as f64 + edge, bounds.max_z() as f64 - edge);
    let built = |x: f64, z: f64| {
        (x >= x0 && x <= x1 && z >= z0 && z <= z1).then(|| density.around(x, z) >= BUILT_MIN)
    };

    let mut places: Vec<Place> = Vec::new();
    let mut mapped: Vec<&ProcessedNode> = Vec::new();
    for element in elements {
        let ProcessedElement::Node(node) = element else {
            continue;
        };
        if is_town_limit(&node.tags) {
            mapped.push(node);
            continue;
        }
        let Some(name) = sign_name(&node.tags) else {
            continue;
        };
        let population = population(&node.tags);
        let big = population.is_some_and(|p| p >= 1_000_000);
        let (reach_m, radius_m) = match node.tags.get("place").map(String::as_str) {
            Some("city") if big => (25_000.0, 15_000.0),
            Some("city") => (12_000.0, 4_000.0),
            Some("town") => (5_000.0, 1_500.0),
            Some("village") => (2_500.0, 400.0),
            _ => continue,
        };
        // Built up at some 2,500 people a square kilometre, where the count is known.
        let radius_m = population.map_or(radius_m, |p| {
            ((p as f64 / 2_500.0 / std::f64::consts::PI).sqrt() * 1_000.0).clamp(250.0, 25_000.0)
        });
        places.push(Place {
            x: node.x as f64,
            z: node.z as f64,
            name,
            reach: reach_m * scale,
            radius: radius_m * scale,
            population,
        });
    }

    let look = look(&style);
    let panels = |name: &str| -> Option<(DecalKey, Option<DecalKey>)> {
        let population = look
            .population
            .then(|| {
                places
                    .iter()
                    .find(|p| p.name == name)
                    .and_then(|p| p.population)
            })
            .flatten()
            .map(|p| format!("POP {}", thousands(p)));
        let mut lines = vec![Line {
            text: name.to_string(),
            tint: None,
        }];
        lines.extend(population.map(|text| Line { text, tint: None }));
        let make = |ended| {
            GuidePanel::new(
                Layout::Europe,
                look.bg,
                Kind::Place {
                    border: look.border,
                    ended,
                },
                Side::Right,
                None,
                Vec::new(),
                lines.clone(),
            )
            .map(|p| DecalKey::Guide(Box::new(p)))
        };
        let front = make(false)?;
        Some((front, if look.ended { make(true) } else { None }))
    };

    let runs = strokes(&roads);
    let sampled: Vec<Vec<Sample>> = runs
        .iter()
        .map(|run| sample(run, &roads, step, &built))
        .collect();
    // (x, z, entering heading, name, road) of each sign, mapped ones first.
    let mut signs: Vec<Found> = Vec::new();

    // Mapped signs, put on the nearest sample of a road.
    if !mapped.is_empty() {
        let cell = 64.0;
        let mut index: FnvHashMap<(i32, i32), Vec<(usize, usize)>> = FnvHashMap::default();
        for (s, samples) in sampled.iter().enumerate() {
            for (i, p) in samples.iter().enumerate() {
                index
                    .entry(((p.x / cell).floor() as i32, (p.z / cell).floor() as i32))
                    .or_default()
                    .push((s, i));
            }
        }
        let on_way: FnvHashSet<u64> = mapped.iter().map(|n| n.id).collect();
        let mut node_way: FnvHashMap<u64, (usize, bool)> = FnvHashMap::default();
        for (s, run) in runs.iter().enumerate() {
            for &(r, fwd) in run {
                for n in &roads[r].way.nodes {
                    if on_way.contains(&n.id) {
                        node_way.insert(n.id, (s, fwd));
                    }
                }
            }
        }
        let snap = (SNAP_M * scale).max(4.0);
        let look_ahead = ((BUILT_M * scale) / step).ceil() as usize;
        for node in &mapped {
            let (nx, nz) = (node.x as f64, node.z as f64);
            let (cx, cz) = ((nx / cell).floor() as i32, (nz / cell).floor() as i32);
            let nearest = (-1..=1)
                .flat_map(|dz| (-1..=1).map(move |dx| (cx + dx, cz + dz)))
                .filter_map(|c| index.get(&c))
                .flatten()
                .map(|&(s, i)| (dist((nx, nz), (sampled[s][i].x, sampled[s][i].z)), s, i))
                .filter(|(d, s, _)| *d <= snap && node_way.get(&node.id).is_none_or(|w| w.0 == *s))
                .min_by(|a, b| a.0.total_cmp(&b.0));
            let Some((_, s, i)) = nearest else {
                continue;
            };
            let samples = &sampled[s];
            // Entering along the stroke or against it, from the tags or else towards the
            // building, or the place of the sign's name.
            let ahead_sum = |forward: bool| -> u32 {
                (1..=look_ahead)
                    .filter_map(|k| {
                        let j = if forward {
                            i.checked_add(k)
                        } else {
                            i.checked_sub(k)
                        }?;
                        samples.get(j).map(|p| density.around(p.x, p.z))
                    })
                    .sum()
            };
            let named = sign_name(&node.tags);
            let named = named.as_deref();
            let along = match (mapped_entry(&node.tags), node_way.get(&node.id)) {
                (Some(way_forward), Some(&(_, fwd))) => way_forward == fwd,
                _ => {
                    let (a, b) = (ahead_sum(true), ahead_sum(false));
                    if a != b {
                        a > b
                    } else if let Some(p) = named.and_then(|n| places.iter().find(|p| p.name == n))
                    {
                        let fwd = samples.get(i + 1).unwrap_or(&samples[i]);
                        dist((fwd.x, fwd.z), (p.x, p.z))
                            < dist((samples[i].x, samples[i].z), (p.x, p.z))
                    } else {
                        continue;
                    }
                }
            };
            let here = samples[i];
            if !(if along { here.along } else { here.against }) || !here.signable {
                continue;
            }
            let dir = if along {
                here.dir
            } else {
                (-here.dir.0, -here.dir.1)
            };
            let name = match named {
                Some(n) => n.to_string(),
                None => {
                    let far = if along {
                        samples.get(i + look_ahead).or(samples.last())
                    } else {
                        samples
                            .get(i.saturating_sub(look_ahead))
                            .or(samples.first())
                    }
                    .map(|p| (p.x, p.z))
                    .unwrap_or((here.x, here.z));
                    match candidates(&places, (here.x, here.z), far, scale).first() {
                        Some(p) => p.name.clone(),
                        None => continue,
                    }
                }
            };
            signs.push((here.x, here.z, dir, name, here.road));
        }
    }
    let mapped_count = signs.len();

    // Entrances worked out from the building along each road.
    let open_n = ((OPEN_M * scale) / step).ceil() as usize;
    let built_n = ((BUILT_M * scale) / step).ceil() as usize;
    let gap_n = ((GAP_M * scale) / step).ceil() as usize;
    for samples in &sampled {
        if samples.len() < open_n + built_n {
            continue;
        }
        for along in [true, false] {
            let at = |k: usize| {
                if along {
                    samples[k]
                } else {
                    samples[samples.len() - 1 - k]
                }
            };
            // Whether, from pass position `k`, building runs on with no long break until it
            // is near `place`, or the road or the data ends first.
            let long_gap = ((LONG_GAP_M * scale) / step).ceil() as usize;
            let reaches = |k: usize, place: &Place| {
                let near = place.radius.max(400.0 * scale);
                let mut gap = 0;
                // Where the road or the data ends first, only a place close by is taken.
                let close = |q: &Sample| dist((q.x, q.z), (place.x, place.z)) <= near * 2.0;
                for j in k..samples.len() {
                    let q = at(j);
                    if dist((q.x, q.z), (place.x, place.z)) <= near {
                        return true;
                    }
                    match q.built {
                        Some(true) => gap = 0,
                        Some(false) => {
                            gap += 1;
                            if gap > long_gap {
                                return false;
                            }
                        }
                        None => return close(&q),
                    }
                }
                close(&at(samples.len() - 1))
            };
            let mut entered: Vec<&str> = Vec::new();
            let mut open = 0usize;
            let mut k = 0usize;
            while k < samples.len() {
                let p = at(k);
                match p.built {
                    Some(false) => {
                        open += 1;
                        k += 1;
                        continue;
                    }
                    None => {
                        open = 0;
                        k += 1;
                        continue;
                    }
                    Some(true) => {}
                }
                let entrance = open >= open_n;
                open = 0;
                if !entrance {
                    k += 1;
                    continue;
                }
                // Building must run on, with only short breaks, and the data must hold.
                let mut gap = 0;
                let holds = (k..k + built_n).all(|j| {
                    if j >= samples.len() {
                        return false;
                    }
                    match at(j).built {
                        Some(true) => {
                            gap = 0;
                            true
                        }
                        Some(false) => {
                            gap += 1;
                            gap <= gap_n
                        }
                        None => false,
                    }
                });
                let passable = if along { p.along } else { p.against };
                if holds && passable && p.signable {
                    let dir = if along { p.dir } else { (-p.dir.0, -p.dir.1) };
                    let ahead = at(k + built_n - 1);
                    // Not deep inside the place (a park or a rail yard crossed in town), not
                    // one the road is already in, and the building must lead to it.
                    let place = candidates(&places, (p.x, p.z), (ahead.x, ahead.z), scale)
                        .into_iter()
                        .find(|c| {
                            dist((p.x, p.z), (c.x, c.z)) >= c.radius * DEEP_INSIDE
                                && !entered.contains(&c.name.as_str())
                                && reaches(k, c)
                        });
                    if let Some(place) = place {
                        entered.push(&place.name);
                        signs.push((p.x, p.z, dir, place.name.clone(), p.road));
                    }
                }
                k += built_n.max(1);
            }
        }
    }

    // One sign per entrance. Mapped ones mapped twice (once per face) are one; a sign worked
    // out here keeps clear of every mapped one and of another for the same town and heading.
    let clear = KEEP_CLEAR_M * scale;
    let twin = 80.0 * scale;
    let mut kept: Vec<Found> = Vec::new();
    for (n, sign) in signs.into_iter().enumerate() {
        let worked_out = n >= mapped_count;
        let clash = kept.iter().enumerate().any(|(m, k)| {
            let d = dist((sign.0, sign.1), (k.0, k.1));
            let same = sign.3 == k.3 && sign.2 .0 * k.2 .0 + sign.2 .1 * k.2 .1 > 0.5;
            match (worked_out, m < mapped_count) {
                (true, true) => d < clear,
                (true, false) => d < clear && same,
                _ => d < twin && same,
            }
        });
        if !clash {
            kept.push(sign);
        }
    }

    let mut plan = TownPlan {
        drives_on_left: style.drives_on_left(),
        ..TownPlan::default()
    };
    let mut made: HashMap<String, Option<(DecalKey, Option<DecalKey>)>> = HashMap::new();
    for (x, z, dir, name, r) in kept {
        let Some((front, back)) = made
            .entry(name.clone())
            .or_insert_with(|| panels(&name))
            .clone()
        else {
            continue;
        };
        let road = &roads[r];
        let highway = signed_road(road.way).unwrap_or("tertiary");
        plan.sites.entry(road.way.id).or_default().push(TownSite {
            x: x.round() as i32,
            z: z.round() as i32,
            dir,
            half: highway_block_range(highway, &road.way.tags, scale),
            front,
            back,
        });
    }
    plan
}

/// 12345 as "12,345".
fn thousands(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

// ---------- building ----------

/// Builds the town signs standing on `way`, those in this tile.
pub fn place_for_way(
    editor: &mut WorldEditor,
    way: &ProcessedWay,
    footprints: &BuildingFootprintBitmap,
    bridges: &BridgeSurfaceMap,
) {
    let Some(ctx) = editor.signage() else {
        return;
    };
    let left = ctx.town.drives_on_left;
    for site in ctx.town.sites_for(way.id) {
        if !editor.owns(site.x, site.z) {
            continue;
        }
        if let Some((x, y, z)) = build(editor, site, footprints, bridges, left) {
            ctx.note("town signs", x, y, z);
        }
    }
}

/// A board on posts beside the road at `site`, facing traffic entering, the struck-through
/// name on its back. Returns the top-left host, or None where there is no room.
fn build(
    editor: &mut WorldEditor,
    site: &TownSite,
    footprints: &BuildingFootprintBitmap,
    bridges: &BridgeSurfaceMap,
    drives_on_left: bool,
) -> Option<(i32, i32, i32)> {
    let (cols, rows) = match &site.front {
        DecalKey::Guide(p) => p.dims(),
        _ => return None,
    };
    let (cols, rows) = (cols as i32, rows as i32);
    let facing = facing_against(site.dir);
    let ((rx, rz), (fx, fz)) = axes(facing);
    // The kerb side of traffic entering, and which way along the board that is.
    let (dx, dz) = site.dir;
    let kerb = if drives_on_left { (dz, -dx) } else { (-dz, dx) };
    let out = if kerb.0 * rx as f64 + kerb.1 * rz as f64 >= 0.0 {
        1
    } else {
        -1
    };
    let free =
        |x: i32, y: i32, z: i32| editor.cell_open_at(x, y, z) && !editor.cell_has_frame(x, y, z);
    for k in site.half + 2..=site.half + 6 {
        let x0 = site.x + (kerb.0 * k as f64).round() as i32;
        let z0 = site.z + (kerb.1 * k as f64).round() as i32;
        let cells: Vec<(i32, i32)> = (0..cols)
            .map(|j| (x0 + rx * out * j, z0 + rz * out * j))
            .collect();
        let ground_ok = cells.iter().all(|&(x, z)| {
            editor.in_bounds(x, z)
                && clear_of_ways(editor, x, z)
                && !footprints.contains(x, z)
                && !bridges.contains(x, z)
                && !editor.is_lc_water(x, z)
        });
        if !ground_ok {
            continue;
        }
        let grounds: Vec<i32> = cells
            .iter()
            .map(|&(x, z)| editor.get_ground_level(x, z))
            .collect();
        let (lo, hi) = (*grounds.iter().min()?, *grounds.iter().max()?);
        if hi - lo > 1 {
            continue;
        }
        let bottom = hi + 1 + POST_UNDER;
        let top = bottom + rows - 1;
        let posts: Vec<usize> = if cols >= 2 {
            vec![0, cols as usize - 1]
        } else {
            vec![0]
        };
        let roomy = cells.iter().enumerate().all(|(j, &(x, z))| {
            let from = if posts.contains(&j) {
                grounds[j] + 1
            } else {
                bottom
            };
            (from..=top).all(|y| free(x, y, z))
                && (bottom..=top).all(|y| free(x + fx, y, z + fz) && free(x - fx, y, z - fz))
        });
        if !roomy {
            continue;
        }
        // Top-left as each viewer sees it: the board runs along `out` to the viewer's right
        // or left. Nothing is built unless the front will hang on it.
        let (first, last) = (cells[0], cells[cols as usize - 1]);
        let (front_left, back_left) = if out == 1 {
            (first, last)
        } else {
            (last, first)
        };
        if !editor.decal_panel_fits(front_left.0, top, front_left.1, facing, &site.front) {
            continue;
        }
        let behind = crate::element_processing::signage::opposite(facing);
        let back = site
            .back
            .as_ref()
            .filter(|b| editor.decal_panel_fits(back_left.0, top, back_left.1, behind, b));
        for &j in &posts {
            let (x, z) = cells[j];
            for y in grounds[j] + 1..bottom {
                put(editor, POST, x, y, z);
            }
        }
        for &(x, z) in &cells {
            for y in bottom..=top {
                put(editor, BOARD, x, y, z);
            }
        }
        let placed = editor.place_decal_panel(
            front_left.0,
            top,
            front_left.1,
            facing,
            &site.front,
            false,
            true,
        );
        if let Some(back) = back {
            editor.place_decal_panel(back_left.0, top, back_left.1, behind, back, false, true);
        }
        return placed.then_some((front_left.0, top, front_left.1));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::element_processing::building_test_support::{tag_map, test_editor};
    use crate::element_processing::signage::SignageContext;
    use std::sync::Arc;

    fn node(id: u64, x: i32, z: i32, tags: &[(&str, &str)]) -> ProcessedNode {
        ProcessedNode {
            id,
            tags: tag_map(tags).into(),
            x,
            z,
        }
    }

    fn germany() -> Style {
        Style::for_country(Some("DE"), false)
    }

    fn bounds() -> XZBBox {
        XZBBox::rect_from_xz_lengths(2400.0, 400.0).unwrap()
    }

    /// A secondary road along z = 200 from x = 0 to 2399 through a village of houses either
    /// side from x = 900 to 1500, the village's node in its middle, plus `extra`.
    fn village(
        road_nodes: Vec<ProcessedNode>,
        extra: Vec<ProcessedElement>,
    ) -> Vec<ProcessedElement> {
        let mut out = vec![ProcessedElement::Way(ProcessedWay {
            id: 1,
            nodes: road_nodes,
            tags: tag_map(&[("highway", "secondary")]),
        })];
        let mut id = 100;
        for x in (900..=1500).step_by(25) {
            for z in [184, 212] {
                id += 1;
                let corners = [(x, z), (x + 8, z), (x + 8, z + 6), (x, z + 6), (x, z)];
                out.push(ProcessedElement::Way(ProcessedWay {
                    id,
                    nodes: corners
                        .iter()
                        .enumerate()
                        .map(|(k, &(cx, cz))| node(id * 10 + k as u64 % 4, cx, cz, &[]))
                        .collect(),
                    tags: tag_map(&[("building", "house")]),
                }));
            }
        }
        out.push(ProcessedElement::Node(node(
            9,
            1200,
            200,
            &[("place", "village"), ("name", "Hausen")],
        )));
        out.extend(extra);
        out
    }

    fn straight_road() -> Vec<ProcessedNode> {
        vec![node(1, 0, 200, &[]), node(2, 2399, 200, &[])]
    }

    fn sites(plan: &TownPlan) -> Vec<&TownSite> {
        let mut v: Vec<&TownSite> = plan.all().map(|(_, s)| s).collect();
        v.sort_by_key(|s| s.x);
        v
    }

    fn says(key: &DecalKey) -> String {
        format!("{key:?}")
    }

    #[test]
    fn a_village_gets_a_sign_at_each_end_facing_traffic_coming_in() {
        let plan = plan(&village(straight_road(), vec![]), germany(), 1.0, &bounds());
        let s = sites(&plan);
        assert_eq!(
            s.len(),
            2,
            "{:?}",
            s.iter().map(|s| (s.x, s.dir)).collect::<Vec<_>>()
        );
        // Short of the first houses, heading in; and past the last, heading back in.
        assert!(
            (820..900).contains(&s[0].x) && s[0].dir.0 > 0.99,
            "{:?}",
            (s[0].x, s[0].dir)
        );
        assert!(
            (1500..1580).contains(&s[1].x) && s[1].dir.0 < -0.99,
            "{:?}",
            (s[1].x, s[1].dir)
        );
        assert!(says(&s[0].front).contains("Hausen"));
        // German signs strike the name through on the back.
        assert!(s[0]
            .back
            .as_ref()
            .is_some_and(|b| says(b).contains("ended: true")));
    }

    #[test]
    fn a_farm_or_a_nameless_cluster_gets_no_sign() {
        // Just a farm's worth of buildings: four houses over 75 blocks.
        let farm: Vec<ProcessedElement> = village(straight_road(), vec![])
            .into_iter()
            .filter(|e| match e {
                ProcessedElement::Way(w) if w.tags.contains_key("building") => {
                    (900..975).contains(&w.nodes[0].x)
                }
                _ => true,
            })
            .collect();
        assert!(plan(&farm, germany(), 1.0, &bounds())
            .all()
            .next()
            .is_none());
        // Houses enough, but no place to name them after.
        let nameless: Vec<ProcessedElement> = village(straight_road(), vec![])
            .into_iter()
            .filter(|e| !matches!(e, ProcessedElement::Node(_)))
            .collect();
        assert!(plan(&nameless, germany(), 1.0, &bounds())
            .all()
            .next()
            .is_none());
    }

    #[test]
    fn building_cut_off_by_the_map_edge_is_no_entrance() {
        // The map ends 100 blocks before the village: no open country seen before it.
        let near_edge = XZBBox::rect_from_xz_lengths(2400.0, 400.0).unwrap();
        let elements = village(straight_road(), vec![]);
        let shifted: Vec<ProcessedElement> = elements
            .into_iter()
            .map(|mut e| {
                match &mut e {
                    ProcessedElement::Way(w) => {
                        for n in &mut w.nodes {
                            if w.tags.contains_key("building") {
                                n.x -= 700;
                            }
                        }
                    }
                    ProcessedElement::Node(n) => n.x -= 700,
                    _ => {}
                }
                e
            })
            .collect();
        let s: Vec<i32> = plan(&shifted, germany(), 1.0, &near_edge)
            .all()
            .map(|(_, s)| s.x)
            .collect();
        assert!(s.iter().all(|&x| x > 700), "only the far end: {s:?}");
    }

    #[test]
    fn a_mapped_sign_stands_where_it_is_mapped_and_faces_into_the_town() {
        let sign = node(
            3,
            850,
            200,
            &[("traffic_sign", "city_limit"), ("name", "Hausen")],
        );
        let road = vec![node(1, 0, 200, &[]), sign.clone(), node(2, 2399, 200, &[])];
        let plan = plan(
            &village(road, vec![ProcessedElement::Node(sign)]),
            germany(),
            1.0,
            &bounds(),
        );
        let s = sites(&plan);
        assert_eq!(s.len(), 2);
        // The mapped one, not one worked out next to it; the far end is still worked out.
        assert!(
            (848..=852).contains(&s[0].x) && s[0].dir.0 > 0.99,
            "{:?}",
            (s[0].x, s[0].dir)
        );
        assert!(s[1].x > 1500);
    }

    #[test]
    fn a_mapped_sign_s_direction_tags_are_followed() {
        // Mapped as the end sign for traffic going along the way: entering is against it.
        let sign = node(
            3,
            1600,
            200,
            &[
                ("traffic_sign", "city_limit"),
                ("name", "Hausen"),
                ("city_limit", "end"),
                ("direction", "forward"),
            ],
        );
        let road = vec![node(1, 0, 200, &[]), sign.clone(), node(2, 2399, 200, &[])];
        let plan = plan(
            &village(road, vec![ProcessedElement::Node(sign)]),
            germany(),
            1.0,
            &bounds(),
        );
        let mapped = plan
            .all()
            .map(|(_, s)| s)
            .find(|s| s.x == 1600)
            .expect("mapped sign");
        assert!(mapped.dir.0 < -0.99);
        assert_eq!(
            mapped_entry(&tag_map(&[("traffic_sign:backward", "city_limit")])),
            Some(false)
        );
        assert_eq!(
            mapped_entry(&tag_map(&[("traffic_sign", "city_limit")])),
            None
        );
        // The German end sign faces traffic leaving.
        assert_eq!(
            mapped_entry(&tag_map(&[
                ("traffic_sign", "DE:311"),
                ("direction", "forward")
            ])),
            Some(false)
        );
        assert!(is_town_limit(&tag_map(&[(
            "traffic_sign:forward",
            "DE:310"
        )])));
        assert!(!is_town_limit(&tag_map(&[("traffic_sign", "DE:274")])));
    }

    #[test]
    fn north_american_signs_are_green_with_the_population() {
        let mut elements = village(straight_road(), vec![]);
        for e in &mut elements {
            if let ProcessedElement::Node(n) = e {
                let mut tags = tag_map(&[
                    ("place", "town"),
                    ("name", "Tipton"),
                    ("population", "3206"),
                ]);
                tags.shrink_to_fit();
                n.tags = tags.into();
            }
        }
        let plan = plan(
            &elements,
            Style::for_country(Some("US"), false),
            1.0,
            &bounds(),
        );
        let s = sites(&plan);
        assert!(!s.is_empty());
        let front = says(&s[0].front);
        assert!(
            front.contains("Green") && front.contains("POP 3,206"),
            "{front}"
        );
        assert!(s[0].back.is_none());
        assert_eq!(thousands(1234567), "1,234,567");
        assert_eq!(thousands(999), "999");
    }

    #[test]
    fn a_park_crossed_inside_the_town_is_no_new_entrance() {
        // Houses from x = 900 to 1300, a 500 block park, then more: the road is still in
        // Hausen past the park.
        let elements: Vec<ProcessedElement> = village(straight_road(), vec![])
            .into_iter()
            .filter(|e| match e {
                ProcessedElement::Way(w) if w.tags.contains_key("building") => w.nodes[0].x < 1300,
                _ => true,
            })
            .collect();
        let mut longer = elements;
        let mut id = 5000;
        for x in (1800..=2100).step_by(25) {
            for z in [184, 212] {
                id += 1;
                let corners = [(x, z), (x + 8, z), (x + 8, z + 6), (x, z + 6)];
                longer.push(ProcessedElement::Way(ProcessedWay {
                    id,
                    nodes: corners
                        .iter()
                        .enumerate()
                        .map(|(k, &(cx, cz))| node(id * 10 + k as u64, cx, cz, &[]))
                        .collect(),
                    tags: tag_map(&[("building", "house")]),
                }));
            }
        }
        let planned = plan(&longer, germany(), 1.0, &bounds());
        let s = sites(&planned);
        let east: Vec<i32> = s.iter().filter(|s| s.dir.0 > 0.0).map(|s| s.x).collect();
        assert_eq!(east.len(), 1, "one way into Hausen heading east: {east:?}");
    }

    #[test]
    fn a_name_the_fonts_lack_falls_back_to_english_or_is_left_out() {
        assert_eq!(
            sign_name(&tag_map(&[
                ("name", "東広島"),
                ("name:en", "Higashihiroshima")
            ]))
            .as_deref(),
            Some("Higashihiroshima")
        );
        assert_eq!(sign_name(&tag_map(&[("name", "東広島")])), None);
        assert_eq!(
            sign_name(&tag_map(&[("name", "Köln")])).as_deref(),
            Some("Köln")
        );
    }

    #[test]
    fn trimming_drops_the_backs_then_whole_towns() {
        let mut plan = plan(&village(straight_road(), vec![]), germany(), 1.0, &bounds());
        let front = plan.all().next().expect("a sign").1.front.dims();
        plan.trim(front.0 * front.1);
        assert!(plan.all().all(|(_, s)| s.back.is_none()));
        assert_eq!(plan.all().count(), 2);
        plan.trim(0);
        assert!(plan.all().next().is_none());
    }

    #[test]
    fn the_sign_stands_off_the_road_on_the_kerb_side_with_both_faces() {
        let xzbbox = XZBBox::rect_from_xz_lengths(128.0, 128.0).unwrap();
        let mut editor = test_editor(&xzbbox);
        let mut carriageway = crate::floodfill_cache::CoordinateBitmap::new(&xzbbox);
        for x in 0..128 {
            for z in 60..=68 {
                carriageway.set(x, z);
            }
        }
        editor.set_carriageway(Arc::new(carriageway));
        let panel = |ended| {
            DecalKey::Guide(Box::new(
                GuidePanel::new(
                    Layout::Europe,
                    Tint::Yellow,
                    Kind::Place {
                        border: Tint::Black,
                        ended,
                    },
                    Side::Right,
                    None,
                    Vec::new(),
                    vec![Line {
                        text: "Hausen".into(),
                        tint: None,
                    }],
                )
                .unwrap(),
            ))
        };
        let site = TownSite {
            x: 40,
            z: 64,
            dir: (1.0, 0.0),
            half: 4,
            front: panel(false),
            back: Some(panel(true)),
        };
        let mut ctx = SignageContext::with_keys(vec![panel(false), panel(true)]);
        ctx.town.sites.insert(1, vec![site]);
        editor.set_map_decals(true);
        editor.set_signage(Arc::new(ctx));
        let way = ProcessedWay {
            id: 1,
            nodes: vec![node(1, 0, 64, &[]), node(2, 127, 64, &[])],
            tags: tag_map(&[("highway", "secondary")]),
        };
        let empty = crate::floodfill_cache::CoordinateBitmap::new_empty();
        place_for_way(&mut editor, &way, &empty, &BridgeSurfaceMap::empty());
        let frames = editor.item_frames();
        // Eastbound traffic keeps right, to the south (+z): the board runs south from past the
        // kerb, its face on the west side towards traffic and the struck-through one east.
        assert!(!frames.is_empty());
        let west: Vec<_> = frames.iter().filter(|f| f.x == 39).collect();
        let east: Vec<_> = frames.iter().filter(|f| f.x == 41).collect();
        assert_eq!(west.len(), east.len(), "{frames:?}");
        assert!(
            frames.iter().all(|f| f.z > 68 && f.y > POST_UNDER),
            "{frames:?}"
        );
        assert_eq!(editor.get_block_absolute(40, 1, 70), Some(POST));
    }
}
