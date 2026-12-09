//! Building values: a few rough facts per real building, read from a side file
//! and written onto the mapped building as the tags the generator reads, only
//! where the map leaves them open. The file (`--building-values`) is JSON:
//!
//! ```text
//! {"version": 1, "buildings": [{
//!   "osm": "way/123",                 optional, or "relation/45"
//!   "anchor": [52.3702, 4.8952],      lat, lon of a point inside the building
//!   "area_m2": 140,                   optional footprint, guards the match
//!   "source": "photo",                photo, street or above
//!   "building": "house",              the rest is optional: OSM building type
//!   "levels": 3, "roof_levels": 1,    storeys below the roof, storeys in it
//!   "wall": {"cls": "brick", "rgb": "#a0522d"},
//!   "roof": {"shape": "gabled", "orientation": "along",
//!            "material": {"cls": "roof_tiles", "rgb": "#8b3a2a"}},
//!   "shop": true,
//!   "year": 1897                      or "decade": 1890
//! }]}
//! ```
//!
//! `cls` is an OSM material word or a material class of the detail format
//! (`stone_ashlar`, `roof_clay_tile`, ...), `rgb` a hex colour or colour name,
//! `orientation` the ridge along or across the outline's longer side. Unknown
//! fields are ignored, a newer version is skipped, and a file that does not
//! read is warned about once: generation goes on without it.

use crate::block_definitions::{get_roof_block_for_material, get_wall_block_for_material};
use crate::colors::color_text_to_rgb_tuple;
use crate::coordinate_system::cartesian::XZBBox;
use crate::coordinate_system::geographic::{LLBBox, LLPoint};
use crate::deterministic_rng::element_rng;
use crate::element_processing::buildings::{
    assemble_relation_rings, parse_roof_type, relation_outer_rings, street_shops, tagged_shop,
    BuildingCategory, RoofType,
};
use crate::element_processing::subprocessor::interior::uses::{parse_level, use_from_tags, Tenant};
use crate::osm_parser::{ProcessedElement, ProcessedMemberRole, ProcessedNode};
use crate::projection::ProjectionSpec;
use colored::Colorize;
use fnv::{FnvHashMap, FnvHashSet};
use serde::Deserialize;
use std::collections::HashMap;
use std::path::Path;

pub const VERSION: u32 = 1;
/// Lists the keys a record wrote; nothing reads it.
pub const MARKER: &str = "arnis:values";
const BUCKET: f64 = 32.0;
const WALL_MATERIAL_KEYS: [&str; 4] = [
    "building:material",
    "building:facade:material",
    "facade:material",
    "building:cladding",
];
const YEAR_KEYS: [&str; 3] = ["start_date", "construction_date", "year_of_construction"];

#[derive(Deserialize, Default, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct Material {
    pub cls: Option<String>,
    pub rgb: Option<String>,
}

#[derive(Deserialize, Default, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct Roof {
    pub shape: Option<String>,
    pub orientation: Option<String>,
    pub material: Option<Material>,
}

#[derive(Deserialize, Default, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct Record {
    pub osm: Option<String>,
    pub anchor: Option<[f64; 2]>,
    pub area_m2: Option<f64>,
    pub source: Option<String>,
    pub building: Option<String>,
    pub levels: Option<u32>,
    pub roof_levels: Option<u32>,
    pub wall: Option<Material>,
    pub roof: Option<Roof>,
    pub shop: Option<bool>,
    pub year: Option<i32>,
    pub decade: Option<i32>,
}

#[derive(Deserialize)]
struct File {
    version: u32,
    #[serde(default)]
    buildings: Vec<serde_json::Value>,
}

/// The records of one file, their anchors in block space.
#[derive(Default)]
pub struct BuildingValues {
    records: Vec<(Record, (f64, f64))>,
    unreadable: usize,
}

#[derive(Debug, Default, PartialEq)]
pub struct Applied {
    pub by_id: usize,
    pub by_position: usize,
    pub unmatched: usize,
    pub written: usize,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
enum Kind {
    Way,
    Relation,
}

/// What a file holds, before its anchors are placed.
enum Parsed {
    Records(Vec<Record>, usize),
    Newer(u32),
}

fn parse(text: &str) -> Result<Parsed, String> {
    let file: File = serde_json::from_str(text).map_err(|e| e.to_string())?;
    if file.version > VERSION {
        return Ok(Parsed::Newer(file.version));
    }
    let total = file.buildings.len();
    let records: Vec<Record> = file
        .buildings
        .into_iter()
        .filter_map(|v| serde_json::from_value(v).ok())
        .collect();
    let unreadable = total - records.len();
    Ok(Parsed::Records(records, unreadable))
}

/// Reads `path` for the area `llbbox` as the run projects it; None, with one line, when it
/// does not read or is newer than this build.
pub fn load(path: &Path, spec: &ProjectionSpec, llbbox: &LLBBox) -> Option<BuildingValues> {
    let warn = |why: String| {
        eprintln!(
            "{} Building values {} not read ({why}); generating without them",
            "Warning:".yellow().bold(),
            path.display()
        );
    };
    let parsed = std::fs::read_to_string(path)
        .map_err(|e| e.to_string())
        .and_then(|text| parse(&text));
    let (records, unreadable) = match parsed {
        Ok(Parsed::Records(records, unreadable)) => (records, unreadable),
        Ok(Parsed::Newer(version)) => {
            println!(
                "  Building values {} are version {version}, newer than this Arnis reads; skipped",
                path.display()
            );
            return None;
        }
        Err(e) => {
            warn(e);
            return None;
        }
    };
    let (transformer, _) = match spec.transformer(llbbox) {
        Ok(t) => t,
        Err(e) => {
            warn(e);
            return None;
        }
    };
    let mut values = BuildingValues::place(records, |lat, lon| {
        LLPoint::new(lat, lon)
            .ok()
            .map(|p| transformer.transform_point_f64(p))
    });
    values.unreadable += unreadable;
    Some(values)
}

impl BuildingValues {
    #[cfg(test)]
    pub fn for_tests(json: &str, xz: (f64, f64)) -> Self {
        Self {
            records: vec![(serde_json::from_str(json).unwrap(), xz)],
            unreadable: 0,
        }
    }

