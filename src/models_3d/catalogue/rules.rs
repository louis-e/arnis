//! The rules a catalogue model must pass, as the bake applies them: the tags and outlines of the
//! OSM elements it replaces first, then its file measured against them.

use super::index::{Entry, Facts, Kind, Record};
use crate::osm_parser::{OsmData, OsmElement};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};

/// Kept with every verdict: one reached under other rules is not read.
pub const RULES: u32 = 1;

type Tags = HashMap<String, String>;
/// Whether it is an inner ring, and its corners in metres east and north of the anchor.
type Ring = (bool, Vec<[f64; 2]>);

const NOTABLE_BUILDING: [&str; 16] = [
    "church",
    "cathedral",
    "chapel",
    "mosque",
    "temple",
    "synagogue",
    "shrine",
    "tower",
    "castle",
    "palace",
    "stadium",
    "train_station",
    "transportation",
    "government",
    "museum",
    "theatre",
];
const MONUMENT: [&str; 9] = [
    "monument",
    "memorial",
    "statue",
    "obelisk",
    "column",
    "tower",
    "lighthouse",
    "castle",
    "fort",
];
const HISTORIC: [&str; 11] = [
    "monument",
    "memorial",
    "castle",
    "church",
    "cathedral",
    "palace",
    "fort",
    "tower",
    "city_gate",
    "manor",
    "monastery",
];
const WORSHIP_BUILDING: [&str; 8] = [
    "church",
    "cathedral",
    "chapel",
    "mosque",
    "temple",
    "synagogue",
    "shrine",
    "monastery",
];
/// Least overlap of footprint and outlines, and most of the footprint beyond them.
const MIN_IOU: f64 = 0.6;
const MAX_OUTSIDE: f64 = 0.15;
/// A model's height over the mapped one, and its metres to a mapped level, lowest and highest.
const HEIGHT_RATIO: [f64; 2] = [0.8, 1.25];
const LEVEL_METRES: [f64; 2] = [2.0, 8.0];
/// A building that is only listed: its height limit, and the height or area that makes it notable.
const LISTED: [f64; 3] = [60.0, 40.0, 2500.0];
/// How far past a model's bounds a hand-built landmark still covers it, in metres.
const LANDMARK_REACH: f64 = 5.0;
/// Mapped parts from which the map describes the building, unless the model is this much taller.
const PARTS: usize = 8;
const ADDS_HEIGHT: f64 = 1.3;
/// Fewest triangles and least height of a model that is more than a box.
const PLAIN: (usize, f64) = (500, 6.0);
/// Side of a footprint cell in metres, and how many cells past an outline still count as on it.
const CELL: f64 = 0.5;
const OUTLINE_REACH: usize = 3;
/// A footprint wider than this many cells is not measured.
const MAX_CELLS: usize = 6_000;
/// Most work drawing a model's triangles may take, in cells and rows: a few seconds.
const MAX_DRAWING: u64 = 2_000_000_000;
/// What a row of a triangle costs beside one of its cells.
const ROW_COST: u64 = 16;

/// Whether a model may be placed, and with what measures.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Verdict {
    Pass(Facts),
    Refused(String),
}

/// What an area's map data holds of the elements a model replaces.
#[derive(Debug, Default, Clone)]
pub struct Seen {
    /// Every listed element is there, with all of its members and nodes.
    pub whole: bool,
    pub tags: Vec<Tags>,
    pub rings: Vec<Ring>,
    /// Outer rings of what is not a building part; of the parts when there is nothing else.
    pub outline: Vec<Vec<[f64; 2]>>,
}

fn has(tags: &Tags, key: &str, values: &[&str]) -> bool {
    tags.get(key).is_some_and(|v| values.contains(&v.as_str()))
}

/// A landmark by its own tags, not merely listed somewhere.
fn strong(t: &Tags) -> bool {
    has(t, "amenity", &["place_of_worship", "theatre"])
        || has(t, "building", &NOTABLE_BUILDING)
        || has(t, "tourism", &["attraction", "museum"])
        || has(t, "man_made", &MONUMENT)
        || has(t, "memorial", &MONUMENT)
        || has(t, "historic", &HISTORIC)
}

