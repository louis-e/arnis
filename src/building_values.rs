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
//!   "year": 1897,                     or "decade": 1890
//!   "window_surround": "frames",      none, frames or shutters
//!   "balconies": "some",              none, some or all
//!   "eave_m": 13.5,                   metres from the ground to the top of the walls
//!   "ignore": ["building:levels"],    mapped tags of the building the record's values replace
//!   "leave_out": ["way/124"]          mapped parts and roofs of the building that are not built
//! }]}
//! ```
//!
//! `ignore` takes those mapped tags off first; `eave_m` becomes `height`, ahead of the laser.
//!
//! `cls` is an OSM material word or a material class of the detail format
//! (`stone_ashlar`, `roof_clay_tile`, ...), `rgb` a hex colour or colour name,
//! `orientation` the ridge along or across the outline's longer side. Unknown
//! fields are ignored, a newer version is skipped, and a file that does not
//! read is warned about once: generation goes on without it.
//!
//! The facade details sit on the outline, as `arnis:no_shop` does: a building
//! drawn by its parts takes none of them.
//! Balconies `all` give way to a fire escape or a porch the generator builds.

use crate::block_definitions::{get_roof_block_for_material, get_wall_block_for_material};
use crate::colors::color_text_to_rgb_tuple;
use crate::coordinate_system::cartesian::XZBBox;
use crate::coordinate_system::geographic::{LLBBox, LLPoint};
use crate::coordinate_system::transformation::CoordTransformer;
use crate::deterministic_rng::element_rng;
use crate::element_processing::buildings::{
    assemble_relation_rings, parse_roof_type, relation_outer_rings, street_shops, tagged_shop,
    BuildingCategory, RoofType, WALL_MATERIAL_KEYS,
};
use crate::element_processing::subprocessor::interior::index::element_tenant;
use crate::element_processing::subprocessor::interior::uses::{
    use_from_building_type, use_from_tags, Tenant, Use,
};
use crate::osm_parser::{
    is_absurd_measure, OsmData, OsmElement, ProcessedElement, ProcessedMemberRole, ProcessedNode,
};
use crate::projection::ProjectionSpec;
use colored::Colorize;
use fnv::{FnvHashMap, FnvHashSet};
use serde::Deserialize;
use std::collections::HashMap;
use std::path::Path;

pub const VERSION: u32 = 1;
/// Lists the keys a record wrote; nothing reads it.
pub const MARKER: &str = "arnis:values";
/// Set where a record saw no shop; only the ground floor reads it.
pub const NO_SHOP: &str = "arnis:no_shop";
/// What a record saw dressing the windows: `none`, `frames` or `shutters`.
pub const WINDOW_SURROUND: &str = "arnis:window_surround";
/// How many balconies a record saw: `none`, `some` or `all`.
pub const BALCONIES: &str = "arnis:balconies";
/// The building entry whose values a building took.
pub const ENTRY: &str = "arnis:entry";
const BUCKET: f64 = 32.0;
/// Bucket cells past which an outline is kept beside the grid, not in it.
const WIDE_CELLS: i64 = 4096;
const YEAR_KEYS: [&str; 3] = ["start_date", "construction_date", "year_of_construction"];
/// Mapped tags a record may have ignored, beside the wall's material keys.
pub const IGNORABLE: [&str; 15] = [
    "height",
    "building:height",
    "building:levels",
    "roof:levels",
    "roof:height",
    "min_height",
    "roof:shape",
    "roof:orientation",
    "roof:direction",
    "building:colour",
    "colour",
    "building:cladding",
    "material",
    "roof:material",
    "roof:colour",
];
/// Most elements a record leaves out, and the reach of an eave in metres.
const MAX_LEFT_OUT: usize = 64;
const EAVE_M: std::ops::RangeInclusive<f64> = 2.0..=1000.0;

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
    pub window_surround: Option<String>,
    pub balconies: Option<String>,
    pub eave_m: Option<f64>,
    pub ignore: Option<Vec<String>>,
    pub leave_out: Option<Vec<String>>,
    /// The building entry a record is of, none for a file's: it goes to the building it names
    /// and to no other, after the file's records.
    #[serde(skip)]
    pub entry: Option<String>,
    /// The elements that entry replaces.
    #[serde(skip)]
    pub replaces: Vec<(&'static str, u64)>,
}

impl Record {
    /// The mapped tags the record has ignored, of those it may.
    fn ignored(&self) -> impl Iterator<Item = &str> {
        let keys = self.ignore.iter().flatten().map(String::as_str);
        keys.filter(|k| IGNORABLE.contains(k) || WALL_MATERIAL_KEYS.contains(k))
    }

    /// The eave it gives, if that is a building's.
    fn eave(&self) -> Option<f64> {
        self.eave_m.filter(|h| EAVE_M.contains(h))
    }

    /// The element the record names.
    pub fn element(&self) -> Option<(&'static str, u64)> {
        let (kind, id) = self.osm.as_deref().and_then(osm_key)?;
        Some((kind.name(), id))
    }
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
    /// Whether a file gave records, which the run's line counts.
    from_file: bool,
    /// The run's projection, for the map's nodes before they are parsed.
    projection: Option<(CoordTransformer, XZBBox, f64)>,
    /// Per record, where [`BuildingValues::apply_to_map`] put it and which tags it wrote there.
    in_map: Vec<Option<InMap>>,
}

struct InMap {
    key: (Kind, u64),
    by_id: bool,
    keys: Vec<&'static str>,
}

/// Which of a record's values a pass writes: those parts inherit go into the map before it is
/// parsed, storeys, the roof's form, the shop and the facade details after the laser and Overture.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Stage {
    Map,
    Measured,
    All,
}