    /// Records without a usable anchor count as unreadable.
    fn place(records: Vec<Record>, to_xz: impl Fn(f64, f64) -> Option<(f64, f64)>) -> Self {
        let mut values = Self::default();
        for record in records {
            match record.anchor.and_then(|[lat, lon]| to_xz(lat, lon)) {
                Some(xz) => values.records.push((record, xz)),
                None => values.unreadable += 1,
            }
        }
        values
    }

    /// Writes each record onto the building it matches and prints one line.
    pub fn apply(&self, elements: &mut [ProcessedElement], xzbbox: &XZBBox, scale: f64) {
        let applied = self.apply_quietly(elements, xzbbox, scale);
        println!(
            "  Building values: {} of {} records matched ({} by id, {} by position), {} values written{}",
            (applied.by_id + applied.by_position)
                .to_string()
                .bright_white()
                .bold(),
            self.records.len() + self.unreadable,
            applied.by_id,
            applied.by_position,
            applied.written,
            if self.unreadable > 0 {
                format!(", {} records unreadable", self.unreadable)
            } else {
                String::new()
            }
        );
    }

    fn wanted(&self) -> Wanted {
        Wanted {
            ids: self
                .records
                .iter()
                .filter_map(|(r, _)| r.osm.as_deref().and_then(osm_key))
                .collect(),
            cells: self.records.iter().map(|(_, xz)| Grid::cell(*xz)).collect(),
        }
    }

    /// A record goes to the building its OSM id names, if the anchor lies inside it and the
    /// areas agree within a factor of two; else to the smallest building around the anchor
    /// whose area agrees. Each building takes one record, id matches first, then file order.
    fn apply_quietly(
        &self,
        elements: &mut [ProcessedElement],
        xzbbox: &XZBBox,
        scale: f64,
    ) -> Applied {
        let mut applied = Applied::default();
        if self.records.is_empty() {
            return applied;
        }
        let outlines = outlines(elements, xzbbox, scale, &self.wanted());
        let grid = Grid::new(&outlines);
        let mut by_id: FnvHashMap<(Kind, u64), Vec<usize>> = FnvHashMap::default();
        for (i, o) in outlines.iter().enumerate() {
            by_id.entry(o.key).or_default().push(i);
        }

        let mut taken = vec![false; outlines.len()];
        let mut matched: Vec<Option<usize>> = vec![None; self.records.len()];
        for (r, (record, xz)) in self.records.iter().enumerate() {
            let Some(key) = record.osm.as_deref().and_then(osm_key) else {
                continue;
            };
            let hit = by_id.get(&key).into_iter().flatten().copied().find(|&o| {
                !taken[o] && outlines[o].contains(*xz) && areas_agree(record, &outlines[o])
            });
            if let Some(o) = hit {
                taken[o] = true;
                matched[r] = Some(o);
                applied.by_id += 1;
            }
        }
        for (r, (record, xz)) in self.records.iter().enumerate() {
            if matched[r].is_some() {
                continue;
            }
            let hit = grid
                .near(*xz)
                .filter(|&o| {
                    !taken[o] && outlines[o].contains(*xz) && areas_agree(record, &outlines[o])
                })
                .min_by(|&a, &b| {
                    outlines[a]
                        .area_m2
                        .total_cmp(&outlines[b].area_m2)
                        .then(a.cmp(&b))
                });
            match hit {
                Some(o) => {
                    taken[o] = true;
                    matched[r] = Some(o);
                    applied.by_position += 1;
                }
                None => applied.unmatched += 1,
            }
        }

        let wants_shop_check = self
            .records
            .iter()
            .zip(&matched)
            .any(|((record, _), m)| m.is_some() && record.shop == Some(false));
        let street_shop = if wants_shop_check {
            mapped_street_shops(elements, &outlines, &grid)
        } else {
            vec![false; outlines.len()]
        };
        for (r, o) in matched.iter().enumerate() {
            let Some(o) = *o else { continue };
            let tags = match &mut elements[outlines[o].index] {
                ProcessedElement::Way(w) => &mut w.tags,
                ProcessedElement::Relation(rel) => &mut rel.tags,
                ProcessedElement::Node(n) => &mut n.tags,
            };
            applied.written += write(&self.records[r].0, tags, street_shop[o]);
        }
        applied
    }
}

/// `way/123` or `relation/45`.
fn osm_key(osm: &str) -> Option<(Kind, u64)> {
    let (kind, id) = osm.trim().split_once('/')?;
    let kind = match kind {
        "way" | "w" => Kind::Way,
        "relation" | "r" => Kind::Relation,
        _ => return None,
    };
    Some((kind, id.parse().ok()?))
}

fn areas_agree(record: &Record, outline: &Outline) -> bool {
    match record.area_m2 {
        Some(a) if a > 0.0 => outline.area_m2 >= a / 2.0 && outline.area_m2 <= a * 2.0,
        _ => true,
    }
}

struct Outline {
    index: usize,
    key: (Kind, u64),
    rings: Vec<Vec<(f64, f64)>>,
    holes: Vec<Vec<(f64, f64)>>,
    min: (f64, f64),
    max: (f64, f64),
    area_m2: f64,
}

/// Nodes sit at the corner of their block; the anchor is not rounded.
fn point(n: &ProcessedNode) -> (f64, f64) {
    (f64::from(n.x) + 0.5, f64::from(n.z) + 0.5)
}

fn ring_points(nodes: &[ProcessedNode]) -> Vec<(f64, f64)> {
    nodes.iter().map(point).collect()
}

impl Outline {
    fn new(
        index: usize,
        key: (Kind, u64),
        rings: Vec<Vec<(f64, f64)>>,
        holes: Vec<Vec<(f64, f64)>>,
        scale: f64,
    ) -> Option<Self> {
        let rings: Vec<_> = rings.into_iter().filter(|r| r.len() >= 4).collect();
        if rings.is_empty() {
            return None;
        }
        let holes: Vec<_> = holes.into_iter().filter(|r| r.len() >= 4).collect();
        let (mut min, mut max) = ((f64::MAX, f64::MAX), (f64::MIN, f64::MIN));
        for &(x, z) in rings.iter().flatten() {
            min = (min.0.min(x), min.1.min(z));
            max = (max.0.max(x), max.1.max(z));
        }
        let area: f64 = rings.iter().map(|r| ring_area(r)).sum::<f64>()
            - holes.iter().map(|r| ring_area(r)).sum::<f64>();
        Some(Self {
            index,
            key,
            rings,
            holes,
            min,
            max,
            area_m2: area.max(0.0) / (scale * scale),
        })
    }