/// A length or a count as the tag gives it: "12 m", "12,5", "12;14".
fn parse_m(v: &str) -> Option<f64> {
    let v = v.replace('m', "").replace(',', ".");
    v.split(';').next()?.trim().parse().ok()
}

/// The largest of the values, the first when none compares greater; 0 of none.
fn largest(values: impl Iterator<Item = f64>) -> f64 {
    values
        .reduce(|m, v| if v > m { v } else { m })
        .unwrap_or(0.0)
}

/// The largest value of `key` among `tags`, unreadable ones as 0.
fn largest_of<'a>(tags: impl Iterator<Item = &'a Tags>, key: &str) -> f64 {
    largest(
        tags.filter_map(|t| t.get(key))
            .map(|v| parse_m(v).unwrap_or(0.0)),
    )
}

struct TagFacts {
    landmark: bool,
    listed: bool,
    parts: usize,
    part_height: f64,
}

fn tag_facts(tags: &[Tags]) -> TagFacts {
    let parts = || tags.iter().filter(|t| t.contains_key("building:part"));
    TagFacts {
        landmark: tags.iter().any(strong),
        listed: tags
            .iter()
            .any(|t| t.contains_key("wikidata") || t.contains_key("wikipedia")),
        parts: parts().count(),
        part_height: largest_of(parts(), "height"),
    }
}

/// Whether another source of Arnis builds what the elements stand for.
fn covered_by_tags(tags: &[Tags], replaced: &[(String, u64)]) -> bool {
    let qids = || {
        tags.iter()
            .filter_map(|t| t.get("wikidata"))
            .map(|q| q.trim())
    };
    tags.iter().any(|t| t.contains_key("3dmr"))
        || qids()
            .any(|q| crate::models_3d::wikidata::has_model(q) || crate::landmarks::has_landmark(q))
        || replaced.iter().any(|(k, i)| crate::landmarks::lists(k, *i))
}

/// Reasons that hold whatever the file measures: a model with one is not downloaded.
pub fn early(seen: &Seen, record: &Record) -> Vec<String> {
    let f = tag_facts(&seen.tags);
    let mut reasons = Vec::new();
    if covered_by_tags(&seen.tags, &record.replaced) {
        reasons.push("covered");
    }
    if seen.tags.is_empty() {
        reasons.push("R2 overlap");
    }
    if !(f.landmark || f.listed) {
        reasons.push("R4 not notable");
    }
    if f.parts >= PARTS && f.part_height.partial_cmp(&0.0) != Some(std::cmp::Ordering::Greater) {
        reasons.push("R5 OSM parts");
    }
    reasons.into_iter().map(String::from).collect()
}

/// What the model stands for: only an ordinary building must keep its windows.
fn kind_of(tags: &[Tags], b: &[f64; 6]) -> Kind {
    if tags
        .iter()
        .any(|t| has(t, "amenity", &["place_of_worship"]) || has(t, "building", &WORSHIP_BUILDING))
    {
        return Kind::Worship;
    }
    if tags.iter().any(|t| {
        has(t, "historic", &["monument", "memorial"])
            || t.contains_key("memorial")
            || has(t, "tourism", &["artwork"])
            || has(t, "man_made", &["obelisk", "column", "monument"])
    }) {
        return Kind::Monument;
    }
    let tower = tags.iter().any(|t| {
        has(t, "man_made", &["tower", "lighthouse", "campanile"]) || has(t, "building", &["tower"])
    });
    if tower || b[5] > 2.5 * (b[3] - b[0]).max(b[4] - b[1]) {
        Kind::Tower
    } else {
        Kind::Building
    }
}

/// Metres east and north of the anchor.
fn local(lat0: f64, lon0: f64, lat: f64, lon: f64) -> [f64; 2] {
    [
        (lon - lon0) * 111_320.0 * lat0.to_radians().cos(),
        (lat - lat0) * 110_540.0,
    ]
}

/// Rounded to a decimal as the bake's entries are.
fn tenth(v: f64) -> f64 {
    format!("{v:.1}").parse().unwrap_or(v)
}