impl Stage {
    /// `with_eave`: the record gives a height, which its storeys go along with into the map.
    fn takes(self, key: &str, with_eave: bool) -> bool {
        if with_eave && key == "building:levels" {
            return self != Stage::Measured;
        }
        let measured = matches!(
            key,
            "building:levels"
                | "roof:shape"
                | "roof:orientation"
                | "roof:levels"
                | "shop"
                | NO_SHOP
                | WINDOW_SURROUND
                | BALCONIES
        );
        match self {
            Stage::Map => !measured,
            Stage::Measured => measured,
            Stage::All => true,
        }
    }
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

impl Kind {
    fn name(self) -> &'static str {
        match self {
            Kind::Way => "way",
            Kind::Relation => "relation",
        }
    }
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

/// The records of the file `path`, and how many of it do not read; None, with one line, when
/// it does not read or is newer than this build.
fn read_file(path: &Path) -> Option<(Vec<Record>, usize)> {
    let parsed = std::fs::read_to_string(path)
        .map_err(|e| e.to_string())
        .and_then(|text| parse(&text));
    match parsed {
        Ok(Parsed::Records(records, unreadable)) => Some((records, unreadable)),
        Ok(Parsed::Newer(version)) => {
            println!(
                "  Building values {} are version {version}, newer than this Arnis reads; skipped",
                path.display()
            );
            None
        }
        Err(why) => {
            eprintln!(
                "{} Building values {} not read ({why}); generating without them",
                "Warning:".yellow().bold(),
                path.display()
            );
            None
        }
    }
}

/// The values of a run for the area `llbbox` as it is projected: the records of the file
/// `path`, then `listed`, those of the building entries; None when there are none.
pub fn load(
    path: Option<&Path>,
    listed: Vec<Record>,
    spec: &ProjectionSpec,
    llbbox: &LLBBox,
) -> Option<BuildingValues> {
    let file = path.and_then(read_file);
    if file.is_none() && listed.is_empty() {
        return None;
    }
    let from_file = file.is_some();
    let (mut records, unreadable) = file.unwrap_or_default();
    records.extend(listed);
    let (transformer, xzbbox) = match spec.transformer(llbbox) {
        Ok(t) => t,
        Err(why) => {
            eprintln!(
                "{} Building values not used ({why}); generating without them",
                "Warning:".yellow().bold()
            );
            return None;
        }
    };
    let mut values = BuildingValues::place(records, |lat, lon| {
        LLPoint::new(lat, lon)
            .ok()
            .map(|p| transformer.transform_point_f64(p))
    });
    values.unreadable += unreadable;
    values.from_file = from_file;
    values.projection = Some((transformer, xzbbox, spec.scale));
    Some(values)
}

/// The values of this run, a file's and the building entries', their map stage written into
/// `data` before it is parsed.
pub fn for_run(
    args: &crate::args::Args,
    data: &mut OsmData,
    llbbox: &LLBBox,
) -> Option<BuildingValues> {
    let listed = crate::models_3d::entries::values_for(args, data);
    let spec = ProjectionSpec::from_args(args);
    let mut values = load(args.building_values.as_deref(), listed, &spec, llbbox)?;
    values.apply_to_map(data);
    Some(values)
}

impl BuildingValues {
    #[cfg(test)]
    pub fn for_tests(json: &str, xz: (f64, f64)) -> Self {
        Self {
            records: vec![(serde_json::from_str(json).unwrap(), xz)],
            ..Self::default()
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

    /// Writes each record onto the building it matches and prints one line about a file's.
    pub fn apply(&self, elements: &mut [ProcessedElement], xzbbox: &XZBBox, scale: f64) {
        let applied = self.apply_quietly(elements, xzbbox, scale);
        if !self.from_file {
            return;
        }
        let of_file = self.records.iter().filter(|(r, _)| r.entry.is_none());
        println!(
            "  Building values: {} of {} records matched ({} by id, {} by position), {} values written{}",
            (applied.by_id + applied.by_position)
                .to_string()
                .bright_white()
                .bold(),
            of_file.count() + self.unreadable,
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
                .chain(self.in_map.iter().flatten().map(|m| m.key))
                .collect(),
            cells: self.records.iter().map(|(_, xz)| Grid::cell(*xz)).collect(),
        }
    }

    /// Per record, the outline it goes to and whether by id: the building its OSM id names, if
    /// the anchor lies inside it and the areas agree within a factor of two; else the smallest
    /// building around the anchor whose area agrees. Each building takes one record, id
    /// matches first, then file order; a building entry's record goes by its id alone, wherever
    /// its anchor lies, to a building no record of a file took. `open`: the records still to match.
    fn match_records(
        &self,
        outlines: &[Outline],
        taken: &mut [bool],
        open: &[bool],
    ) -> Vec<Option<(usize, bool)>> {
        let grid = Grid::new(outlines);
        let mut by_id: FnvHashMap<(Kind, u64), Vec<usize>> = FnvHashMap::default();
        for (i, o) in outlines.iter().enumerate() {
            by_id.entry(o.key).or_default().push(i);
        }
        let mut matched = vec![None; self.records.len()];
        let by_ids = |listed: bool, taken: &mut [bool], matched: &mut [Option<(usize, bool)>]| {
            for (r, (record, xz)) in self.records.iter().enumerate() {
                let key = record.osm.as_deref().and_then(osm_key);
                let Some(key) = key.filter(|_| open[r] && record.entry.is_some() == listed) else {
                    continue;
                };
                // A file's record must lie in the building it names; an entry lists its elements.
                let hit = by_id.get(&key).into_iter().flatten().copied().find(|&o| {
                    let agrees = outlines[o].contains(*xz) && areas_agree(record, &outlines[o]);
                    !taken[o] && (listed || agrees)
                });
                if let Some(o) = hit {
                    taken[o] = true;
                    matched[r] = Some((o, true));
                }
            }
        };
        by_ids(false, taken, &mut matched);
        for (r, (record, xz)) in self.records.iter().enumerate() {
            if !open[r] || matched[r].is_some() || record.entry.is_some() {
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
            if let Some(o) = hit {
                taken[o] = true;
                matched[r] = Some((o, false));
            }
        }
        by_ids(true, taken, &mut matched);
        matched
    }

    /// Writes what only the map decides (type, wall and roof material and colour, shop, year)
    /// into the map before it is parsed, so a building's parts take them as they take its
    /// mapped tags. Storeys and the roof's form wait for the laser and Overture in [`Self::apply`].
    pub fn apply_to_map(&mut self, data: &mut OsmData) {
        let Some((transformer, xzbbox, scale)) = self.projection.take() else {
            return;
        };
        let elements = data.elements_mut();
        let outlines = raw_outlines(elements, &transformer, &xzbbox, scale, &self.wanted());
        let mut taken = vec![false; outlines.len()];
        let open = vec![true; self.records.len()];
        let matched = self.match_records(&outlines, &mut taken, &open);
        let walled = walled_parts(elements, &transformer);
        // The map query lists a way again as a relation's member: every copy takes the tags.
        let mut copies: FnvHashMap<(Kind, u64), Vec<usize>> = matched
            .iter()
            .flatten()
            .map(|&(o, _)| (outlines[o].key, Vec::new()))
            .collect();
        for (i, e) in elements.iter().enumerate() {
            let kind = match e.r#type.as_str() {
                "way" => Kind::Way,
                "relation" => Kind::Relation,
                _ => continue,
            };
            if let Some(at) = copies.get_mut(&(kind, e.id)) {
                at.push(i);
            }
        }
        self.in_map = matched
            .iter()
            .enumerate()
            .map(|(r, m)| {
                let (o, by_id) = (*m)?;
                let first = outlines[o].index;
                let tags = elements[first].tags.get_or_insert_with(HashMap::new);
                let around = Around {
                    part_walls: walled.iter().any(|p| outlines[o].contains(*p)),
                    ..Around::default()
                };
                let record = &self.records[r].0;
                let keys = write(record, tags, around, Stage::Map);
                let wrote: Vec<(&str, String)> =
                    keys.iter().map(|k| (*k, tags[*k].clone())).collect();
                for &i in copies[&outlines[o].key].iter().filter(|&&i| i != first) {
                    let tags = elements[i].tags.get_or_insert_with(HashMap::new);
                    for key in record.ignored() {
                        tags.remove(key);
                    }
                    for (k, v) in &wrote {
                        tags.insert(k.to_string(), v.clone());
                    }
                }
                leave_out(record, elements, &outlines[o], &transformer);
                Some(InMap {
                    key: outlines[o].key,
                    by_id,
                    keys,
                })
            })
            .collect();
        self.projection = Some((transformer, xzbbox, scale));
    }

    fn wants_shop_check(&self, matched: &[Option<(usize, bool)>]) -> bool {
        self.records
            .iter()
            .zip(matched)
            .any(|((record, _), m)| m.is_some() && record.shop == Some(false))
    }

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
        let mut taken = vec![false; outlines.len()];
        // Matched in the map: the rest of its values go to the same building.
        let mut matched: Vec<Option<(usize, bool)>> = vec![None; self.records.len()];
        let mut open = vec![true; self.records.len()];
        let mut at: FnvHashMap<(Kind, u64), usize> = FnvHashMap::default();
        for (o, outline) in outlines.iter().enumerate() {
            at.entry(outline.key).or_insert(o);
        }
        let of_file = |r: usize| self.records[r].0.entry.is_none();
        for (r, in_map) in self.in_map.iter().enumerate() {
            let Some(in_map) = in_map else { continue };
            open[r] = false;
            if !of_file(r) {
            } else if in_map.by_id {
                applied.by_id += 1;
            } else {
                applied.by_position += 1;
            }
            applied.written += usize::from(of_file(r)) * in_map.keys.len();
            if let Some(o) = at.get(&in_map.key).copied().filter(|&o| !taken[o]) {
                taken[o] = true;
                matched[r] = Some((o, in_map.by_id));
            }
        }
        for (r, m) in self
            .match_records(&outlines, &mut taken, &open)
            .into_iter()
            .enumerate()
        {
            if let Some((o, by_id)) = m {
                matched[r] = Some((o, by_id));
                if !of_file(r) {
                } else if by_id {
                    applied.by_id += 1;
                } else {
                    applied.by_position += 1;
                }
            } else if open[r] && of_file(r) {
                applied.unmatched += 1;
            }
        }

        let street_shop = if self.wants_shop_check(&matched) {
            let grid = Grid::new(&outlines);
            mapped_street_shops(elements.iter().filter_map(element_tenant), &outlines, &grid)
        } else {
            vec![false; outlines.len()]
        };
        for (r, m) in matched.iter().enumerate() {
            let Some((o, _)) = *m else { continue };
            let tags = match &mut elements[outlines[o].index] {
                ProcessedElement::Way(w) => &mut w.tags,
                ProcessedElement::Relation(rel) => &mut rel.tags,
                ProcessedElement::Node(n) => &mut n.tags,
            };
            let in_map = self.in_map.get(r).and_then(Option::as_ref);
            let stage = if in_map.is_some() {
                Stage::Measured
            } else {
                Stage::All
            };
            let around = Around {
                street_shop: street_shop[o],
                ..Around::default()
            };
            let keys = write(&self.records[r].0, tags, around, stage);
            applied.written += usize::from(of_file(r)) * keys.len();
            let all: Vec<&str> = in_map
                .into_iter()
                .flat_map(|m| m.keys.iter().copied())
                .chain(keys)
                .collect();
            if !all.is_empty() {
                tags.insert(MARKER.to_string(), all.join(","));
            }
            if let Some(entry) = &self.records[r].0.entry {
                tags.insert(ENTRY.to_string(), entry.clone());
            }
        }
        applied
    }
}

/// Strips the left-out parts that lie in the record's building or that its entry replaces.
fn leave_out(
    record: &Record,
    elements: &mut [OsmElement],
    outline: &Outline,
    transformer: &CoordTransformer,
) {
    let named = record.leave_out.iter().flatten().take(MAX_LEFT_OUT);
    let gone: FnvHashSet<(Kind, u64)> = named.filter_map(|e| osm_key(e)).collect();
    if gone.is_empty() {
        return;
    }
    let key = |e: &OsmElement| {
        let kind = match e.r#type.as_str() {
            "way" => Kind::Way,
            "relation" => Kind::Relation,
            _ => return None,
        };
        // Only what belongs to a building: a part, or a roof standing before it.
        let part = e.tags.as_ref().is_some_and(|t| {
            t.contains_key("building:part") || t.get("building").is_some_and(|b| b == "roof")
        });
        Some((kind, e.id)).filter(|key| part && gone.contains(key))
    };
    let ways_of = |e: &OsmElement| -> Vec<u64> {
        match e.r#type.as_str() {
            "way" => vec![e.id],
            _ => {
                let ways = e.members.iter().filter(|m| m.r#type == "way");
                ways.map(|m| m.r#ref).collect()
            }
        }
    };
    let ways: FnvHashSet<u64> = elements
        .iter()
        .filter(|e| key(e).is_some())
        .flat_map(ways_of)
        .collect();
    let nodes_of: FnvHashMap<u64, &[u64]> = elements
        .iter()
        .filter(|e| e.r#type == "way" && ways.contains(&e.id))
        .map(|e| (e.id, e.nodes.as_deref().unwrap_or_default()))
        .collect();
    let wanted: FnvHashSet<u64> = nodes_of.values().flat_map(|n| n.iter().copied()).collect();
    let at: FnvHashMap<u64, (f64, f64)> = elements
        .iter()
        .filter(|e| e.r#type == "node" && wanted.contains(&e.id))
        .filter_map(|e| {
            let p = transformer.transform_point(LLPoint::new(e.lat?, e.lon?).ok()?);
            Some((e.id, (f64::from(p.x) + 0.5, f64::from(p.z) + 0.5)))
        })
        .collect();
    let inside = |e: &OsmElement| {
        let ways = ways_of(e);
        let nodes = ways.iter().filter_map(|w| nodes_of.get(w));
        let points: Vec<(f64, f64)> = nodes
            .flat_map(|n| n.iter().filter_map(|id| at.get(id).copied()))
            .collect();
        let n = points.len() as f64;
        let middle = (
            points.iter().map(|p| p.0).sum::<f64>() / n,
            points.iter().map(|p| p.1).sum::<f64>() / n,
        );
        !points.is_empty() && outline.contains(middle)
    };
    let goes: Vec<usize> = elements
        .iter()
        .enumerate()
        .filter(|(_, e)| {
            key(e)
                .is_some_and(|(kind, id)| record.replaces.contains(&(kind.name(), id)) || inside(e))
        })
        .map(|(i, _)| i)
        .collect();
    for i in goes {
        elements[i].tags = None;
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
        // A stray node far off spans more cells than there are anchors.
        if span(a, b) > self.cells.len() as i64 {
            return self
                .cells
                .iter()
                .any(|c| (a.0..=b.0).contains(&c.0) && (a.1..=b.1).contains(&c.1));
        }
        (a.0..=b.0).any(|bx| (a.1..=b.1).any(|bz| self.cells.contains(&(bx, bz))))
    }
}

/// Bucket cells in the box from `a` to `b`.
fn span(a: (i64, i64), b: (i64, i64)) -> i64 {
    (b.0 - a.0 + 1).saturating_mul(b.1 - a.1 + 1)
}

/// The same outlines from the map before it is parsed, its nodes projected as the parser
/// projects them.
fn raw_outlines(
    elements: &[OsmElement],
    transformer: &CoordTransformer,
    xzbbox: &XZBBox,
    scale: f64,
    wanted: &Wanted,
) -> Vec<Outline> {
    let outline = |e: &OsmElement| e.tags.as_ref().is_some_and(is_outline);
    let role = |m: &crate::osm_parser::OsmMember| m.role.trim().to_ascii_lowercase();
    // A building relation with parts draws nothing itself; its outline way is matched instead.
    let drawn_relation = |e: &OsmElement| {
        e.r#type == "relation"
            && outline(e)
            && e.tags.as_ref().is_some_and(|t| {
                matches!(
                    t.get("type").map(String::as_str),
                    Some("multipolygon" | "building")
                )
            })
            && !e.members.iter().any(|m| role(m) == "part")
    };
    let member_ways: FnvHashSet<u64> = elements
        .iter()
        .filter(|e| drawn_relation(e))
        .flat_map(|e| {
            e.members
                .iter()
                .filter(|m| m.r#type == "way")
                .map(|m| m.r#ref)
        })
        .collect();
    let mut ways: FnvHashMap<u64, &OsmElement> = FnvHashMap::default();
    let mut node_ids: FnvHashSet<u64> = FnvHashSet::default();
    for e in elements.iter().filter(|e| e.r#type == "way") {
        let member = member_ways.contains(&e.id);
        if member {
            ways.insert(e.id, e);
        }
        if member || outline(e) {
            node_ids.extend(e.nodes.iter().flatten().copied());
        }
    }
    let nodes: FnvHashMap<u64, (i32, i32)> = elements
        .iter()
        .filter(|e| e.r#type == "node" && node_ids.contains(&e.id))
        .filter_map(|e| {
            let p = transformer.transform_point(LLPoint::new(e.lat?, e.lon?).ok()?);
            Some((e.id, (p.x, p.z)))
        })
        .collect();
    let ring = |refs: &[u64]| -> Vec<ProcessedNode> {
        refs.iter()
            .filter_map(|id| {
                nodes.get(id).map(|&(x, z)| ProcessedNode {
                    id: *id,
                    tags: Default::default(),
                    x,
                    z,
                })
            })
            .collect()
    };
    let mut out = Vec::new();
    // A copy listed again is the same building, as the parser reads it.
    let mut seen: FnvHashSet<(Kind, u64)> = FnvHashSet::default();
    for (index, e) in elements.iter().enumerate() {
        let refs = e.nodes.as_deref().unwrap_or_default();
        if e.r#type == "way" && outline(e) {
            let key = (Kind::Way, e.id);
            if !seen.insert(key) {
                continue;
            }
            let nodes = ring(refs);
            let closed = refs.len() >= 4 && refs.first() == refs.last();
            if closed && wanted.reaches(key, nodes.iter()) {
                out.extend(Outline::new(
                    index,
                    key,
                    vec![ring_points(&nodes)],
                    Vec::new(),
                    scale,
                ));
            }
        } else if drawn_relation(e) {
            let key = (Kind::Relation, e.id);
            if !seen.insert(key) {
                continue;
            }
            let members = |inner: bool| -> Vec<Vec<ProcessedNode>> {
                e.members
                    .iter()
                    .filter(|m| m.r#type == "way" && (role(m) == "inner") == inner)
                    .filter_map(|m| ways.get(&m.r#ref))
                    .map(|w| ring(w.nodes.as_deref().unwrap_or_default()))
                    .collect()
            };
            let outer = members(false);
            if !wanted.reaches(key, outer.iter().flatten()) {
                continue;
            }
            let rings = assemble_relation_rings(outer, xzbbox)
                .iter()
                .map(|r| ring_points(r))
                .collect();
            let holes = assemble_relation_rings(members(true), xzbbox)
                .iter()
                .map(|r| ring_points(r))
                .collect();
            out.extend(Outline::new(index, key, rings, holes, scale));
        }
    }
    out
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
    wide: Vec<usize>,
}

impl Grid {
    fn cell((x, z): (f64, f64)) -> (i64, i64) {
        ((x / BUCKET).floor() as i64, (z / BUCKET).floor() as i64)
    }

    fn new(outlines: &[Outline]) -> Self {
        let mut buckets: FnvHashMap<(i64, i64), Vec<usize>> = FnvHashMap::default();
        let mut wide = Vec::new();
        for (i, o) in outlines.iter().enumerate() {
            let (a, b) = (Self::cell(o.min), Self::cell(o.max));
            if span(a, b) > WIDE_CELLS {
                wide.push(i);
                continue;
            }
            for bx in a.0..=b.0 {
                for bz in a.1..=b.1 {
                    buckets.entry((bx, bz)).or_default().push(i);
                }
            }
        }
        Self { buckets, wide }
    }

    fn near(&self, xz: (f64, f64)) -> impl Iterator<Item = usize> + '_ {
        self.buckets
            .get(&Self::cell(xz))
            .into_iter()
            .flatten()
            .chain(&self.wide)
            .copied()
    }
}

/// Outlines with a shop, cafe or bank mapped inside at street level.
/// The outlines with a shop mapped inside at street level: a node, or an area smaller than the building.
fn mapped_street_shops(
    tenants: impl Iterator<Item = (Tenant, Option<i64>)>,
    outlines: &[Outline],
    grid: &Grid,
) -> Vec<bool> {
    let mut found = vec![false; outlines.len()];
    for (tenant, area) in tenants {
        let xz = (f64::from(tenant.x) + 0.5, f64::from(tenant.z) + 0.5);
        if street_shops(&[tenant]).is_empty() {
            continue;
        }
        for o in grid.near(xz) {
            let out = &outlines[o];
            let larger =
                area.is_none_or(|a| (out.max.0 - out.min.0) * (out.max.1 - out.min.1) > a as f64);
            if larger && out.contains(xz) {
                found[o] = true;
            }
        }
    }
    found
}

/// Middles of the parts that map their wall as `building:walls`, which the parser hands a
/// building's material down past.
fn walled_parts(elements: &[OsmElement], transformer: &CoordTransformer) -> Vec<(f64, f64)> {
    let walled = |e: &&OsmElement| {
        e.r#type == "way"
            && e.tags.as_ref().is_some_and(|t| {
                t.contains_key("building:walls")
                    && t.get("building:part").is_some_and(|v| v != "no")
            })
    };
    let ids: FnvHashSet<u64> = elements
        .iter()
        .filter(walled)
        .flat_map(|e| e.nodes.iter().flatten().copied())
        .collect();
    if ids.is_empty() {
        return Vec::new();
    }
    let nodes: FnvHashMap<u64, (f64, f64)> = elements
        .iter()
        .filter(|e| e.r#type == "node" && ids.contains(&e.id))
        .filter_map(|e| {
            let p = transformer.transform_point(LLPoint::new(e.lat?, e.lon?).ok()?);
            Some((e.id, (f64::from(p.x), f64::from(p.z))))
        })
        .collect();
    elements
        .iter()
        .filter(walled)
        .filter_map(|e| {
            let at: Vec<(f64, f64)> = e
                .nodes
                .iter()
                .flatten()
                .filter_map(|id| nodes.get(id).copied())
                .collect();
            let n = at.len() as f64;
            (!at.is_empty()).then(|| {
                (
                    at.iter().map(|p| p.0).sum::<f64>() / n,
                    at.iter().map(|p| p.1).sum::<f64>() / n,
                )
            })
        })
        .collect()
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

/// What the map says about a building outside its own tags.
#[derive(Clone, Copy, Default)]
struct Around {
    /// A shop is mapped inside at street level.
    street_shop: bool,
    /// A part maps a wall of its own that the building's material would cover.
    part_walls: bool,
}

/// Writes what the map leaves open, of the values `stage` takes; returns the keys written.
fn write(
    record: &Record,
    tags: &mut HashMap<String, String>,
    around: Around,
    stage: Stage,
) -> Vec<&'static str> {
    let street = record.source.as_deref() == Some("street");
    let mut new: Vec<(&'static str, String)> = Vec::new();
    // What the record has ignored goes before the map stage writes; the later stage finds it gone.
    if stage != Stage::Measured {
        for key in record.ignored() {
            tags.remove(key);
        }
    }
    let open = |key: &str| !tags.contains_key(key);
    if let Some(eave) = record.eave() {
        if open("height") && open("building:height") {
            // The generator takes a mapped roof's height off the building's, under a roof
            // that is not flat: the mapped one, else the one this record brings.
            let own = record.roof.as_ref().and_then(|r| r.shape.as_deref());
            let shape = tags.get("roof:shape").map(String::as_str).or(own);
            let pitched = shape.is_some_and(|s| s.trim() != "flat");
            let roof = tags.get("roof:height").filter(|_| pitched);
            let roof = roof.and_then(|h| h.trim_end_matches('m').trim().parse::<f64>().ok());
            let height = eave + roof.filter(|h| EAVE_M.contains(h)).unwrap_or(0.0);
            new.push(("height", format!("{}", (height * 10.0).round() / 10.0)));
        }
    }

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
        let keys = WALL_MATERIAL_KEYS
            .iter()
            .chain(&["building:cladding", "material"]);
        if !around.part_walls && keys.into_iter().all(|k| open(k)) && knows_wall_material(&word) {
            new.push(("building:material", word));
        }
    }
    if let Some(colour) = wall.rgb.as_deref().map(str::trim) {
        if !around.part_walls
            && open("building:colour")
            && open("building:facade:colour")
            && open("colour")
            && knows_colour(colour)
        {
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

    let typed = tags
        .get("building")
        .and_then(|b| use_from_building_type(b.trim().to_ascii_lowercase().as_str(), tags));
    let shop_type = matches!(typed, Some(Use::Shop(_) | Use::Supermarket));
    match record.shop {
        // A mapped use keeps its rooms and its ground floor, and so does a type that lets none.
        Some(true)
            if open("shop")
                && use_from_tags(tags).is_none()
                && typed.is_none_or(Use::hosts_tenants) =>
        {
            new.push(("shop", "yes".into()))
        }
        // Not as `shop=no`: signs, walkers and rooms read any shop value as a shop.
        Some(false) if open("shop") && !tagged_shop(tags) && !shop_type && !around.street_shop => {
            new.push((NO_SHOP, "yes".into()))
        }
        _ => {}
    }

    // The generator reads a year of four digits.
    let four = |y: &i32| (1000..=9999).contains(y);
    let year = record
        .year
        .filter(four)
        .map(|y| y.to_string())
        .or_else(|| record.decade.filter(four).map(|d| format!("{d}s")));
    if let Some(year) = year {
        if YEAR_KEYS.iter().all(|k| open(k)) {
            new.push(("start_date", year));
        }
    }

    let details = [
        (
            WINDOW_SURROUND,
            &record.window_surround,
            ["none", "frames", "shutters"],
        ),
        (BALCONIES, &record.balconies, ["none", "some", "all"]),
    ];
    for (key, word, words) in details {
        let word = word.as_deref().map(|w| w.trim().to_ascii_lowercase());
        if let Some(word) = word.filter(|w| words.contains(&w.as_str()) && open(key)) {
            new.push((key, word));
        }
    }

    // Written after the parser's filter ran, so a value it calls absurd is left out here.
    new.retain(|(k, v)| !is_absurd_measure(k, v) && stage.takes(k, record.eave().is_some()));
    let keys = new.iter().map(|(k, _)| *k).collect();
    for (k, v) in new {
        tags.insert(k.to_string(), v);
    }
    keys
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
        write(&record(json), &mut tags, Around::default(), Stage::All);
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
    fn a_storey_count_the_parser_calls_absurd_is_not_written() {
        let building = [("building", "yes")];
        let absurd = written(
            &building,
            r#"{"levels": 600000000, "roof_levels": 4000000000}"#,
        );
        assert_eq!(get(&absurd, "building:levels"), None);
        assert_eq!(get(&absurd, "roof:levels"), None);
        let most = written(&building, r#"{"levels": 1000, "roof_levels": 1000}"#);
        assert_eq!(get(&most, "building:levels"), Some("1000"));
        assert_eq!(get(&most, "roof:levels"), Some("1000"));
    }

    #[test]
    fn shop_true_and_false() {
        let yes = r#"{"shop": true}"#;
        let no = r#"{"shop": false}"#;
        assert_eq!(
            get(&written(&[("building", "yes")], yes), "shop"),
            Some("yes")
        );
        let none = written(&[("building", "yes")], no);
        assert_eq!(
            (get(&none, "shop"), get(&none, NO_SHOP)),
            (None, Some("yes"))
        );
        // The map's shop wins either way.
        let mapped_no = [("building", "yes"), ("shop", "no")];
        assert_eq!(get(&written(&mapped_no, yes), "shop"), Some("no"));
        let bakery = [("building", "yes"), ("shop", "bakery")];
        assert_eq!(get(&written(&bakery, no), "shop"), Some("bakery"));
        let cafe = [("building", "yes"), ("amenity", "cafe")];
        assert_eq!(get(&written(&cafe, no), "shop"), None);
        assert_eq!(get(&written(&cafe, yes), "shop"), None);
        assert_eq!(get(&written(&cafe, no), NO_SHOP), None);
        // A mapped use keeps its rooms.
        let office = [("building", "yes"), ("office", "government")];
        assert_eq!(get(&written(&office, yes), "shop"), None);
        let mut tags = tag_map(&[("building", "yes")]);
        let inside = Around {
            street_shop: true,
            ..Around::default()
        };
        write(&record(no), &mut tags, inside, Stage::All);
        assert_eq!(
            (get(&tags, "shop"), get(&tags, NO_SHOP)),
            (None, None),
            "a shop node inside keeps its shopfront"
        );
    }

    #[test]
    fn the_building_type_keeps_its_use_and_its_shopfront() {
        let yes = r#"{"shop": true}"#;
        let no = r#"{"shop": false}"#;
        for kind in [
            "school",
            "hospital",
            "museum",
            "church",
            "train_station",
            "warehouse",
        ] {
            assert_eq!(
                get(&written(&[("building", kind)], yes), "shop"),
                None,
                "{kind}"
            );
        }
        for kind in ["apartments", "office", "hotel", "roof"] {
            let tags = written(&[("building", kind)], yes);
            assert_eq!(get(&tags, "shop"), Some("yes"), "{kind}");
        }
        for kind in ["retail", "supermarket", "kiosk", "Shop"] {
            assert_eq!(
                get(&written(&[("building", kind)], no), NO_SHOP),
                None,
                "{kind}"
            );
        }
        let flats = written(&[("building", "apartments")], no);
        assert_eq!(get(&flats, NO_SHOP), Some("yes"));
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
    fn years_the_generator_cannot_read_are_not_written() {
        let plain = [("building", "yes")];
        for rec in [
            r#"{"year": 850}"#,
            r#"{"year": -50}"#,
            r#"{"year": 12345}"#,
            r#"{"decade": 950}"#,
        ] {
            assert_eq!(get(&written(&plain, rec), "start_date"), None, "{rec}");
        }
        let tags = written(&plain, r#"{"year": 12, "decade": 1890}"#);
        assert_eq!(get(&tags, "start_date"), Some("1890s"));
    }

    #[test]
    fn a_wall_mapped_under_any_of_the_generators_keys_stays() {
        let tags = written(
            &[
                ("building", "yes"),
                ("building:facade:colour", "sandybrown"),
            ],
            r#"{"wall":{"rgb":"grey"}}"#,
        );
        assert_eq!(get(&tags, "building:colour"), None);
        let rec = r#"{"wall": {"cls": "concrete"}}"#;
        for key in WALL_MATERIAL_KEYS
            .iter()
            .chain(&["building:cladding", "material"])
        {
            let tags = written(&[("building", "yes"), (key, "brick")], rec);
            let written = get(&tags, "building:material").filter(|_| *key != "building:material");
            assert_eq!(written, None, "{key}");
        }
    }

    #[test]
    fn the_smallest_building_around_the_anchor_takes_the_record() {
        // A shed mapped inside a hall's outline, then two outlines of one size.
        let yes = [("building", "yes")];
        let mut elements = vec![
            ProcessedElement::Way(rect_way(1, 0, 0, 40, 40, &yes)),
            ProcessedElement::Way(rect_way(2, 10, 10, 19, 19, &yes)),
            ProcessedElement::Way(rect_way(3, 60, 0, 69, 9, &yes)),
            ProcessedElement::Way(rect_way(4, 60, 0, 69, 9, &yes)),
        ];
        let v = values(&[
            (r#"{"levels": 2}"#, (15.0, 15.0)),
            (r#"{"levels": 3}"#, (64.0, 4.0)),
        ]);
        v.apply_quietly(&mut elements, &world(), 1.0);
        let levels = |i: usize| get(elements[i].tags(), "building:levels");
        assert_eq!(
            [levels(0), levels(1), levels(2), levels(3)],
            [None, Some("2"), Some("3"), None]
        );
    }

    #[test]
    fn a_corner_far_off_does_not_span_the_grid() {
        let far = 2_000_000_000;
        let mut elements = vec![ProcessedElement::Way(rect_way(
            1,
            0,
            0,
            far,
            far,
            &[("building", "yes")],
        ))];
        let v = values(&[(r#"{"levels": 2}"#, (5.0, 5.0))]);
        assert_eq!(v.apply_quietly(&mut elements, &world(), 1.0).by_position, 1);
    }

    #[test]
    fn the_marker_lists_what_a_record_wrote() {
        let mut elements = vec![
            ProcessedElement::Way(rect_way(
                1,
                0,
                0,
                9,
                9,
                &[("building", "yes"), ("building:levels", "2")],
            )),
            ProcessedElement::Way(rect_way(
                2,
                20,
                0,
                29,
                9,
                &[("building", "yes"), ("shop", "no")],
            )),
        ];
        let v = values(&[
            (r#"{"levels": 3, "shop": true}"#, (4.0, 4.0)),
            (r#"{"shop": true}"#, (25.0, 4.0)),
        ]);
        v.apply_quietly(&mut elements, &world(), 1.0);
        assert_eq!(get(elements[0].tags(), MARKER), Some("shop"));
        assert_eq!(get(elements[1].tags(), MARKER), None);
    }

    #[test]
    fn window_surround_and_balconies_take_known_words_where_open() {
        let rec = r#"{"window_surround": " Shutters ", "balconies": "all"}"#;
        let tags = written(&[("building", "yes")], rec);
        assert_eq!(get(&tags, WINDOW_SURROUND), Some("shutters"));
        assert_eq!(get(&tags, BALCONIES), Some("all"));
        for (surround, balconies) in [("none", "none"), ("frames", "some")] {
            let rec = format!(r#"{{"window_surround": "{surround}", "balconies": "{balconies}"}}"#);
            let tags = written(&[("building", "yes")], &rec);
            assert_eq!(get(&tags, WINDOW_SURROUND), Some(surround));
            assert_eq!(get(&tags, BALCONIES), Some(balconies));
        }
        let unknown = r#"{"window_surround": "blinds", "balconies": "many"}"#;
        let tags = written(&[("building", "yes")], unknown);
        assert_eq!(
            (get(&tags, WINDOW_SURROUND), get(&tags, BALCONIES)),
            (None, None)
        );
        let mapped = [
            ("building", "yes"),
            (WINDOW_SURROUND, "frames"),
            (BALCONIES, "none"),
        ];
        let tags = written(&mapped, rec);
        assert_eq!(get(&tags, WINDOW_SURROUND), Some("frames"));
        assert_eq!(get(&tags, BALCONIES), Some("none"));
    }

    #[test]
    fn window_surround_and_balconies_wait_for_the_parsed_building() {
        let rec = record(r#"{"window_surround": "frames", "balconies": "some"}"#);
        let mut tags = tag_map(&[("building", "yes")]);
        assert!(write(&rec, &mut tags, Around::default(), Stage::Map).is_empty());
        assert_eq!(
            write(&rec, &mut tags, Around::default(), Stage::Measured),
            vec![WINDOW_SURROUND, BALCONIES]
        );
        let mut elements = vec![ProcessedElement::Way(rect_way(
            1,
            0,
            0,
            9,
            9,
            &[("building", "yes")],
        ))];
        let v = values(&[(
            r#"{"levels": 2, "window_surround": "none", "balconies": "all"}"#,
            (4.0, 4.0),
        )]);
        assert_eq!(v.apply_quietly(&mut elements, &world(), 1.0).written, 3);
        let tags = elements[0].tags();
        assert_eq!(
            get(tags, MARKER),
            Some("building:levels,arnis:window_surround,arnis:balconies")
        );
        assert_eq!(get(tags, WINDOW_SURROUND), Some("none"));
        assert_eq!(get(tags, BALCONIES), Some("all"));
    }

    #[test]
    fn parts_take_the_values_of_their_building_as_mapped_tags() {
        let node = |id: u64, lat: f64, lon: f64| OsmElement {
            r#type: "node".into(),
            id,
            lat: Some(lat),
            lon: Some(lon),
            nodes: None,
            tags: None,
            members: Vec::new(),
        };
        let way = |id: u64, refs: &[u64], tags: &[(&str, &str)]| OsmElement {
            r#type: "way".into(),
            id,
            lat: None,
            lon: None,
            nodes: Some(refs.to_vec()),
            tags: Some(tag_map(tags)),
            members: Vec::new(),
        };
        let (a, b, c) = (0.0040, 0.0041, 0.0042);
        let mut data = OsmData::from_elements(vec![
            node(1, a, a),
            node(2, a, b),
            node(3, a, c),
            node(4, c, c),
            node(5, c, b),
            node(6, c, a),
            way(10, &[1, 3, 4, 6, 1], &[("building", "yes")]),
            way(11, &[1, 2, 5, 6, 1], &[("building:part", "yes")]),
            way(
                12,
                &[2, 3, 4, 5, 2],
                &[("building:part", "yes"), ("building:colour", "red")],
            ),
        ]);
        let spec = ProjectionSpec::local(1.0);
        let bbox = LLBBox::new(0.0, 0.0, 0.01, 0.01).unwrap();
        let (transformer, xzbbox) = spec.transformer(&bbox).unwrap();
        let rec = record(
            r##"{"osm": "way/10", "anchor": [0.00405, 0.00405], "building": "retail",
                 "levels": 2, "wall": {"cls": "plaster", "rgb": "#f0e0d0"}, "balconies": "all"}"##,
        );
        let mut v = BuildingValues::place(vec![rec], |lat, lon| {
            LLPoint::new(lat, lon)
                .ok()
                .map(|p| transformer.transform_point_f64(p))
        });
        v.projection = Some((transformer, xzbbox.clone(), 1.0));
        v.apply_to_map(&mut data);
        let (mut parsed, ..) = crate::osm_parser::parse_osm_data(data, bbox, false, &spec);
        let tags = |parsed: &[ProcessedElement], id| {
            parsed
                .iter()
                .find(|e| matches!(e, ProcessedElement::Way(w) if w.id == id))
                .map(|e| e.tags().clone())
                .unwrap()
        };
        let plain = tags(&parsed, 11);
        assert_eq!(get(&plain, "building:part"), Some("retail"));
        assert_eq!(get(&plain, BALCONIES), None);
        assert_eq!(get(&plain, "building:material"), Some("plaster"));
        assert_eq!(get(&plain, "building:colour"), Some("#f0e0d0"));
        let red = tags(&parsed, 12);
        assert_eq!(get(&red, "building:colour"), Some("red"));
        // Storeys and facade details wait for the laser and Overture, after parsing.
        assert_eq!(get(&tags(&parsed, 10), "building:levels"), None);
        assert_eq!(get(&tags(&parsed, 10), BALCONIES), None);
        let applied = v.apply_quietly(&mut parsed, &xzbbox, 1.0);
        assert_eq!((applied.by_id, applied.written), (1, 5));
        let outline = tags(&parsed, 10);
        assert_eq!(get(&outline, "building:levels"), Some("2"));
        assert_eq!(get(&outline, BALCONIES), Some("all"));
        assert_eq!(
            get(&outline, MARKER),
            Some("building,building:material,building:colour,building:levels,arnis:balconies")
        );
    }

    #[test]
    fn a_record_has_mapped_tags_ignored_gives_the_eave_and_leaves_parts_out() {
        let node = |id: u64, lat: f64, lon: f64| OsmElement {
            r#type: "node".into(),
            id,
            lat: Some(lat),
            lon: Some(lon),
            nodes: None,
            tags: None,
            members: Vec::new(),
        };
        let way = |id: u64, refs: &[u64], tags: &[(&str, &str)]| OsmElement {
            r#type: "way".into(),
            id,
            lat: None,
            lon: None,
            nodes: Some(refs.to_vec()),
            tags: Some(tag_map(tags)),
            members: Vec::new(),
        };
        let (a, b, c) = (0.0040, 0.0041, 0.0042);
        let mapped = [
            ("building", "yes"),
            ("name", "Town hall"),
            ("building:levels", "2"),
            ("height", "7"),
            ("roof:shape", "gabled"),
            ("roof:height", "3"),
            ("building:colour", "white"),
        ];
        let map = || {
            OsmData::from_elements(vec![
                node(1, a, a),
                node(2, a, b),
                node(3, a, c),
                node(4, c, c),
                node(5, c, b),
                node(6, c, a),
                way(10, &[1, 3, 4, 6, 1], &mapped),
                way(11, &[1, 2, 5, 6, 1], &[("building:part", "yes")]),
                way(12, &[2, 3, 4, 5, 2], &[("building:part", "yes")]),
                way(13, &[1, 2, 5, 6, 1], &[("building", "roof")]),
                way(14, &[2, 3, 4, 5, 2], &[("building", "yes")]),
                node(7, 0.0050, 0.0050),
                node(8, 0.0050, 0.0051),
                node(9, 0.0051, 0.0051),
                way(15, &[7, 8, 9, 7], &[("building:part", "yes")]),
            ])
        };
        let spec = ProjectionSpec::local(1.0);
        let bbox = LLBBox::new(0.0, 0.0, 0.01, 0.01).unwrap();
        let values = |json: &str| {
            let (transformer, xzbbox) = spec.transformer(&bbox).unwrap();
            let mut v = BuildingValues::place(vec![record(json)], |lat, lon| {
                LLPoint::new(lat, lon)
                    .ok()
                    .map(|p| transformer.transform_point_f64(p))
            });
            v.projection = Some((transformer, xzbbox, 1.0));
            v
        };
        let tags = |data: &OsmData, id: u64| {
            let element = data.elements().iter().find(|e| e.id == id).unwrap();
            element.tags.clone().unwrap_or_default()
        };
        let at = r#""osm": "way/10", "anchor": [0.00405, 0.00405]"#;

        // Without the new fields the map keeps what it says, as before.
        let mut data = map();
        let plain = format!(r#"{{{at}, "levels": 4, "roof": {{"shape": "mansard"}}}}"#);
        values(&plain).apply_to_map(&mut data);
        assert_eq!(tags(&data, 10), tag_map(&mapped));
        assert!(tags(&data, 11).contains_key("building:part"));

        // The eave alone goes only where no height is mapped.
        let mut data = map();
        values(&format!(r#"{{{at}, "levels": 4, "eave_m": 13.4}}"#)).apply_to_map(&mut data);
        assert_eq!(tags(&data, 10), tag_map(&mapped));

        // What the record has ignored is gone, and its eave and storeys stand in the map.
        let mut data = map();
        let knows = format!(
            r#"{{{at}, "levels": 4, "eave_m": 13.4, "roof": {{"shape": "mansard"}},
            "ignore": ["building:levels", "height", "roof:shape", "name", "building"],
            "leave_out": ["way/11", "way/13", "way/14", "way/15", "way/99", "node/1", "nonsense"]}}"#
        );
        let mut v = values(&knows);
        v.apply_to_map(&mut data);
        let outline = tags(&data, 10);
        assert_eq!(get(&outline, "building:levels"), Some("4"));
        // The mapped roof's three metres come off a height in the generator, so they go on.
        assert_eq!(get(&outline, "height"), Some("16.4"));
        assert_eq!(get(&outline, "roof:shape"), None, "waits for the laser");
        assert_eq!(
            get(&outline, "name"),
            Some("Town hall"),
            "not a tag to ignore"
        );
        assert_eq!(get(&outline, "building"), Some("yes"));
        assert_eq!(get(&outline, "building:colour"), Some("white"));
        // The part and the roof it names are off the map; the house and the other part stay.
        assert!(tags(&data, 11).is_empty() && tags(&data, 13).is_empty());
        assert!(tags(&data, 12).contains_key("building:part"));
        assert_eq!(get(&tags(&data, 14), "building"), Some("yes"));
        // A part of some other building keeps its tags, unless the record's entry replaces it.
        assert!(tags(&data, 15).contains_key("building:part"));
        let mut data = map();
        let mut of_entry = values(&knows);
        of_entry.records[0].0.replaces = vec![("way", 10), ("way", 15)];
        of_entry.apply_to_map(&mut data);
        assert!(tags(&data, 15).is_empty() && tags(&data, 11).is_empty());
        let (_, xzbbox) = spec.transformer(&bbox).unwrap();
        let (mut parsed, ..) = crate::osm_parser::parse_osm_data(data, bbox, false, &spec);
        v.apply_quietly(&mut parsed, &xzbbox, 1.0);
        let built = parsed
            .iter()
            .find(|e| matches!(e, ProcessedElement::Way(w) if w.id == 10))
            .unwrap();
        assert_eq!(get(built.tags(), "roof:shape"), Some("mansard"));
        assert_eq!(get(built.tags(), "building:levels"), Some("4"));
        let left_out = parsed.iter().filter(|e| e.id() == 11 || e.id() == 13);
        assert!(left_out
            .flat_map(|e| e.tags().keys())
            .all(|k| !k.starts_with("building")));

        // Under a flat roof, or with the roof's height ignored too, the eave is the height.
        for ignore in [
            r#"["height", "roof:shape"]"#,
            r#"["height", "roof:height"]"#,
        ] {
            let mut data = map();
            let flat = format!(
                r#"{{{at}, "eave_m": 13.44, "roof": {{"shape": "flat"}}, "ignore": {ignore}}}"#
            );
            values(&flat).apply_to_map(&mut data);
            assert_eq!(get(&tags(&data, 10), "height"), Some("13.4"), "{ignore}");
        }
        // An eave that is no building's is not written.
        for eave in ["0.5", "5000", "-3"] {
            let mut data = map();
            let odd = format!(r#"{{{at}, "eave_m": {eave}, "ignore": ["height"]}}"#);
            values(&odd).apply_to_map(&mut data);
            assert_eq!(get(&tags(&data, 10), "height"), None, "{eave}");
        }
    }

    #[test]
    fn a_part_with_a_wall_of_its_own_keeps_it() {
        let node = |id: u64, lat: f64, lon: f64| OsmElement {
            r#type: "node".into(),
            id,
            lat: Some(lat),
            lon: Some(lon),
            nodes: None,
            tags: None,
            members: Vec::new(),
        };
        let way = |id: u64, refs: &[u64], tags: &[(&str, &str)]| OsmElement {
            r#type: "way".into(),
            id,
            lat: None,
            lon: None,
            nodes: Some(refs.to_vec()),
            tags: Some(tag_map(tags)),
            members: Vec::new(),
        };
        let (a, b, c, d) = (0.0040, 0.0041, 0.0042, 0.0050);
        let mut data = OsmData::from_elements(vec![
            node(1, a, a),
            node(2, a, b),
            node(3, a, c),
            node(4, c, c),
            node(5, c, b),
            node(6, c, a),
            node(7, d, a),
            node(8, d, c),
            way(10, &[1, 3, 4, 6, 1], &[("building", "yes")]),
            way(11, &[1, 2, 5, 6, 1], &[("building:part", "yes")]),
            way(
                12,
                &[2, 3, 4, 5, 2],
                &[("building:part", "yes"), ("building:walls", "brick")],
            ),
            way(20, &[6, 4, 8, 7, 6], &[("building", "yes")]),
        ]);
        let spec = ProjectionSpec::local(1.0);
        let bbox = LLBBox::new(0.0, 0.0, 0.01, 0.01).unwrap();
        let (transformer, xzbbox) = spec.transformer(&bbox).unwrap();
        let wall = r##""wall": {"cls": "concrete", "rgb": "#f0e0d0"}"##;
        let recs = vec![
            record(&format!(
                r#"{{"osm": "way/10", "anchor": [0.00405, 0.00405], {wall}}}"#
            )),
            record(&format!(
                r#"{{"osm": "way/20", "anchor": [0.0046, 0.0041], {wall}}}"#
            )),
        ];
        let mut v = BuildingValues::place(recs, |lat, lon| {
            LLPoint::new(lat, lon)
                .ok()
                .map(|p| transformer.transform_point_f64(p))
        });
        v.projection = Some((transformer, xzbbox, 1.0));
        v.apply_to_map(&mut data);
        let (parsed, ..) = crate::osm_parser::parse_osm_data(data, bbox, false, &spec);
        let tags = |id| {
            parsed
                .iter()
                .find(|e| matches!(e, ProcessedElement::Way(w) if w.id == id))
                .map(|e| e.tags().clone())
                .unwrap()
        };
        for id in [10, 11, 12] {
            let t = tags(id);
            assert_eq!(get(&t, "building:material"), None, "way {id}");
            assert_eq!(get(&t, "building:colour"), None, "way {id}");
        }
        assert_eq!(get(&tags(12), "building:walls"), Some("brick"));
        // The building beside it has no such part.
        assert_eq!(get(&tags(20), "building:material"), Some("concrete"));
    }

    #[test]
    fn a_way_listed_twice_is_one_building_and_a_relation_with_parts_gives_way_to_its_outline() {
        let node = |id: u64, lat: f64, lon: f64| OsmElement {
            r#type: "node".into(),
            id,
            lat: Some(lat),
            lon: Some(lon),
            nodes: None,
            tags: None,
            members: Vec::new(),
        };
        let way = |id: u64, tags: &[(&str, &str)]| OsmElement {
            r#type: "way".into(),
            id,
            lat: None,
            lon: None,
            nodes: Some(vec![1, 2, 3, 4, 1]),
            tags: Some(tag_map(tags)),
            members: Vec::new(),
        };
        let member = |id: u64, role: &str| crate::osm_parser::OsmMember {
            r#type: "way".into(),
            r#ref: id,
            role: role.into(),
        };
        let (a, c) = (0.0040, 0.0042);
        let mut relation = way(20, &[("type", "building"), ("building", "yes")]);
        relation.r#type = "relation".into();
        relation.nodes = None;
        relation.members = vec![member(10, "outline"), member(11, "part")];
        // The map query prints the outline once as wanted and again as the relation's member.
        let mut data = OsmData::from_elements(vec![
            node(1, a, a),
            node(2, a, c),
            node(3, c, c),
            node(4, c, a),
            way(10, &[("building", "yes")]),
            relation,
            way(10, &[("building", "yes")]),
            way(11, &[("building:part", "yes")]),
        ]);
        let spec = ProjectionSpec::local(1.0);
        let bbox = LLBBox::new(0.0, 0.0, 0.01, 0.01).unwrap();
        let (transformer, xzbbox) = spec.transformer(&bbox).unwrap();
        let records = vec![
            record(r#"{"osm": "relation/20", "anchor": [0.0041, 0.0041], "building": "house"}"#),
            record(r#"{"anchor": [0.0041, 0.0041], "wall": {"cls": "brick"}, "year": 1890}"#),
        ];
        let mut v = BuildingValues::place(records, |lat, lon| {
            LLPoint::new(lat, lon)
                .ok()
                .map(|p| transformer.transform_point_f64(p))
        });
        v.projection = Some((transformer, xzbbox, 1.0));
        v.apply_to_map(&mut data);
        let first = v.in_map[0].as_ref().expect("the first record matches");
        assert_eq!((first.key, first.by_id), ((Kind::Way, 10), false));
        assert!(v.in_map[1].is_none(), "one record per building");
        let copies: Vec<_> = data
            .elements()
            .iter()
            .filter(|e| e.r#type == "way" && e.id == 10)
            .map(|e| e.tags.clone().unwrap())
            .collect();
        assert_eq!(copies.len(), 2);
        for tags in &copies {
            assert_eq!(get(tags, "building"), Some("house"));
            assert_eq!(get(tags, "building:material"), None);
            assert_eq!(get(tags, "start_date"), None);
        }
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
            tags: tag_map(&[("amenity", "cafe")]).into(),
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
        assert_eq!(get(elements[0].tags(), NO_SHOP), None);
        assert_eq!(get(elements[1].tags(), NO_SHOP), Some("yes"));
        assert_eq!(get(elements[1].tags(), "shop"), None);
        // Upstairs it is not a shopfront.
        cafe.tags.insert("level".into(), "2".into());
        let mut elements = vec![
            ProcessedElement::Way(rect_way(1, 0, 0, 9, 9, &[("building", "yes")])),
            ProcessedElement::Node(cafe),
        ];
        values(&[(r#"{"shop": false}"#, (5.0, 5.0))]).apply_quietly(&mut elements, &world(), 1.0);
        assert_eq!(get(elements[0].tags(), NO_SHOP), Some("yes"));
    }

    #[test]
    fn a_shop_mapped_as_an_area_inside_keeps_shop_no_off() {
        let bakery = [("shop", "bakery")];
        let mut elements = vec![
            ProcessedElement::Way(rect_way(1, 0, 0, 9, 9, &[("building", "yes")])),
            ProcessedElement::Way(rect_way(2, 20, 0, 29, 9, &[("building", "yes")])),
            ProcessedElement::Way(rect_way(3, 2, 2, 5, 5, &bakery)),
            // As large as its building, it is the building mapped twice, not a unit inside.
            ProcessedElement::Way(rect_way(4, 20, 0, 29, 9, &bakery)),
        ];
        let v = values(&[
            (r#"{"shop": false}"#, (5.0, 5.0)),
            (r#"{"shop": false}"#, (25.0, 5.0)),
        ]);
        v.apply_quietly(&mut elements, &world(), 1.0);
        assert_eq!(get(elements[0].tags(), NO_SHOP), None);
        assert_eq!(get(elements[1].tags(), NO_SHOP), Some("yes"));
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
        assert!(load(Some(missing), Vec::new(), &spec, &bbox).is_none());
        assert!(load(None, Vec::new(), &spec, &bbox).is_none());
    }

    /// A record as a building entry `id` gives it.
    fn listed(json: &str, id: &str, xz: (f64, f64)) -> Record {
        Record {
            entry: Some(id.to_string()),
            anchor: Some([xz.1, xz.0]),
            ..record(json)
        }
    }

    #[test]
    fn an_entrys_values_go_as_a_files_do_and_a_files_record_wins() {
        let yes = [("building", "yes")];
        let houses = || {
            vec![
                ProcessedElement::Way(rect_way(1, 10, 10, 20, 20, &yes)),
                ProcessedElement::Way(rect_way(2, 30, 10, 40, 20, &yes)),
            ]
        };
        let of_entry = r#"{"osm": "way/1", "levels": 5, "roof": {"shape": "mansard"},
            "balconies": "many"}"#;
        let place = |records: Vec<Record>| BuildingValues::place(records, |la, lo| Some((lo, la)));
        // Alone, the entry's record writes what a file's would, and says whose it is.
        let mut elements = houses();
        let alone = place(vec![listed(of_entry, "Q1", (15.0, 15.0))]);
        let applied = alone.apply_quietly(&mut elements, &world(), 1.0);
        let tags = elements[0].tags();
        assert_eq!(get(tags, "building:levels"), Some("5"));
        assert_eq!(get(tags, "roof:shape"), Some("mansard"));
        assert_eq!(get(tags, ENTRY), Some("Q1"));
        assert_eq!(
            get(tags, BALCONIES),
            None,
            "a word this build does not know"
        );
        assert_eq!(applied, Applied::default(), "a file's line counts no entry");
        let mut same = houses();
        let mut file = record(of_entry);
        file.anchor = Some([15.0, 15.0]);
        place(vec![file]).apply_quietly(&mut same, &world(), 1.0);
        let mut of_file = same[0].tags().clone();
        of_file.insert(ENTRY.to_string(), "Q1".to_string());
        assert_eq!(&of_file, tags);

        // A file's record for the same building, by id or by position, takes it: the entry's
        // goes nowhere, not even to the building beside it.
        for of_file in [r#"{"osm": "way/1", "levels": 2}"#, r#"{"levels": 2}"#] {
            let mut file = record(of_file);
            file.anchor = Some([15.0, 15.0]);
            let both = place(vec![listed(of_entry, "Q1", (15.0, 15.0)), file]);
            let mut elements = houses();
            let applied = both.apply_quietly(&mut elements, &world(), 1.0);
            let tags = elements[0].tags();
            assert_eq!(get(tags, "building:levels"), Some("2"), "{of_file}");
            assert_eq!(get(tags, "roof:shape"), None, "{of_file}");
            assert_eq!(get(tags, ENTRY), None, "{of_file}");
            assert_eq!(get(elements[1].tags(), MARKER), None, "{of_file}");
            assert_eq!(applied.by_id + applied.by_position, 1);
            assert_eq!(applied.unmatched, 0, "the entry's record is not the file's");
        }

        // An entry's record whose building is not in the area is left: it never goes by position.
        let gone = r#"{"osm": "way/9", "levels": 5}"#;
        let mut elements = houses();
        place(vec![listed(gone, "Q1", (15.0, 15.0))]).apply_quietly(&mut elements, &world(), 1.0);
        assert!(elements.iter().all(|e| get(e.tags(), MARKER).is_none()));
        assert!(elements.iter().all(|e| get(e.tags(), ENTRY).is_none()));
        // It goes to the building it names wherever its anchor lies: in a neighbour, or in none.
        for at in [(35.0, 15.0), (150.0, 150.0)] {
            let mut elements = houses();
            place(vec![listed(of_entry, "Q1", at)]).apply_quietly(&mut elements, &world(), 1.0);
            assert_eq!(get(elements[0].tags(), ENTRY), Some("Q1"), "{at:?}");
            assert_eq!(get(elements[1].tags(), MARKER), None, "{at:?}");
        }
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
        let v = load(Some(&path), Vec::new(), &spec, &bbox).unwrap();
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