    fn contains(&self, (x, z): (f64, f64)) -> bool {
        x >= self.min.0
            && x <= self.max.0
            && z >= self.min.1
            && z <= self.max.1
            && self.rings.iter().any(|r| in_ring(x, z, r))
            && !self.holes.iter().any(|r| in_ring(x, z, r))
    }
}

fn ring_area(ring: &[(f64, f64)]) -> f64 {
    ring.windows(2)
        .map(|w| w[0].0 * w[1].1 - w[1].0 * w[0].1)
        .sum::<f64>()
        .abs()
        / 2.0
}

fn in_ring(x: f64, z: f64, ring: &[(f64, f64)]) -> bool {
    let mut inside = false;
    let mut j = ring.len() - 1;
    for i in 0..ring.len() {
        let ((xi, zi), (xj, zj)) = (ring[i], ring[j]);
        if (zi > z) != (zj > z) && x < (xj - xi) * (z - zi) / (zj - zi) + xi {
            inside = !inside;
        }
        j = i;
    }
    inside
}

/// A whole building: its parts keep their own tags.
fn is_outline(tags: &HashMap<String, String>) -> bool {
    tags.get("building").is_some_and(|v| v != "no") && !tags.contains_key("building:part")
}

/// What a record can reach: the buildings it names and the grid cells of the anchors.
struct Wanted {
    ids: FnvHashSet<(Kind, u64)>,
    cells: FnvHashSet<(i64, i64)>,
}

impl Wanted {
    fn reaches<'a>(
        &self,
        key: (Kind, u64),
        nodes: impl Iterator<Item = &'a ProcessedNode>,
    ) -> bool {
        if self.ids.contains(&key) {
            return true;
        }
        let (mut min, mut max) = ((f64::MAX, f64::MAX), (f64::MIN, f64::MIN));
        for (x, z) in nodes.map(point) {
            min = (min.0.min(x), min.1.min(z));
            max = (max.0.max(x), max.1.max(z));
        }
        if min.0 > max.0 {
            return false;
        }
        let (a, b) = (Grid::cell(min), Grid::cell(max));
        (a.0..=b.0).any(|bx| (a.1..=b.1).any(|bz| self.cells.contains(&(bx, bz))))
    }
}

/// The whole buildings a record can reach; the rest of a large world is never copied.
fn outlines(
    elements: &[ProcessedElement],
    xzbbox: &XZBBox,
    scale: f64,
    wanted: &Wanted,
) -> Vec<Outline> {
    let mut out = Vec::new();
    for (index, element) in elements.iter().enumerate() {
        match element {
            ProcessedElement::Way(way) if is_outline(&way.tags) => {
                let key = (Kind::Way, way.id);
                let closed = way.nodes.len() >= 4
                    && way.nodes.first().map(|n| (n.x, n.z))
                        == way.nodes.last().map(|n| (n.x, n.z));
                if closed && wanted.reaches(key, way.nodes.iter()) {
                    out.extend(Outline::new(
                        index,
                        key,
                        vec![ring_points(&way.nodes)],
                        Vec::new(),
                        scale,
                    ));
                }
            }
            ProcessedElement::Relation(rel) if is_outline(&rel.tags) => {
                let key = (Kind::Relation, rel.id);
                let outer = rel
                    .members
                    .iter()
                    .filter(|m| m.role == ProcessedMemberRole::Outer)
                    .flat_map(|m| m.way.nodes.iter());
                if !wanted.reaches(key, outer) {
                    continue;
                }
                let rings: Vec<_> = relation_outer_rings(rel, xzbbox)
                    .into_iter()
                    .map(|(_, ring)| ring_points(&ring))
                    .collect();
                if rings.is_empty() {
                    continue;
                }
                let holes = assemble_relation_rings(
                    rel.members
                        .iter()
                        .filter(|m| m.role == ProcessedMemberRole::Inner)
                        .map(|m| m.way.nodes.clone())
                        .collect(),
                    xzbbox,
                )
                .iter()
                .map(|ring| ring_points(ring))
                .collect();
                out.extend(Outline::new(index, key, rings, holes, scale));
            }
            _ => {}
        }
    }
    out
}