/// Closed rings from way node lists, joining open ways end to end.
fn join_rings(ways: Vec<Vec<u64>>) -> Vec<Vec<u64>> {
    let (mut rings, mut open): (Vec<_>, Vec<_>) = ways
        .into_iter()
        .filter(|w| !w.is_empty())
        .partition(|w| w.first() == w.last());
    while let Some(mut cur) = open.pop() {
        let mut grown = true;
        while cur.first() != cur.last() && grown {
            grown = false;
            for i in 0..open.len() {
                let o = &open[i];
                let (head, tail) = (cur[0], cur[cur.len() - 1]);
                if o[0] == tail {
                    cur.extend_from_slice(&o[1..]);
                } else if o[o.len() - 1] == tail {
                    cur.extend(o.iter().rev().skip(1));
                } else if o[o.len() - 1] == head {
                    cur = [&o[..o.len() - 1], &cur[..]].concat();
                } else if o[0] == head {
                    let mut turned: Vec<u64> = o.iter().rev().copied().collect();
                    turned.pop();
                    turned.extend_from_slice(&cur);
                    cur = turned;
                } else {
                    continue;
                }
                open.remove(i);
                grown = true;
                break;
            }
        }
        if cur.first() == cur.last() {
            rings.push(cur);
        }
    }
    rings
}

