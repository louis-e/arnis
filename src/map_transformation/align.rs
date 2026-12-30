//! "Align to Streets": the world turn that lays most building walls along the block grid.

use rayon::prelude::*;

use std::collections::HashMap;
use std::sync::Arc;

use crate::args::Args;
use crate::coordinate_system::cartesian::{XZBBox, XZPoint};
use crate::coordinate_system::geographic::{LLBBox, LLPoint};
use crate::osm_parser::{
    OsmData, ProcessedElement, ProcessedMember, ProcessedMemberRole, ProcessedNode, ProcessedWay,
};
use crate::progress::{emit_gui_progress_update, MESSAGE_ONLY};

const BIN_DEG: f64 = 0.5;
const BINS: usize = 180;
/// A wall this close to an axis stands flat in blocks: one block of drift over about 20.
const ON_GRID_DEG: f64 = 3.0;
const ON_GRID_BINS: usize = 6;
/// Window the strongest direction settles in: holds a grid spread by rounding, not a second grid.
const SETTLE_DEG: f64 = 8.0;
/// Below this a wall of 30 blocks drifts less than one: turning would not show.
const MIN_TURN_DEG: f64 = 2.0;
/// Shorter pieces are curves or rounding: their direction is too coarse to count.
const MIN_PIECE: i64 = 4;
/// Less wall than this (in blocks) says too little; the roads are taken with it.
const MIN_LENGTH: f64 = 400.0;
/// A turn has to put this much more of the length on the grid to be worth north not being up.
const MIN_GAIN: f64 = 0.15;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Source {
    Buildings,
    BuildingsAndRoads,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Alignment {
    /// The clockwise turn in degrees, within ±45, that lines the strongest direction up.
    pub turn: f64,
    /// `turn` where it is worth it, else 0.
    pub rotation: f64,
    /// Share of the measured length on the grid unturned and after `turn`.
    pub before: f64,
    pub after: f64,
    pub source: Source,
}

/// Wall length per direction bin, with its direction at 4x the angle to place the winner between bins.
#[derive(Clone)]
struct Directions {
    length: [f64; BINS],
    cos4: [f64; BINS],
    sin4: [f64; BINS],
    total: f64,
}

impl Directions {
    fn new() -> Self {
        Directions {
            length: [0.0; BINS],
            cos4: [0.0; BINS],
            sin4: [0.0; BINS],
            total: 0.0,
        }
    }

    fn add_line(&mut self, nodes: &[ProcessedNode], area: &XZBBox) {
        for pair in nodes.windows(2) {
            let (dx, dz) = (
                i64::from(pair[1].x - pair[0].x),
                i64::from(pair[1].z - pair[0].z),
            );
            let mid = XZPoint::new((pair[0].x + pair[1].x) / 2, (pair[0].z + pair[1].z) / 2);
            if dx * dx + dz * dz < MIN_PIECE * MIN_PIECE || !area.contains(&mid) {
                continue;
            }
            let len = ((dx * dx + dz * dz) as f64).sqrt();
            let deg = (dz as f64).atan2(dx as f64).to_degrees().rem_euclid(90.0);
            let bin = ((deg / BIN_DEG) as usize).min(BINS - 1);
            let (s, c) = (4.0 * deg).to_radians().sin_cos();
            self.length[bin] += len;
            self.cos4[bin] += len * c;
            self.sin4[bin] += len * s;
            self.total += len;
        }
    }

    fn merge(mut self, other: &Directions) -> Self {
        for i in 0..BINS {
            self.length[i] += other.length[i];
            self.cos4[i] += other.cos4[i];
            self.sin4[i] += other.sin4[i];
        }
        self.total += other.total;
        self
    }

    /// The main direction in [0, 90): the smoothed peak, recentred on its weighted mean until it settles.
    fn strongest(&self) -> f64 {
        let ring = |i: isize| i.rem_euclid(BINS as isize) as usize;
        let k = ON_GRID_BINS as isize;
        let peak = (0..BINS)
            .map(|i| {
                let smooth: f64 = (-k..=k)
                    .map(|d| (k + 1 - d.abs()) as f64 * self.length[ring(i as isize + d)])
                    .sum();
                (smooth, i)
            })
            .max_by(|a, b| a.0.total_cmp(&b.0))
            .map_or(0, |(_, i)| i);
        let mut centre = (peak as f64 + 0.5) * BIN_DEG;
        for _ in 0..20 {
            let (mut c, mut s) = (0.0, 0.0);
            for (i, (&c4, &s4)) in self.cos4.iter().zip(&self.sin4).enumerate() {
                let off = ((i as f64 + 0.5) * BIN_DEG - centre + 45.0).rem_euclid(90.0) - 45.0;
                let weight = (1.0 - off.abs() / SETTLE_DEG).max(0.0);
                c += weight * c4;
                s += weight * s4;
            }
            let next = (s.atan2(c).to_degrees() / 4.0).rem_euclid(90.0);
            let moved = ((next - centre + 45.0).rem_euclid(90.0) - 45.0).abs();
            centre = next;
            if moved < 0.01 {
                break;
            }
        }
        centre
    }

    /// Share of the length within `tolerance` degrees of an axis once turned by `rotation`.
    fn on_grid(&self, rotation: f64, tolerance: f64) -> f64 {
        if self.total <= 0.0 {
            return 0.0;
        }
        let on: f64 = (0..BINS)
            .filter(|&i| {
                let deg = ((i as f64 + 0.5) * BIN_DEG + rotation).rem_euclid(90.0);
                deg.min(90.0 - deg) <= tolerance
            })
            .map(|i| self.length[i])
            .sum();
        on / self.total
    }
}

fn is_building(tags: &HashMap<String, String>) -> bool {
    tags.get("building").is_some_and(|v| v != "no")
}

fn is_road(tags: &HashMap<String, String>) -> bool {
    tags.get("highway").is_some_and(|v| {
        matches!(
            v.as_str(),
            "motorway"
                | "trunk"
                | "primary"
                | "secondary"
                | "tertiary"
                | "unclassified"
                | "residential"
                | "living_street"
                | "pedestrian"
        )
    })
}

/// The turn that puts most building walls inside `area` on the block grid; None with too few.
pub fn street_alignment(elements: &[ProcessedElement], area: &XZBBox) -> Option<Alignment> {
    // Boxed, so the fold moves pointers rather than the histograms.
    let fresh = || (Box::new(Directions::new()), Box::new(Directions::new()));
    let (walls, roads) = elements
        .par_iter()
        .fold(fresh, |(mut walls, mut roads), e| {
            match e {
                ProcessedElement::Way(w) if is_building(&w.tags) => walls.add_line(&w.nodes, area),
                ProcessedElement::Way(w) if is_road(&w.tags) => roads.add_line(&w.nodes, area),
                ProcessedElement::Relation(r) if is_building(&r.tags) => {
                    for m in &r.members {
                        if m.role == ProcessedMemberRole::Outer {
                            walls.add_line(&m.way.nodes, area);
                        }
                    }
                }
                _ => {}
            }
            (walls, roads)
        })
        .reduce(fresh, |a, b| {
            (Box::new(a.0.merge(&b.0)), Box::new(a.1.merge(&b.1)))
        });
    let (dirs, source) = if walls.total >= MIN_LENGTH {
        (*walls, Source::Buildings)
    } else {
        (walls.merge(&roads), Source::BuildingsAndRoads)
    };
    if dirs.total < MIN_LENGTH {
        return None;
    }
    let mut turn = -dirs.strongest();
    if turn <= -45.0 {
        turn += 90.0;
    }
    let turn = (turn * 10.0).round() / 10.0;
    // A small turn is judged on a tighter grid, or walls a couple of degrees off count as on it.
    let tolerance = (turn.abs() / 2.0).clamp(1.0, ON_GRID_DEG);
    let (before, after) = (dirs.on_grid(0.0, tolerance), dirs.on_grid(turn, tolerance));
    let worth = after - before >= MIN_GAIN && turn.abs() >= MIN_TURN_DEG;
    Some(Alignment {
        turn,
        rotation: if worth { turn } else { 0.0 },
        before,
        after,
        source,
    })
}

/// What Align to Streets decided, as the log and the status line say it.
#[derive(Debug, Clone, PartialEq)]
pub struct Decision {
    pub rotation: f64,
    pub full: String,
    pub short: String,
}

impl Decision {
    fn not_turned(full: &str, short: &str) -> Self {
        Decision {
            rotation: 0.0,
            full: format!("Align to streets: {full}, not turned"),
            short: format!("Not turned: {short}"),
        }
    }
}

/// The decision for `measure`, the alignment of the map in the area.
fn decide(args: &Args, measure: impl FnOnce() -> Option<Alignment>) -> Decision {
    let pct = |share: f64| (share * 100.0).round();
    // The per-position climate does not follow a turned ground (the CLI refuses the pair).
    if args.climate_mode == crate::climate_field::ClimateMode::PerPosition {
        return Decision::not_turned("not with the per-position climate", "per-position climate");
    }
    match measure() {
        None => Decision::not_turned(
            "too few buildings or streets to measure",
            "too few buildings",
        ),
        Some(a) if a.turn.abs() < MIN_TURN_DEG => Decision::not_turned(
            "the buildings' main direction already follows the block grid",
            "already on the grid",
        ),
        Some(a) if a.rotation == 0.0 => Decision::not_turned(
            &format!(
                "turning {:.1}° would put only {}% of walls on the block grid instead of {}%",
                a.turn,
                pct(a.after),
                pct(a.before)
            ),
            "no clear direction",
        ),
        Some(a) => {
            let what = match a.source {
                Source::Buildings => "walls",
                Source::BuildingsAndRoads => "walls and streets",
            };
            Decision {
                rotation: a.rotation,
                full: format!(
                    "Align to streets: turned {:.1}°, {}% of {what} on the block grid (was {}%)",
                    a.rotation,
                    pct(a.after),
                    pct(a.before)
                ),
                short: format!("Aligned to streets: {:.1}°", a.rotation),
            }
        }
    }
}

fn announce(args: &mut Args, decision: Decision) {
    args.rotation = decision.rotation;
    println!("{}", decision.full);
    emit_gui_progress_update(MESSAGE_ONLY, &decision.short);
}

/// Whether the turn is measured before the download, on the selection's buildings in the tile
/// archive, so the run can fetch the turned selection. Drawn shapes, a local file and runs without
/// the archive are measured after the parse instead, and turn with their own edges.
pub fn measures_before_fetch(args: &Args) -> bool {
    args.align_to_streets
        && args.shapes.is_none()
        && !args.one_world
        && args.one_world_run.is_none()
        && args.file.is_none()
        // Terrain Only loads OSM too, but keeps neither roads nor buildings.
        && args.body.is_earth()
        && !args.skip_objects()
        && !args.no_tile_archive
        && !args.osm_tiles_url.is_empty()
}

/// Past this width in metres the vote reads only the middle of the selection, a few archive tiles.
const VOTE_SPAN_M: f64 = 2500.0;

/// What the vote reads: the selection, or its middle where it is wider than `VOTE_SPAN_M`.
pub fn vote_window(bbox: &LLBBox) -> LLBBox {
    let (lo, hi) = (bbox.min(), bbox.max());
    let (lat, lng) = ((lo.lat() + hi.lat()) / 2.0, (lo.lng() + hi.lng()) / 2.0);
    let half_lat = (VOTE_SPAN_M / 2.0 / 111_195.0).min((hi.lat() - lo.lat()) / 2.0);
    let per_lng = 111_195.0 * lat.to_radians().cos().max(1e-6);
    let half_lng = (VOTE_SPAN_M / 2.0 / per_lng).min((hi.lng() - lo.lng()) / 2.0);
    LLBBox::new(
        lat - half_lat,
        lng - half_lng,
        lat + half_lat,
        lng + half_lng,
    )
    .unwrap_or(*bbox)
}

/// The last selection measured; no decision leaves the turn to the downloaded map.
type Measured = (String, Option<Decision>);
static LAST_MEASURED: std::sync::Mutex<Option<Measured>> = std::sync::Mutex::new(None);

const FEW: &str = "too few buildings in the tile archive";

/// What the decision for `bbox` depends on.
fn measure_key(args: &Args, bbox: &LLBBox) -> String {
    format!(
        "{bbox:?} {:?} {:?} {} {} {:?}",
        crate::projection::ProjectionSpec::from_args(args),
        args.mode,
        args.buildings,
        args.osm_tiles_url,
        args.climate_mode
    )
}

/// The decision for `bbox` the last measurement made, without reading anything.
#[cfg_attr(not(feature = "gui"), allow(dead_code))]
pub fn measured(args: &Args, bbox: &LLBBox) -> Option<Decision> {
    let key = measure_key(args, bbox);
    let last = LAST_MEASURED.lock().ok()?.clone()?;
    (last.0 == key).then_some(last.1).flatten()
}

/// The decision ahead of the download; too few buildings leave it to the downloaded map.
fn ahead(args: &Args, alignment: Option<Alignment>) -> Option<Decision> {
    alignment.map(|a| decide(args, || Some(a)))
}

/// The selection's decision from the tile archive, read quietly; Err when it cannot be read
/// without a download the run would not make anyway, or says too little.
pub fn measure_selection(args: &Args, bbox: &LLBBox) -> Result<Decision, String> {
    let key = measure_key(args, bbox);
    let last = LAST_MEASURED.lock().ok().and_then(|last| last.clone());
    if let Some((_, known)) = last.filter(|(k, _)| *k == key) {
        return known.ok_or_else(|| FEW.to_string());
    }
    let window = vote_window(bbox);
    let offline = args.offline || crate::net::offline();
    if offline && !crate::osm_tiles::cached(&args.osm_tiles_url, &window) {
        return Err("the tile archive is not in the cache".to_string());
    }
    let data = crate::osm_tiles::fetch_data_from_tiles_quietly_at(
        window,
        &args.osm_tiles_url,
        args.scale,
    )?;
    let decision = ahead(args, selection_alignment(args, &window, &data));
    if let Ok(mut last) = LAST_MEASURED.lock() {
        *last = Some((key, decision.clone()));
    }
    decision.ok_or_else(|| FEW.to_string())
}

/// With `--align-to-streets`, sets `args.rotation` from the selection's buildings before the
/// download and reports the choice. Without the archive the parse decides, as before.
pub fn settle_selection(args: &mut Args, bbox: &LLBBox) {
    if !measures_before_fetch(args) {
        return;
    }
    match measure_selection(args, bbox) {
        Ok(decision) => {
            args.turn_measured = true;
            announce(args, decision);
        }
        Err(e) => println!(
            "Align to streets: not measured ahead of the download ({e}); the downloaded map decides"
        ),
    }
}

/// With `--align-to-streets` and no turn measured before the download, sets `args.rotation`
/// from the map in `area` and reports the choice.
pub fn settle(args: &mut Args, elements: &[ProcessedElement], area: &XZBBox) {
    if !args.align_to_streets || args.turn_measured {
        return;
    }
    if args.skip_osm() {
        return no_map(args);
    }
    let decision = if args.mode.skip_objects() {
        Decision::not_turned("terrain only has no buildings or streets", "terrain only")
    } else {
        decide(args, || street_alignment(elements, area))
    };
    announce(args, decision);
}

/// The vote on the raw map: buildings and streets as the parser would place them in `bbox`.
fn selection_alignment(args: &Args, bbox: &LLBBox, data: &OsmData) -> Option<Alignment> {
    let (transformer, area) = crate::projection::ProjectionSpec::from_args(args)
        .transformer(bbox)
        .ok()?;
    street_alignment(&raw_elements(args, &transformer, data), &area)
}

/// The building and street ways of `data` in block space that the run's mode keeps.
fn raw_elements(
    args: &Args,
    transformer: &crate::coordinate_system::transformation::CoordTransformer,
    data: &OsmData,
) -> Vec<ProcessedElement> {
    let mut nodes: HashMap<u64, (i32, i32)> = HashMap::new();
    let mut ways: HashMap<u64, &[u64]> = HashMap::new();
    for e in data.elements() {
        match e.r#type.as_str() {
            "node" => {
                if let Some(p) = e.lat.zip(e.lon).and_then(|(a, b)| LLPoint::new(a, b).ok()) {
                    let xz = transformer.transform_point(p);
                    nodes.insert(e.id, (xz.x, xz.z));
                }
            }
            "way" => {
                ways.insert(e.id, e.nodes.as_deref().unwrap_or_default());
            }
            _ => {}
        }
    }
    let line = |id: u64, refs: &[u64], tags: HashMap<String, String>| ProcessedWay {
        id,
        nodes: refs
            .iter()
            .filter_map(|r| nodes.get(r).map(|&(x, z)| (r, x, z)))
            .map(|(&id, x, z)| ProcessedNode {
                id,
                tags: Default::default(),
                x,
                z,
            })
            .collect(),
        tags,
    };
    data.elements()
        .iter()
        .filter_map(|e| {
            let tags = e.tags.as_ref()?;
            let element = match e.r#type.as_str() {
                "way" if is_building(tags) || is_road(tags) => ProcessedElement::Way(line(
                    e.id,
                    e.nodes.as_deref().unwrap_or_default(),
                    tags.clone(),
                )),
                "relation" if is_building(tags) => {
                    ProcessedElement::Relation(crate::osm_parser::ProcessedRelation {
                        id: e.id,
                        tags: tags.clone(),
                        members: e
                            .members
                            .iter()
                            .filter(|m| m.r#type == "way" && m.role == "outer")
                            .filter_map(|m| {
                                let refs = ways.get(&m.r#ref)?;
                                Some(ProcessedMember {
                                    role: ProcessedMemberRole::Outer,
                                    way: Arc::new(line(m.r#ref, refs, HashMap::new())),
                                })
                            })
                            .collect(),
                    })
                }
                _ => return None,
            };
            crate::mode_filter::kept_for_mode(&element, args.mode, args.buildings)
                .then_some(element)
        })
        .collect()
}

/// Where no map is loaded (off Earth, or below the object scale) there is nothing to align to.
pub fn no_map(args: &Args) {
    if args.align_to_streets {
        println!("Align to streets: no buildings or streets are loaded at this scale, not turned");
        emit_gui_progress_update(MESSAGE_ONLY, "Not turned: no map at this scale");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::coordinate_system::cartesian::XZBBox;
    use crate::map_transformation::rotate::rotate_xz_point;
    use std::collections::HashMap;

    fn node(x: f64, z: f64) -> ProcessedNode {
        ProcessedNode {
            id: 0,
            tags: Default::default(),
            x: x.round() as i32,
            z: z.round() as i32,
        }
    }

    fn everywhere() -> XZBBox {
        XZBBox::rect_from_min_max(-5000, -5000, 5000, 5000).unwrap()
    }

    /// A row of `n` buildings `w` x `d` blocks, their walls at `deg` clockwise from east.
    fn block_row(deg: f64, n: usize, w: f64, d: f64, origin: (f64, f64)) -> Vec<ProcessedElement> {
        let (s, c) = deg.to_radians().sin_cos();
        let at = |u: f64, v: f64| node(origin.0 + u * c - v * s, origin.1 + u * s + v * c);
        (0..n)
            .map(|i| {
                let u = i as f64 * (w + 3.0);
                let mut tags = HashMap::new();
                tags.insert("building".to_string(), "yes".to_string());
                ProcessedElement::Way(crate::osm_parser::ProcessedWay {
                    id: i as u64,
                    nodes: vec![
                        at(u, 0.0),
                        at(u + w, 0.0),
                        at(u + w, d),
                        at(u, d),
                        at(u, 0.0),
                    ],
                    tags,
                })
            })
            .collect()
    }

    #[test]
    fn a_grid_at_an_angle_is_turned_onto_the_blocks() {
        for deg in [33.0, 57.0, 12.0, -21.0, 44.0] {
            let elements = block_row(deg, 40, 18.0, 12.0, (500.0, 500.0));
            let a = street_alignment(&elements, &everywhere()).unwrap();
            let folded = (deg + a.rotation).rem_euclid(90.0);
            assert!(
                folded.min(90.0 - folded) < 0.4,
                "{deg}: turned {}",
                a.rotation
            );
            assert!(a.rotation.abs() <= 45.0);
            // Corners rounded to whole blocks leave some short walls a few degrees off.
            assert!(a.after > a.before + 0.4, "{a:?}");
        }
    }

    #[test]
    fn the_turn_matches_the_world_rotation() {
        let elements = block_row(33.0, 40, 18.0, 12.0, (500.0, 500.0));
        let turn = street_alignment(&elements, &everywhere()).unwrap().rotation;
        let bbox = XZBBox::rect_from_xz_lengths(1000.0, 1000.0).unwrap();
        let ProcessedElement::Way(w) = &elements[0] else {
            unreachable!()
        };
        let (a, b) = (&w.nodes[0], &w.nodes[1]);
        let p = rotate_xz_point(a.x, a.z, turn, &bbox);
        let q = rotate_xz_point(b.x, b.z, turn, &bbox);
        assert!((p.1 - q.1).abs() <= 1, "{p:?} {q:?}");
    }

    #[test]
    fn the_longer_of_two_grids_wins() {
        let mut elements = block_row(30.0, 60, 18.0, 12.0, (300.0, 300.0));
        elements.extend(block_row(10.0, 20, 18.0, 12.0, (300.0, 900.0)));
        let a = street_alignment(&elements, &everywhere()).unwrap();
        assert!((a.rotation + 30.0).abs() < 1.0, "{a:?}");
    }

    #[test]
    fn a_town_already_on_the_grid_is_left_alone() {
        let elements = block_row(1.5, 40, 18.0, 12.0, (500.0, 500.0));
        let a = street_alignment(&elements, &everywhere()).unwrap();
        assert_eq!(a.rotation, 0.0);
    }

    #[test]
    fn a_town_a_few_degrees_off_is_turned() {
        let elements = block_row(2.5, 40, 60.0, 40.0, (500.0, 500.0));
        let a = street_alignment(&elements, &everywhere()).unwrap();
        assert!((a.rotation + 2.5).abs() < 0.6, "{a:?}");
    }

    #[test]
    fn two_equal_grids_half_a_quarter_apart_are_not_turned() {
        let mut elements = block_row(0.0, 40, 18.0, 12.0, (300.0, 300.0));
        elements.extend(block_row(45.0, 40, 18.0, 12.0, (300.0, 1500.0)));
        let a = street_alignment(&elements, &everywhere()).unwrap();
        assert_eq!(a.rotation, 0.0, "{a:?}");
    }

    #[test]
    fn only_walls_inside_the_area_count() {
        let mut elements = block_row(30.0, 20, 18.0, 12.0, (300.0, 300.0));
        elements.extend(block_row(10.0, 60, 18.0, 12.0, (300.0, 2500.0)));
        let area = XZBBox::rect_from_min_max(0, 0, 1200, 1200).unwrap();
        let a = street_alignment(&elements, &area).unwrap();
        assert!((a.rotation + 30.0).abs() < 1.0, "{a:?}");
    }

    #[test]
    fn a_few_sheds_say_nothing() {
        let elements = block_row(30.0, 3, 6.0, 5.0, (500.0, 500.0));
        assert_eq!(street_alignment(&elements, &everywhere()), None);
    }

    fn aligned_args(extra: &[&str]) -> Args {
        use clap::Parser;
        let mut argv = vec![
            "arnis",
            "--output-dir",
            ".",
            "--bbox",
            "48.0,11.0,48.006,11.009",
        ];
        argv.extend_from_slice(extra);
        argv.push("--align-to-streets");
        Args::parse_from(argv)
    }

    /// Rows of buildings in lat/lng with their walls `deg` clockwise from east.
    fn raw_town(deg: f64) -> OsmData {
        use serde_json::json;
        let (lat0, lng0): (f64, f64) = (48.003, 11.0045);
        let per_lat = 111_195.0;
        let per_lng = per_lat * lat0.to_radians().cos();
        let (s, c) = deg.to_radians().sin_cos();
        let mut elements = Vec::new();
        let mut id = 1u64;
        for row in 0..8 {
            for i in 0..8 {
                let (u0, v0) = (f64::from(i) * 30.0 - 120.0, f64::from(row) * 25.0 - 100.0);
                let mut refs = Vec::new();
                for (du, dv) in [(0.0, 0.0), (18.0, 0.0), (18.0, 12.0), (0.0, 12.0)] {
                    let (u, v) = (u0 + du, v0 + dv);
                    let (x, z) = (u * c - v * s, u * s + v * c);
                    elements.push(json!({"type": "node", "id": id, "lat": lat0 - z / per_lat, "lon": lng0 + x / per_lng}));
                    refs.push(id);
                    id += 1;
                }
                refs.push(refs[0]);
                elements.push(
                    json!({"type": "way", "id": id, "nodes": refs, "tags": {"building": "yes"}}),
                );
                id += 1;
            }
        }
        serde_json::from_value(json!({ "elements": elements })).unwrap()
    }

    fn raw_decision(args: &Args, data: &OsmData) -> Decision {
        let bbox = args.bbox.unwrap();
        decide(args, || selection_alignment(args, &bbox, data))
    }

    #[test]
    fn a_selection_is_measured_on_its_raw_map() {
        let args = aligned_args(&[]);
        let d = raw_decision(&args, &raw_town(30.0));
        assert!((d.rotation + 30.0).abs() < 1.0, "{d:?}");
        let d = raw_decision(&args, &raw_town(1.0));
        assert_eq!(
            (d.rotation, d.short.as_str()),
            (0.0, "Not turned: already on the grid")
        );
        // Terrain only builds no buildings, so they say nothing.
        let args = aligned_args(&["--mode", "terrain-only"]);
        let d = raw_decision(&args, &raw_town(30.0));
        assert_eq!(
            (d.rotation, d.short.as_str()),
            (0.0, "Not turned: too few buildings")
        );
        // Nor does a map without them, water or fields only.
        let args = aligned_args(&[]);
        let d = raw_decision(&args, &OsmData::empty());
        assert_eq!(d.rotation, 0.0);
    }

    #[test]
    fn terrain_only_skips_both_street_votes() {
        let mut args = aligned_args(&["--mode", "terrain-only"]);
        assert!(!args.skip_osm());
        assert!(!measures_before_fetch(&args));
        let elements = block_row(30.0, 40, 18.0, 12.0, (500.0, 500.0));
        settle(&mut args, &elements, &everywhere());
        assert_eq!(args.rotation, 0.0);
        // Turning off buildings alone leaves roads to vote.
        assert!(measures_before_fetch(&aligned_args(&["--no-buildings"])));
        assert!(measures_before_fetch(&aligned_args(&[
            "--mode",
            "blueprint"
        ])));
    }

    #[test]
    fn only_the_archive_is_read_ahead_of_the_download() {
        assert!(measures_before_fetch(&aligned_args(&[])));
        // A local file, a run without the archive and drawn shapes are measured after the parse.
        assert!(!measures_before_fetch(&aligned_args(&["--file", "x.osm"])));
        assert!(!measures_before_fetch(&aligned_args(&[
            "--no-tile-archive"
        ])));
        let mut shaped = aligned_args(&[]);
        shaped.shapes = Some(
            crate::coordinate_system::geographic::LLShapes::new(vec![vec![vec![
                (48.001, 11.001),
                (48.004, 11.001),
                (48.004, 11.004),
            ]]])
            .unwrap(),
        );
        assert!(!measures_before_fetch(&shaped));
        // So is a scale that loads no map; a region download or Overpass still has the archive vote.
        assert!(!measures_before_fetch(&aligned_args(&["--scale", "0.1"])));
        assert!(measures_before_fetch(&aligned_args(&[
            "--osm-pbf",
            "geofabrik"
        ])));
    }

    #[test]
    fn an_unreadable_archive_leaves_the_turn_to_the_parse() {
        // Offline with nothing cached, the vote reads nothing and the downloaded map decides.
        let mut args = aligned_args(&[
            "--offline",
            "--osm-tiles-url",
            "https://example.invalid/none",
        ]);
        let bbox = args.bbox.unwrap();
        assert!(measure_selection(&args, &bbox).is_err());
        settle_selection(&mut args, &bbox);
        assert!(!args.turn_measured);
        assert_eq!(args.rotation, 0.0);
        let elements = block_row(30.0, 40, 18.0, 12.0, (500.0, 500.0));
        settle(&mut args, &elements, &everywhere());
        assert!((args.rotation + 30.0).abs() < 1.0, "{}", args.rotation);
    }

    #[test]
    fn too_few_buildings_ahead_leave_the_turn_to_the_downloaded_map() {
        let args = aligned_args(&[]);
        assert_eq!(ahead(&args, None), None);
        let bbox = args.bbox.unwrap();
        let a = selection_alignment(&args, &bbox, &raw_town(30.0));
        assert!((ahead(&args, a).unwrap().rotation + 30.0).abs() < 1.0);
        // So an empty archive map is measured again once the download is parsed.
        let mut args = args;
        let elements = block_row(30.0, 40, 18.0, 12.0, (500.0, 500.0));
        settle(&mut args, &elements, &everywhere());
        assert!((args.rotation + 30.0).abs() < 1.0, "{}", args.rotation);
    }

    #[test]
    fn a_large_selection_is_measured_in_its_middle() {
        let small = LLBBox::new(48.0, 11.0, 48.006, 11.009).unwrap();
        assert_eq!(vote_window(&small), small);
        let large = LLBBox::new(47.9, 10.8, 48.3, 11.4).unwrap();
        let w = vote_window(&large);
        let (dz, dx) = crate::coordinate_system::transformation::geo_distance(w.min(), w.max());
        assert!(
            (dz - VOTE_SPAN_M).abs() < 5.0 && (dx - VOTE_SPAN_M).abs() < 5.0,
            "{dx} x {dz}"
        );
        assert!(((w.min().lat() + w.max().lat()) / 2.0 - 48.1).abs() < 1e-9);
        assert!(((w.min().lng() + w.max().lng()) / 2.0 - 11.1).abs() < 1e-9);
    }

    #[test]
    fn a_selection_measured_ahead_is_not_measured_again_after_the_parse() {
        let mut args = aligned_args(&[]);
        args.turn_measured = true;
        let elements = block_row(30.0, 40, 18.0, 12.0, (500.0, 500.0));
        settle(&mut args, &elements, &everywhere());
        assert_eq!(args.rotation, 0.0);
    }
}