/// Outlines bucketed by block area, so an anchor tests only its neighbours.
struct Grid {
    buckets: FnvHashMap<(i64, i64), Vec<usize>>,
}

impl Grid {
    fn cell((x, z): (f64, f64)) -> (i64, i64) {
        ((x / BUCKET).floor() as i64, (z / BUCKET).floor() as i64)
    }

    fn new(outlines: &[Outline]) -> Self {
        let mut buckets: FnvHashMap<(i64, i64), Vec<usize>> = FnvHashMap::default();
        for (i, o) in outlines.iter().enumerate() {
            let (a, b) = (Self::cell(o.min), Self::cell(o.max));
            for bx in a.0..=b.0 {
                for bz in a.1..=b.1 {
                    buckets.entry((bx, bz)).or_default().push(i);
                }
            }
        }
        Self { buckets }
    }

    fn near(&self, xz: (f64, f64)) -> impl Iterator<Item = usize> + '_ {
        self.buckets
            .get(&Self::cell(xz))
            .into_iter()
            .flatten()
            .copied()
    }
}

/// Outlines with a shop, cafe or bank mapped inside at street level.
fn mapped_street_shops(
    elements: &[ProcessedElement],
    outlines: &[Outline],
    grid: &Grid,
) -> Vec<bool> {
    let mut found = vec![false; outlines.len()];
    for element in elements {
        let ProcessedElement::Node(node) = element else {
            continue;
        };
        let xz = point(node);
        if grid.near(xz).next().is_none() {
            continue;
        }
        let Some(use_) = use_from_tags(&node.tags) else {
            continue;
        };
        let tenant = Tenant {
            use_,
            x: node.x,
            z: node.z,
            level: node.tags.get("level").and_then(|l| parse_level(l)),
        };
        if street_shops(&[tenant]).is_empty() {
            continue;
        }
        for o in grid.near(xz) {
            if outlines[o].contains(xz) {
                found[o] = true;
            }
        }
    }
    found
}

/// The OSM spelling of a material class of the detail format; other words pass as they are.
fn material_word(cls: &str) -> String {
    let cls = cls.trim().to_ascii_lowercase();
    let word = match cls.as_str() {
        "stone_ashlar" | "stone_rubble" => "stone",
        "timber" | "wood_painted" => "wood",
        "timber_frame" => "timber_framing",
        "metal_panel" | "corrugated" => "metal",
        "glass_curtain" | "roof_glass" => "glass",
        "tile_cladding" => "tiles",
        "shingle" => "wood",
        "iron_wrought" => "iron",
        "roof_clay_tile" => "roof_tiles",
        "roof_slate" => "slate",
        "roof_metal_seam" => "metal",
        "roof_copper" => "copper",
        "roof_zinc" => "zinc",
        "roof_bitumen" => "tar_paper",
        "roof_gravel" => "gravel",
        "roof_green" => "grass",
        "roof_thatch" => "thatch",
        "roof_shingle" => "asphalt_shingle",
        "roof_concrete_tile" => "concrete",
        "roof_solar" => "solar_panels",
        _ => return cls,
    };
    word.to_string()
}

fn knows_wall_material(word: &str) -> bool {
    get_wall_block_for_material(word, &mut element_rng(0)).is_some()
}

fn knows_roof_material(word: &str) -> bool {
    get_roof_block_for_material(word, &mut element_rng(0)).is_some()
}

fn knows_colour(colour: &str) -> bool {
    color_text_to_rgb_tuple(colour).is_some()
}

/// Flat is a word of its own; every other word the parser does not know reads as flat.
fn roof_shape_word(shape: &str) -> Option<String> {
    let shape = shape.trim().to_ascii_lowercase();
    (shape == "flat" || parse_roof_type(&shape) != RoofType::Flat).then_some(shape)
}

fn knows_building_type(kind: &str) -> bool {
    BuildingCategory::from_building_type(kind) != BuildingCategory::Default
}