/// What `data` holds of the elements each record lists, by the record's id; records with none
/// of their elements in it are left out.
pub fn survey<'a>(
    data: &OsmData,
    records: impl Iterator<Item = &'a Record>,
) -> HashMap<String, Seen> {
    let records: Vec<&Record> = records.collect();
    let wanted: HashSet<(&str, u64)> = records
        .iter()
        .flat_map(|r| r.replaced.iter().map(|(k, i)| (k.as_str(), *i)))
        .collect();
    let mut found: HashMap<(&str, u64), &OsmElement> = HashMap::new();
    for e in data.elements() {
        if let Some(&key) = wanted.get(&(e.r#type.as_str(), e.id)) {
            found.entry(key).or_insert(e);
        }
    }
    if found.is_empty() {
        return HashMap::new();
    }
    let is_way = |m: &&crate::osm_parser::OsmMember| m.r#type == "way";
    let member_ways: HashSet<u64> = found
        .values()
        .flat_map(|e| e.members.iter().filter(is_way).map(|m| m.r#ref))
        .collect();
    let mut ways: HashMap<u64, &OsmElement> = HashMap::new();
    for e in data.elements().iter().filter(|e| e.r#type == "way") {
        if member_ways.contains(&e.id) || found.contains_key(&("way", e.id)) {
            ways.entry(e.id).or_insert(e);
        }
    }
    let needed: HashSet<u64> = ways
        .values()
        .flat_map(|w| w.nodes.iter().flatten().copied())
        .collect();
    let mut coords: HashMap<u64, (f64, f64)> = HashMap::new();
    for e in data.elements().iter().filter(|e| e.r#type == "node") {
        if let (true, Some(lat), Some(lon)) = (needed.contains(&e.id), e.lat, e.lon) {
            coords.entry(e.id).or_insert((lat, lon));
        }
    }
    let tags_of = |e: &OsmElement| e.tags.clone().unwrap_or_default();
    let mut out = HashMap::new();
    for r in records {
        if !r
            .replaced
            .iter()
            .any(|(k, i)| found.contains_key(&(k.as_str(), *i)))
        {
            continue;
        }
        let mut seen = Seen {
            whole: true,
            ..Seen::default()
        };
        let ring = |nodes: &[u64], whole: &mut bool| -> Vec<[f64; 2]> {
            let at = |n: &u64| coords.get(n).map(|&(la, lo)| local(r.lat, r.lon, la, lo));
            let pts: Vec<[f64; 2]> = nodes.iter().filter_map(at).collect();
            *whole &= pts.len() == nodes.len();
            pts
        };
        for (kind, id) in &r.replaced {
            let Some(e) = found.get(&(kind.as_str(), *id)) else {
                seen.whole = false;
                continue;
            };
            let tags = tags_of(e);
            let (is_part, of_building) = (
                tags.contains_key("building:part"),
                has(&tags, "type", &["building"]),
            );
            seen.tags.push(tags);
            let mut own: Vec<Ring> = Vec::new();
            match kind.as_str() {
                "way" => {
                    let nodes = e.nodes.as_deref().unwrap_or_default();
                    let pts = ring(nodes, &mut seen.whole);
                    if !nodes.is_empty() && nodes.first() == nodes.last() {
                        own.push((false, pts));
                    }
                }
                "relation" => {
                    let (mut outer, mut inner) = (Vec::new(), Vec::new());
                    for m in e.members.iter().filter(is_way) {
                        let Some(w) = ways.get(&m.r#ref) else {
                            seen.whole = false;
                            continue;
                        };
                        let nodes = w.nodes.clone().unwrap_or_default();
                        if m.role == "inner" {
                            inner.push(nodes);
                        } else {
                            outer.push(nodes);
                        }
                        if of_building {
                            seen.tags.push(tags_of(w));
                        }
                    }
                    for (is_inner, lists) in [(false, outer), (true, inner)] {
                        for nodes in join_rings(lists) {
                            own.push((is_inner, ring(&nodes, &mut seen.whole)));
                        }
                    }
                }
                _ => {}
            }
            if !is_part {
                let outers = own.iter().filter(|(inner, _)| !inner);
                seen.outline.extend(outers.map(|(_, p)| p.clone()));
            }
            seen.rings.extend(own);
        }
        if seen.outline.is_empty() {
            let outers = seen.rings.iter().filter(|(inner, _)| !inner);
            seen.outline = outers.map(|(_, p)| p.clone()).collect();
        }
        out.insert(r.id.clone(), seen);
    }
    out
}

/// A grid of cells drawn as Pillow draws polygons, which the bake's footprints were made with:
/// corners cut to whole cells, every row an edge touches filled between the edges.
struct Raster {
    side: usize,
    cells: Vec<bool>,
}

struct Edge {
    xmin: i32,
    xmax: i32,
    ymin: i32,
    ymax: i32,
    dx: f32,
    x0: i32,
    y0: i32,
}

impl Edge {
    fn new(x0: i32, y0: i32, x1: i32, y1: i32) -> Edge {
        let dx = if y0 == y1 {
            0.0
        } else {
            (x1 - x0) as f32 / (y1 - y0) as f32
        };
        Edge {
            xmin: x0.min(x1),
            xmax: x0.max(x1),
            ymin: y0.min(y1),
            ymax: y0.max(y1),
            dx,
            x0,
            y0,
        }
    }

    fn at(&self, y: i32) -> f32 {
        (y - self.y0) as f32 * self.dx + self.x0 as f32
    }
}

fn round_up(f: f32) -> i32 {
    (f + 0.5).floor() as i32
}

fn round_down(f: f32) -> i32 {
    (f - 0.5).ceil() as i32
}

impl Raster {
    fn new(side: usize) -> Raster {
        Raster {
            side,
            cells: vec![false; side * side],
        }
    }

    fn row(&mut self, x0: i32, y: i32, x1: i32, value: bool) {
        let side = self.side as i32;
        if !(0..side).contains(&y) || x0 >= side || x1 < 0 {
            return;
        }
        let (x0, x1) = (x0.max(0), x1.min(side - 1));
        if x0 <= x1 {
            let at = y as usize * self.side;
            self.cells[at + x0 as usize..=at + x1 as usize].fill(value);
        }
    }

    fn polygon(&mut self, pts: &[(i32, i32)], value: bool) {
        let mut edges: Vec<Edge> = Vec::with_capacity(pts.len());
        for i in 0..pts.len().saturating_sub(1) {
            let ((x0, y0), (x1, y1)) = (pts[i], pts[i + 1]);
            // A level edge straight after another carries it on.
            if y0 == y1 && i != 0 && y0 == pts[i - 1].1 {
                let last = edges.len() - 1;
                if x1 > x0 && x0 > pts[i - 1].0 {
                    edges[last].xmax = x1;
                    continue;
                } else if x1 < x0 && x0 < pts[i - 1].0 {
                    edges[last].xmin = x1;
                    continue;
                }
            }
            edges.push(Edge::new(x0, y0, x1, y1));
        }
        if let (Some(&first), Some(&last)) = (pts.first(), pts.last()) {
            if first != last {
                edges.push(Edge::new(last.0, last.1, first.0, first.1));
            }
        }
        let (mut ymin, mut ymax) = (self.side as i32 - 1, 0);
        let mut slanted: Vec<&Edge> = Vec::with_capacity(edges.len());
        for e in &edges {
            ymin = ymin.min(e.ymin);
            ymax = ymax.max(e.ymax);
            if e.ymin == e.ymax {
                self.row(e.xmin, e.ymin, e.xmax, value);
            } else {
                slanted.push(e);
            }
        }
        let (ymin, ymax) = (ymin.max(0), ymax.min(self.side as i32));
        let mut xx: Vec<f32> = Vec::with_capacity(slanted.len() * 2);
        let mut slot = vec![usize::MAX; slanted.len()];
        for y in ymin..=ymax {
            xx.clear();
            slot.fill(usize::MAX);
            for (i, cur) in slanted.iter().enumerate() {
                if y < cur.ymin || y > cur.ymax {
                    continue;
                }
                let x = cur.at(y);
                slot[i] = xx.len();
                xx.push(x);
                if y == cur.ymax && y < ymax {
                    xx.push(x);
                } else if cur.dx != 0.0 && x.round() == x {
                    // Two edges leaving a corner the same way: the row reaches the next row's.
                    for k in 0..i {
                        let o = slanted[k];
                        if (cur.dx > 0.0 && o.dx <= 0.0) || (cur.dx < 0.0 && o.dx >= 0.0) {
                            continue;
                        }
                        let corner =
                            (y == cur.ymin && y == o.ymin) || (y == cur.ymax && y == o.ymax);
                        if !corner || x != o.at(y) {
                            continue;
                        }
                        let next = if y == ymax { y - 1 } else { y + 1 };
                        let (a, b) = (cur.at(next), o.at(next));
                        let right = (cur.dx > 0.0) != (y == cur.ymax);
                        let v = if right {
                            (round_up(a.min(b)) - 1) as f32
                        } else {
                            a.max(b) + 1.0
                        };
                        if slot[k] != usize::MAX && (if right { v > x } else { v < x }) {
                            xx[slot[k]] = v;
                        }
                        break;
                    }
                }
            }
            xx.sort_by(f32::total_cmp);
            for pair in xx.as_chunks::<2>().0 {
                self.row(round_up(pair[0]), y, round_down(pair[1]), value);
            }
        }
    }

    /// Every cell with a set cell beside it, `times` over.
    fn grown(&self, times: usize) -> Raster {
        let mut now = Raster {
            side: self.side,
            cells: self.cells.clone(),
        };
        for _ in 0..times {
            now = now.stepped(true);
        }
        now
    }

    /// One step of growing (`grow`) or of shrinking, by the four cells beside each; beyond the
    /// grid nothing is set.
    fn stepped(&self, grow: bool) -> Raster {
        let n = self.side;
        let mut cells = vec![false; n * n];
        for y in 0..n {
            for x in 0..n {
                let at = |dx: isize, dy: isize| {
                    let (x, y) = (x as isize + dx, y as isize + dy);
                    (0..n as isize).contains(&x)
                        && (0..n as isize).contains(&y)
                        && self.cells[y as usize * n + x as usize]
                };
                let around = [at(0, 0), at(1, 0), at(-1, 0), at(0, 1), at(0, -1)];
                cells[y * n + x] = if grow {
                    around.contains(&true)
                } else {
                    !around.contains(&false)
                };
            }
        }
        Raster { side: n, cells }
    }
}

/// What a model's file measures against the outlines it replaces.
#[derive(Debug, Clone, PartialEq)]
pub struct Measured {
    /// Metres from the anchor: min east, min north, min up, max east, max north, max up.
    pub bounds: [f64; 6],
    pub triangles: usize,
    /// Share of footprint and outlines they have in common, and of the footprint beyond them;
    /// `None` when the model replaces no outline.
    pub overlap: Option<(f64, f64)>,
}

/// `tris` in the file's own axes: X east, Y up, -Z north.
pub fn measure(tris: &[[[f32; 3]; 3]], rings: &[Ring]) -> Result<Measured, String> {
    let (mut lo, mut hi) = ([f64::INFINITY; 3], [f64::NEG_INFINITY; 3]);
    for p in tris.iter().flatten() {
        for i in 0..3 {
            lo[i] = lo[i].min(f64::from(p[i]));
            hi[i] = hi[i].max(f64::from(p[i]));
        }
    }
    if tris.is_empty() || lo.iter().chain(&hi).any(|v| !v.is_finite()) {
        return Err("it has no triangles".into());
    }
    let bounds = [lo[0], -hi[2], lo[1], hi[0], -lo[2], hi[1]];
    let overlap = if rings.is_empty() {
        None
    } else {
        footprint(tris, &bounds, rings)?
    };
    Ok(Measured {
        bounds,
        triangles: tris.len(),
        overlap,
    })
}

fn footprint(
    tris: &[[[f32; 3]; 3]],
    b: &[f64; 6],
    rings: &[Ring],
) -> Result<Option<(f64, f64)>, String> {
    let ring_reach = rings.iter().flat_map(|(_, r)| r.iter().flatten());
    let reach = ring_reach
        .chain([&b[0], &b[1], &b[3], &b[4]])
        .fold(0.0f64, |m, c| m.max(c.abs()))
        + 3.0;
    let side = (2.0 * reach / CELL).ceil() as usize + 4;
    if side > MAX_CELLS {
        return Err("it is too large to measure".into());
    }
    let half = reach + 2.0 * CELL;
    let cell = |e: f64, n: f64| (((e + half) / CELL) as i32, ((half - n) / CELL) as i32);
    let mut model = Raster::new(side);
    let mut drawing = 0u64;
    for t in tris {
        let pts = t.map(|p| cell(f64::from(p[0]), -f64::from(p[2])));
        let span = |of: fn(&(i32, i32)) -> i32| {
            let (lo, hi) = (pts.iter().map(of).min(), pts.iter().map(of).max());
            u64::from(hi.unwrap_or(0).abs_diff(lo.unwrap_or(0))) + 1
        };
        drawing += (span(|p| p.0) + ROW_COST) * span(|p| p.1);
        if drawing > MAX_DRAWING {
            return Err("it is too much to measure".into());
        }
        model.polygon(&pts, true);
    }
    // Closed once, so hairline gaps between triangles do not count as open ground.
    let model = model.stepped(true).stepped(false);
    let mut outline = Raster::new(side);
    for (inner, ring) in rings.iter().filter(|(_, r)| r.len() >= 3) {
        let pts: Vec<(i32, i32)> = ring.iter().map(|p| cell(p[0], p[1])).collect();
        outline.polygon(&pts, !inner);
    }
    if !outline.cells.contains(&true) {
        return Ok(None);
    }
    let near = outline.grown(OUTLINE_REACH);
    let (mut both, mut either, mut beyond, mut filled) = (0usize, 0usize, 0usize, 0usize);
    for i in 0..side * side {
        let (m, o) = (model.cells[i], outline.cells[i]);
        both += usize::from(m && o);
        either += usize::from(m || o);
        beyond += usize::from(m && !near.cells[i]);
        filled += usize::from(m);
    }
    Ok(Some((
        both as f64 / either as f64,
        beyond as f64 / filled.max(1) as f64,
    )))
}

/// Why a measured model is not used, rule by rule in the bake's order and words, and its
/// measures when no rule of the map data holds against it.
pub fn judge(record: &Record, seen: &Seen, m: &Measured) -> (Vec<String>, Option<Facts>) {
    let gb = &m.bounds;
    let b = [gb[0], gb[1], 0.0, gb[3], gb[4], gb[5] - gb[2]];
    let h = b[5];
    let tags = &seen.tags;
    let map_height = Some(largest_of(tags.iter(), "height")).filter(|v| *v != 0.0);
    let levels = Some(largest_of(tags.iter(), "building:levels")).filter(|v| *v != 0.0);
    let f = tag_facts(tags);
    // Curtain-wall towers voxelise to stripes; the generator builds them cleaner.
    let notable = f.landmark
        || (f.listed
            && h < LISTED[0]
            && (h >= LISTED[1] || (b[3] - b[0]) * (b[4] - b[1]) >= LISTED[2]));
    let within = |v: f64, lo: f64, hi: f64| lo <= v && v <= hi;
    let mut reasons = Vec::new();
    let by_place = crate::landmarks::anchors().any(|(la, lo)| {
        let [e, n] = local(record.lat, record.lon, la, lo);
        let r = LANDMARK_REACH;
        within(e, b[0] - r, b[3] + r) && within(n, b[1] - r, b[4] + r)
    });
    if covered_by_tags(tags, &record.replaced) || by_place {
        reasons.push("covered");
    }
    if tags.is_empty()
        || m.overlap
            .is_some_and(|(iou, outside)| iou < MIN_IOU || outside > MAX_OUTSIDE)
    {
        reasons.push("R2 overlap");
    }
    match (map_height, levels) {
        (Some(mapped), _) if !within(h / mapped, HEIGHT_RATIO[0], HEIGHT_RATIO[1]) => {
            reasons.push("R3 height")
        }
        (None, Some(levels)) if !within(h / levels, LEVEL_METRES[0], LEVEL_METRES[1]) => {
            reasons.push("R3 height")
        }
        _ => {}
    }
    if !notable {
        reasons.push("R4 not notable");
    }
    let adds_height = f.part_height > 0.0 && h > ADDS_HEIGHT * f.part_height;
    if f.parts >= PARTS && !adds_height {
        reasons.push("R5 OSM parts");
    }
    if m.triangles < PLAIN.0 || h < PLAIN.1 {
        reasons.push("R6 plain box");
    }
    let reasons: Vec<String> = reasons.into_iter().map(String::from).collect();
    let facts = reasons.is_empty().then(|| Facts {
        bounds: gb.map(tenth),
        outline: seen
            .outline
            .iter()
            .map(|ring| ring.iter().map(|p| p.map(tenth)).collect())
            .collect(),
        kind: kind_of(tags, &b),
    });
    (reasons, facts)
}

/// The whole verdict on a model's file: the rules of the map data, then the model converted
/// to blocks at one block a metre and put through the gate.
pub fn verdict(record: &Record, seen: &Seen, glb: &[u8]) -> (Verdict, Option<Measured>) {
    let refused = |why: String| Verdict::Refused(why);
    let tris = match crate::models_3d::voxelize::glb_triangles(glb) {
        Ok(t) => t,
        Err(e) => return (refused(e), None),
    };
    let measured = match measure(&tris, &seen.rings) {
        Ok(m) => m,
        Err(e) => return (refused(e), None),
    };
    drop(tris);
    let (reasons, facts) = judge(record, seen, &measured);
    let verdict = match facts {
        None => refused(reasons.join(", ")),
        Some(facts) => match super::placement::gate_at_one(glb, &Entry::new(record, &facts)) {
            Ok(()) => Verdict::Pass(facts),
            Err(why) => refused(format!("R8 {why}")),
        },
    };
    (verdict, Some(measured))
}

/// The numbers a verdict hangs on, here and in the gate, the converter and the material table.
#[cfg(test)]
fn numbers() -> String {
    let own = format!(
        "{:?}",
        (
            (MIN_IOU, MAX_OUTSIDE, CELL, OUTLINE_REACH, MAX_CELLS),
            (HEIGHT_RATIO, LEVEL_METRES, LISTED, LANDMARK_REACH),
            (PARTS, ADDS_HEIGHT, PLAIN, MAX_DRAWING, ROW_COST),
            (NOTABLE_BUILDING, MONUMENT, HISTORIC, WORSHIP_BUILDING),
        )
    );
    [
        own,
        super::gate::numbers(),
        super::placement::numbers(),
        crate::models_3d::voxelize::numbers(),
        super::materials::tests::table(),
    ]
    .join("|")
}

#[cfg(test)]
mod tests;