/// Writes what the map leaves open; returns how many tags. `street_shop`: a shop is mapped
/// inside at street level.
fn write(record: &Record, tags: &mut HashMap<String, String>, street_shop: bool) -> usize {
    let street = record.source.as_deref() == Some("street");
    let mut new: Vec<(&'static str, String)> = Vec::new();
    let open = |key: &str| !tags.contains_key(key);

    if let Some(kind) = record
        .building
        .as_deref()
        .map(|k| k.trim().to_ascii_lowercase())
    {
        if tags.get("building").map(String::as_str) == Some("yes") && knows_building_type(&kind) {
            new.push(("building", kind));
        }
    }
    if let Some(levels) = record.levels.filter(|l| *l >= 1) {
        if open("building:levels") {
            new.push(("building:levels", levels.to_string()));
        }
    }

    let roof = record.roof.clone().unwrap_or_default();
    let shape = roof.shape.as_deref().and_then(roof_shape_word);
    // From the street a flat roof and one hidden behind the eaves look the same.
    let street_flat = street && shape.as_deref() == Some("flat");
    let shape_written = shape.is_some()
        && !street_flat
        && open("roof:shape")
        && open(crate::survey::roofs::SHAPE_HINT);
    if shape_written {
        new.push(("roof:shape", shape.clone().unwrap_or_default()));
    }
    let shape_holds = shape_written
        || shape.as_deref().is_some_and(|s| {
            tags.get("roof:shape")
                .is_some_and(|m| parse_roof_type(m) == parse_roof_type(s))
        });
    if let Some(orientation) = roof
        .orientation
        .as_deref()
        .map(|o| o.trim().to_ascii_lowercase())
    {
        if matches!(orientation.as_str(), "along" | "across")
            && shape_holds
            && open("roof:orientation")
            && open("roof:direction")
            && open(crate::survey::roofs::DIRECTION_HINT)
        {
            new.push(("roof:orientation", orientation));
        }
    }
    if let Some(levels) = record.roof_levels {
        if open("roof:levels") && !(street && (levels == 0 || street_flat)) {
            new.push(("roof:levels", levels.to_string()));
        }
    }

    let wall = record.wall.clone().unwrap_or_default();
    if let Some(word) = wall.cls.as_deref().map(material_word) {
        if WALL_MATERIAL_KEYS.iter().all(|k| open(k)) && knows_wall_material(&word) {
            new.push(("building:material", word));
        }
    }
    if let Some(colour) = wall.rgb.as_deref().map(str::trim) {
        if open("building:colour") && open("colour") && knows_colour(colour) {
            new.push(("building:colour", colour.to_string()));
        }
    }
    let roof_material = roof.material.unwrap_or_default();
    if let Some(word) = roof_material.cls.as_deref().map(material_word) {
        if open("roof:material") && knows_roof_material(&word) {
            new.push(("roof:material", word));
        }
    }
    if let Some(colour) = roof_material.rgb.as_deref().map(str::trim) {
        if open("roof:colour") && knows_colour(colour) {
            new.push(("roof:colour", colour.to_string()));
        }
    }

    match record.shop {
        Some(true) if open("shop") && !tagged_shop(tags) => new.push(("shop", "yes".into())),
        Some(false) if open("shop") && !tagged_shop(tags) && !street_shop => {
            new.push(("shop", "no".into()))
        }
        _ => {}
    }

    let year = record
        .year
        .map(|y| y.to_string())
        .or_else(|| record.decade.map(|d| format!("{d}s")));
    if let Some(year) = year {
        if YEAR_KEYS.iter().all(|k| open(k)) {
            new.push(("start_date", year));
        }
    }

    if new.is_empty() {
        return 0;
    }
    let keys: Vec<&str> = new.iter().map(|(k, _)| *k).collect();
    tags.insert(MARKER.to_string(), keys.join(","));
    let count = new.len();
    for (k, v) in new {
        tags.insert(k.to_string(), v);
    }
    count
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::element_processing::building_test_support::{rect_way, tag_map};
    use crate::osm_parser::{ProcessedMember, ProcessedRelation};
    use std::sync::Arc;

    fn record(json: &str) -> Record {
        serde_json::from_str(json).unwrap()
    }

    /// Writes `json` onto a building mapped with `mapped`, and returns what it then carries.
    fn written(mapped: &[(&str, &str)], json: &str) -> HashMap<String, String> {
        let mut tags = tag_map(mapped);
        write(&record(json), &mut tags, false);
        tags
    }

    fn get<'a>(tags: &'a HashMap<String, String>, key: &str) -> Option<&'a str> {
        tags.get(key).map(String::as_str)
    }

    fn world() -> XZBBox {
        XZBBox::rect_from_xz_lengths(200.0, 200.0).unwrap()
    }

    fn values(records: &[(&str, (f64, f64))]) -> BuildingValues {
        BuildingValues::place(
            records
                .iter()
                .map(|(json, (x, z))| {
                    let mut r = record(json);
                    r.anchor = Some([*z, *x]);
                    r
                })
                .collect(),
            |lat, lon| Some((lon, lat)),
        )
    }

    #[test]
    fn untyped_building_takes_the_type_and_a_mapped_one_stays() {
        let rec = r#"{"building": "house"}"#;
        assert_eq!(
            get(&written(&[("building", "yes")], rec), "building"),
            Some("house")
        );
        assert_eq!(
            get(&written(&[("building", "office")], rec), "building"),
            Some("office")
        );
        let unknown = r#"{"building": "spaceship"}"#;
        assert_eq!(
            get(&written(&[("building", "yes")], unknown), "building"),
            Some("yes")
        );
    }

    #[test]
    fn storeys_fill_only_a_missing_count_and_a_height_does_not_block_them() {
        let rec = r#"{"levels": 4}"#;
        let mapped = [("building", "yes"), ("building:levels", "2")];
        assert_eq!(get(&written(&mapped, rec), "building:levels"), Some("2"));
        // The laser's or Overture's height stays, and the generator divides it into storeys.
        let measured = written(&[("building", "yes"), ("height", "13.5")], rec);
        assert_eq!(get(&measured, "building:levels"), Some("4"));
        assert_eq!(get(&measured, "height"), Some("13.5"));
        let overture = [
            ("building", "yes"),
            ("building:levels", "3"),
            ("arnis:height_source", "overture_maps"),
        ];
        assert_eq!(get(&written(&overture, rec), "building:levels"), Some("3"));
    }

    #[test]
    fn roof_shape_only_where_neither_map_nor_laser_has_one() {
        let rec = r#"{"source": "photo", "roof": {"shape": "gabled"}}"#;
        assert_eq!(
            get(&written(&[("building", "yes")], rec), "roof:shape"),
            Some("gabled")
        );
        let mapped = [("building", "yes"), ("roof:shape", "hipped")];
        assert_eq!(get(&written(&mapped, rec), "roof:shape"), Some("hipped"));
        let laser = [
            ("building", "yes"),
            (crate::survey::roofs::SHAPE_HINT, "flat"),
        ];
        assert_eq!(get(&written(&laser, rec), "roof:shape"), None);
        let unknown = r#"{"roof": {"shape": "wobbly"}}"#;
        assert_eq!(
            get(&written(&[("building", "yes")], unknown), "roof:shape"),
            None
        );
    }

    #[test]
    fn a_flat_roof_seen_from_the_street_is_not_written() {
        let flat = r#"{"source": "street", "roof": {"shape": "flat"}, "roof_levels": 0}"#;
        let tags = written(&[("building", "yes")], flat);
        assert_eq!(get(&tags, "roof:shape"), None);
        assert_eq!(get(&tags, "roof:levels"), None);
        let pitched = r#"{"source": "street", "roof": {"shape": "mansard"}, "roof_levels": 1}"#;
        let tags = written(&[("building", "yes")], pitched);
        assert_eq!(get(&tags, "roof:shape"), Some("mansard"));
        assert_eq!(get(&tags, "roof:levels"), Some("1"));
        let photo = r#"{"source": "photo", "roof": {"shape": "flat"}, "roof_levels": 0}"#;
        let tags = written(&[("building", "yes")], photo);
        assert_eq!(get(&tags, "roof:shape"), Some("flat"));
        assert_eq!(get(&tags, "roof:levels"), Some("0"));
    }

    #[test]
    fn orientation_follows_the_roof_it_was_seen_on() {
        let rec = r#"{"roof": {"shape": "gabled", "orientation": "across"}}"#;
        let tags = written(&[("building", "yes")], rec);
        assert_eq!(get(&tags, "roof:orientation"), Some("across"));
        let same = written(&[("building", "yes"), ("roof:shape", "gable")], rec);
        assert_eq!(get(&same, "roof:orientation"), Some("across"));
        let other = written(&[("building", "yes"), ("roof:shape", "hipped")], rec);
        assert_eq!(get(&other, "roof:orientation"), None);
        let direction = [("building", "yes"), ("roof:direction", "90")];
        assert_eq!(get(&written(&direction, rec), "roof:orientation"), None);
        let alone = r#"{"roof": {"orientation": "along"}}"#;
        assert_eq!(
            get(&written(&[("building", "yes")], alone), "roof:orientation"),
            None
        );
    }

    #[test]
    fn roof_storeys_stay_as_mapped() {
        let rec = r#"{"roof": {"shape": "gabled"}, "roof_levels": 2}"#;
        let mapped = [("building", "yes"), ("roof:levels", "1")];
        assert_eq!(get(&written(&mapped, rec), "roof:levels"), Some("1"));
    }

    #[test]
    fn shop_true_and_false() {
        let yes = r#"{"shop": true}"#;
        let no = r#"{"shop": false}"#;
        assert_eq!(
            get(&written(&[("building", "yes")], yes), "shop"),
            Some("yes")
        );
        assert_eq!(
            get(&written(&[("building", "yes")], no), "shop"),
            Some("no")
        );
        // The map's shop wins either way.
        let mapped_no = [("building", "yes"), ("shop", "no")];
        assert_eq!(get(&written(&mapped_no, yes), "shop"), Some("no"));
        let bakery = [("building", "yes"), ("shop", "bakery")];
        assert_eq!(get(&written(&bakery, no), "shop"), Some("bakery"));
        let cafe = [("building", "yes"), ("amenity", "cafe")];
        assert_eq!(get(&written(&cafe, no), "shop"), None);
        assert_eq!(get(&written(&cafe, yes), "shop"), None);
        let mut tags = tag_map(&[("building", "yes")]);
        write(&record(no), &mut tags, true);
        assert_eq!(
            get(&tags, "shop"),
            None,
            "a shop node inside keeps its shopfront"
        );
    }

    #[test]
    fn materials_and_colours_only_where_none_is_mapped_and_known() {
        let rec = r##"{"wall": {"cls": "stone_ashlar", "rgb": "#e0d0b0"},
                      "roof": {"material": {"cls": "roof_clay_tile", "rgb": "darkred"}}}"##;
        let tags = written(&[("building", "yes")], rec);
        assert_eq!(get(&tags, "building:material"), Some("stone"));
        assert_eq!(get(&tags, "building:colour"), Some("#e0d0b0"));
        assert_eq!(get(&tags, "roof:material"), Some("roof_tiles"));
        assert_eq!(get(&tags, "roof:colour"), Some("darkred"));
        let mapped = [
            ("building", "yes"),
            ("building:facade:material", "brick"),
            ("colour", "white"),
            ("roof:material", "slate"),
            ("roof:colour", "grey"),
        ];
        let tags = written(&mapped, rec);
        for key in ["building:material", "building:colour"] {
            assert_eq!(get(&tags, key), None);
        }
        assert_eq!(get(&tags, "roof:material"), Some("slate"));
        assert_eq!(get(&tags, "roof:colour"), Some("grey"));
        let unknown = r##"{"wall": {"cls": "unobtainium", "rgb": "sparkly"},
                          "roof": {"material": {"cls": "brick", "rgb": "#12345"}}}"##;
        let tags = written(&[("building", "yes")], unknown);
        for key in [
            "building:material",
            "building:colour",
            "roof:material",
            "roof:colour",
        ] {
            assert_eq!(get(&tags, key), None, "{key}");
        }
    }

    #[test]
    fn year_or_decade_where_no_date_is_mapped() {
        let year = written(&[("building", "yes")], r#"{"year": 1897, "decade": 1890}"#);
        assert_eq!(get(&year, "start_date"), Some("1897"));
        let decade = written(&[("building", "yes")], r#"{"decade": 1890}"#);
        assert_eq!(get(&decade, "start_date"), Some("1890s"));
        assert_eq!(crate::osm_parser::building_start_year(&decade), Some(1890));
        let mapped = [("building", "yes"), ("construction_date", "1765")];
        let tags = written(&mapped, r#"{"decade": 1800}"#);
        assert_eq!(get(&tags, "start_date"), None);
    }

    #[test]
    fn the_marker_lists_what_a_record_wrote() {
        let tags = written(
            &[("building", "yes"), ("building:levels", "2")],
            r#"{"levels": 3, "shop": true}"#,
        );
        assert_eq!(get(&tags, MARKER), Some("shop"));
        let none = written(&[("building", "yes"), ("shop", "no")], r#"{"shop": true}"#);
        assert_eq!(get(&none, MARKER), None);
    }

    #[test]
    fn matched_by_id_with_the_anchor_inside_else_by_position() {
        let mut elements = vec![
            ProcessedElement::Way(rect_way(1, 0, 0, 9, 9, &[("building", "yes")])),
            ProcessedElement::Way(rect_way(2, 20, 0, 29, 9, &[("building", "yes")])),
        ];
        // Way 1 named, but the anchor lies in way 2: position decides.
        let v = values(&[(r#"{"osm": "way/1", "levels": 5}"#, (25.0, 5.0))]);
        let applied = v.apply_quietly(&mut elements, &world(), 1.0);
        assert_eq!(applied.by_position, 1);
        assert_eq!(get(elements[0].tags(), "building:levels"), None);
        assert_eq!(get(elements[1].tags(), "building:levels"), Some("5"));
        let v = values(&[(r#"{"osm": "way/1", "levels": 6}"#, (4.0, 4.0))]);
        assert_eq!(v.apply_quietly(&mut elements, &world(), 1.0).by_id, 1);
        assert_eq!(get(elements[0].tags(), "building:levels"), Some("6"));
    }

    #[test]
    fn areas_that_disagree_reject_the_match() {
        let mut elements = vec![ProcessedElement::Way(rect_way(
            1,
            0,
            0,
            9,
            9,
            &[("building", "yes")],
        ))];
        let v = values(&[
            (
                r#"{"osm": "way/1", "area_m2": 400, "levels": 5}"#,
                (4.0, 4.0),
            ),
            (r#"{"area_m2": 30, "levels": 5}"#, (4.0, 4.0)),
        ]);
        let applied = v.apply_quietly(&mut elements, &world(), 1.0);
        assert_eq!(applied.unmatched, 2);
        assert_eq!(get(elements[0].tags(), "building:levels"), None);
        let v = values(&[(
            r#"{"osm": "way/1", "area_m2": 150, "levels": 5}"#,
            (4.0, 4.0),
        )]);
        assert_eq!(v.apply_quietly(&mut elements, &world(), 1.0).by_id, 1);
    }

    #[test]
    fn records_never_add_remove_or_touch_parts_and_unmatched_ones_are_ignored() {
        let mut elements = vec![
            ProcessedElement::Way(rect_way(1, 0, 0, 19, 19, &[("building", "yes")])),
            ProcessedElement::Way(rect_way(2, 2, 2, 8, 8, &[("building:part", "yes")])),
            ProcessedElement::Way(rect_way(3, 40, 40, 49, 49, &[("landuse", "grass")])),
        ];
        let v = values(&[
            (r#"{"building": "house"}"#, (5.0, 5.0)),
            (r#"{"building": "house"}"#, (45.0, 45.0)),
            (r#"{"building": "house"}"#, (150.0, 150.0)),
        ]);
        let applied = v.apply_quietly(&mut elements, &world(), 1.0);
        assert_eq!(elements.len(), 3);
        assert_eq!((applied.by_position, applied.unmatched), (1, 2));
        assert_eq!(get(elements[0].tags(), "building"), Some("house"));
        assert_eq!(get(elements[1].tags(), "building"), None);
        assert_eq!(get(elements[2].tags(), "building"), None);
    }

    #[test]
    fn a_relation_takes_the_record_on_its_own_tags() {
        let member = |id, x0, x1, role| ProcessedMember {
            role,
            way: Arc::new(rect_way(id, x0, 0, x1, 20, &[])),
        };
        let mut elements = vec![ProcessedElement::Relation(ProcessedRelation {
            id: 7,
            tags: tag_map(&[("type", "multipolygon"), ("building", "yes")]),
            members: vec![
                member(70, 0, 30, ProcessedMemberRole::Outer),
                member(71, 10, 20, ProcessedMemberRole::Inner),
            ],
        })];
        // The courtyard is not the building.
        let v = values(&[(r#"{"osm": "relation/7", "levels": 3}"#, (15.0, 10.0))]);
        assert_eq!(v.apply_quietly(&mut elements, &world(), 1.0).unmatched, 1);
        let v = values(&[(r#"{"osm": "relation/7", "levels": 3}"#, (5.0, 10.0))]);
        assert_eq!(v.apply_quietly(&mut elements, &world(), 1.0).by_id, 1);
        assert_eq!(get(elements[0].tags(), "building:levels"), Some("3"));
    }

    #[test]
    fn one_record_per_building_ids_first_then_file_order() {
        let mk = || {
            vec![ProcessedElement::Way(rect_way(
                1,
                0,
                0,
                9,
                9,
                &[("building", "yes")],
            ))]
        };
        let v = values(&[
            (r#"{"levels": 2}"#, (4.0, 4.0)),
            (r#"{"osm": "way/1", "levels": 3}"#, (4.0, 4.0)),
            (r#"{"levels": 4}"#, (5.0, 5.0)),
        ]);
        let mut a = mk();
        let applied = v.apply_quietly(&mut a, &world(), 1.0);
        assert_eq!(
            (applied.by_id, applied.by_position, applied.unmatched),
            (1, 0, 2)
        );
        assert_eq!(get(a[0].tags(), "building:levels"), Some("3"));
        let mut b = mk();
        v.apply_quietly(&mut b, &world(), 1.0);
        assert_eq!(a[0].tags(), b[0].tags());
    }

    #[test]
    fn a_shop_node_inside_keeps_shop_no_off() {
        let mut cafe = ProcessedNode {
            id: 9,
            tags: tag_map(&[("amenity", "cafe")]),
            x: 4,
            z: 4,
        };
        let mut elements = vec![
            ProcessedElement::Way(rect_way(1, 0, 0, 9, 9, &[("building", "yes")])),
            ProcessedElement::Way(rect_way(2, 20, 0, 29, 9, &[("building", "yes")])),
            ProcessedElement::Node(cafe.clone()),
        ];
        let v = values(&[
            (r#"{"shop": false}"#, (5.0, 5.0)),
            (r#"{"shop": false}"#, (25.0, 5.0)),
        ]);
        v.apply_quietly(&mut elements, &world(), 1.0);
        assert_eq!(get(elements[0].tags(), "shop"), None);
        assert_eq!(get(elements[1].tags(), "shop"), Some("no"));
        // Upstairs it is not a shopfront.
        cafe.tags.insert("level".into(), "2".into());
        let mut elements = vec![
            ProcessedElement::Way(rect_way(1, 0, 0, 9, 9, &[("building", "yes")])),
            ProcessedElement::Node(cafe),
        ];
        values(&[(r#"{"shop": false}"#, (5.0, 5.0))]).apply_quietly(&mut elements, &world(), 1.0);
        assert_eq!(get(elements[0].tags(), "shop"), Some("no"));
    }

    #[test]
    fn only_buildings_a_record_can_reach_are_read() {
        let elements = vec![
            ProcessedElement::Way(rect_way(1, 0, 0, 9, 9, &[("building", "yes")])),
            ProcessedElement::Way(rect_way(2, 100, 100, 109, 109, &[("building", "yes")])),
            ProcessedElement::Way(rect_way(3, 150, 150, 159, 159, &[("building", "yes")])),
        ];
        let v = values(&[(r#"{"osm": "way/3"}"#, (5.0, 5.0))]);
        let read: Vec<u64> = outlines(&elements, &world(), 1.0, &v.wanted())
            .iter()
            .map(|o| o.key.1)
            .collect();
        assert_eq!(read, vec![1, 3]);
    }

    #[test]
    fn files_newer_broken_or_with_unknown_fields() {
        assert!(matches!(
            parse(r#"{"version": 2, "buildings": []}"#),
            Ok(Parsed::Newer(2))
        ));
        assert!(parse("{\"version\": 1, \"buildings\": [").is_err());
        let text = r#"{"version": 1, "extra": 1, "buildings": [
            {"anchor": [1, 2], "levels": 3, "facade_story": "long"},
            {"anchor": [1, 2], "levels": "three"}]}"#;
        let Ok(Parsed::Records(records, unreadable)) = parse(text) else {
            panic!("version 1 reads");
        };
        assert_eq!((records.len(), unreadable), (1, 1));
        assert_eq!(records[0].levels, Some(3));
        let missing = std::path::Path::new("/nonexistent/values.json");
        let spec = ProjectionSpec::local(1.0);
        let bbox = LLBBox::new(0.0, 0.0, 0.01, 0.01).unwrap();
        assert!(load(missing, &spec, &bbox).is_none());
    }

    #[test]
    fn anchors_are_placed_as_the_parser_places_nodes() {
        let dir = std::env::temp_dir().join(format!("arnis-values-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("values.json");
        std::fs::write(
            &path,
            r#"{"version": 1, "buildings": [{"anchor": [0.005, 0.005], "levels": 3}, {"levels": 1}]}"#,
        )
        .unwrap();
        let spec = ProjectionSpec::local(1.0);
        let bbox = LLBBox::new(0.0, 0.0, 0.01, 0.01).unwrap();
        let v = load(&path, &spec, &bbox).unwrap();
        std::fs::remove_dir_all(&dir).ok();
        assert_eq!((v.records.len(), v.unreadable), (1, 1));
        let (transformer, xzbbox) = spec.transformer(&bbox).unwrap();
        let centre = transformer.transform_point(LLPoint::new(0.005, 0.005).unwrap());
        let (x, z) = (centre.x, centre.z);
        let mut elements = vec![ProcessedElement::Way(rect_way(
            1,
            x - 3,
            z - 3,
            x + 3,
            z + 3,
            &[("building", "yes")],
        ))];
        assert_eq!(v.apply_quietly(&mut elements, &xzbbox, 1.0).by_position, 1);
    }
}
