use crate::clipping::{clip_way_to_bbox, clip_way_to_bbox_owned, mark_cut_ends};
use crate::coordinate_system::cartesian::{XZBBox, XZPoint};
use crate::coordinate_system::geographic::{LLBBox, LLPoint};
use crate::element_processing::skylights;
use crate::mapillary::geometry::parse_length_m;
use crate::progress::emit_gui_progress_update;
use crate::world_editor::common::CoordHasher;
use colored::Colorize;
use serde::{Deserialize, Serialize};
use std::borrow::Borrow;
use std::collections::{HashMap, HashSet};
use std::hash::BuildHasherDefault;
use std::sync::Arc;

/// Keyed by an OSM id.
pub(crate) type IdMap<V> = HashMap<u64, V, BuildHasherDefault<CoordHasher>>;
pub(crate) type IdSet = HashSet<u64, BuildHasherDefault<CoordHasher>>;

// Tags Arnis never reads. Filtered at parse time to save memory.
const IGNORED_TAGS: &[&str] = &[
    "created_by",
    "note",
    "fixme",
    "FIXME",
    "todo",
    "TODO",
    "wikimedia_commons",
    "import_uuid",
    "import",
    "old_name",
    "loc_name",
    "official_name",
    "alt_name",
    "operator",
    "phone",
    "fax",
    "email",
    "url",
    "website",
    "opening_hours",
    "description",
    "attribution",
    "start_date",
    "check_date",
    "survey:date",
    "ref:bag",
    "ref:bygningsnr",
];

// Tag-key prefixes Arnis never reads (localized names, addresses, regional import refs).
const IGNORED_PREFIXES: &[&str] = &[
    // Arnis keeps its own working tags in this namespace.
    "arnis:",
    "addr:",
    "source",
    "name:",
    "alt_name:",
    "contact:",
    "is_in:",
    "operator:",
    "tiger:",
    "NHD:",
    "lacounty:",
    "nysgissam:",
    "ref:ruian:",
    "building:ruian:",
    "osak:",
    "gnis:",
    "yh:",
    "check_date:",
];

/// The prefix of a Flemish GRB building (`Gbg/`) or annex (`Gba/`) in a
/// `source:geometry:ref`: an outline surveyed at its walls.
pub(crate) fn grb_prefix(value: &str) -> Option<&'static str> {
    ["Gbg/", "Gba/"]
        .into_iter()
        .find(|p| value.trim_start().starts_with(p))
}

/// A measure beyond anything built reads as unmapped, so nothing downstream computes with it.
pub(crate) fn is_absurd_measure(key: &str, value: &str) -> bool {
    let limit = match key {
        "height" | "min_height" | "roof:height" | "est_height" | "building:height" => 10_000.0,
        "building:levels"
        | "roof:levels"
        | "building:min_level"
        | "building:levels:underground"
        | "levels"
        | "level" => 1_000.0,
        "layer" | "lanes" | "lanes:forward" | "lanes:backward" | "lanes:both_ways" | "tracks" => {
            100.0
        }
        _ => return false,
    };
    let value = value.trim();
    // "inf m" has no digits to find once its unit is cut off.
    let named = value.trim_start_matches(['+', '-']).get(..3);
    if named.is_some_and(|n| n.eq_ignore_ascii_case("inf") || n.eq_ignore_ascii_case("nan")) {
        return true;
    }
    let unitless = value.trim_end_matches(|c: char| c.is_alphabetic() || c.is_whitespace());
    value
        .parse::<f64>()
        .or_else(|_| unitless.parse())
        .is_ok_and(|n| n.abs() > limit)
}

fn filter_tags(mut tags: HashMap<String, String>) -> HashMap<String, String> {
    // start_date is otherwise filtered, but on buildings the construction year picks the facade style.
    let keep_start_date = tags.contains_key("building") || tags.contains_key("building:part");
    // Road and town signs letter the English name where their fonts lack the local script.
    let keep_english = tags.contains_key("highway")
        || tags.contains_key("place")
        || crate::element_processing::town_signs::is_town_limit(&tags);
    tags.retain(|k, v| {
        if is_absurd_measure(k, v) {
            return false;
        }
        if k == "start_date" {
            return keep_start_date;
        }
        if k == "name:en" {
            return keep_english;
        }
        // A building's outline source tells a surveyed wall line (a cadastre,
        // the Dutch BAG) from a roof traced from the air.
        if keep_start_date
            && matches!(
                k.as_str(),
                "source" | "source:geometry" | "source:outline" | "ref:bag"
            )
        {
            return true;
        }
        // So does a Czech RUIAN or Norwegian cadastre building number, of
        // which only the key is read.
        if keep_start_date && matches!(k.as_str(), "ref:ruian:building" | "ref:bygningsnr") {
            v.clear();
            return true;
        }
        // And a Flemish GRB survey object (`Gbg/`, `Gba/`), of which only
        // that prefix is read.
        if keep_start_date && k == "source:geometry:ref" {
            return match grb_prefix(v) {
                Some(prefix) => {
                    *v = prefix.to_string();
                    true
                }
                None => false,
            };
        }
        // The house number feeds the door plate; the rest of addr:* stays out.
        if k == "addr:housenumber" {
            return true;
        }
        // Discoveries only ask whether an article exists.
        if k == "wikipedia" {
            v.clear();
            return true;
        }
        !IGNORED_TAGS.contains(&k.as_str()) && !IGNORED_PREFIXES.iter().any(|p| k.starts_with(p))
    });
    // Proposed and razed roads don't exist, and neither do their bridges or tunnels.
    if matches!(
        tags.get("highway").map(String::as_str),
        Some("proposed" | "razed")
    ) {
        tags.remove("highway");
        if !tags.contains_key("railway") {
            for key in ["bridge", "tunnel", "layer"] {
                tags.remove(key);
            }
        }
    }
    if tags
        .get("natural")
        .is_some_and(|natural| is_landform(natural))
    {
        tags.remove("natural");
    }
    settle_building_kind(&mut tags);
    // A pool is a basin, not a lake, to everything that reads the tags.
    if crate::element_processing::swimming_pools::is_swimming_pool(&tags) {
        if tags.get("natural").is_some_and(|n| n == "water") {
            tags.remove("natural");
        }
        tags.remove("water");
    }
    // The element keeps this table to the end, so it takes no more room than it needs.
    tags.shrink_to_fit();
    tags
}

/// `building` values that say no building stands there, now or yet.
const NO_BUILDING: [&str; 9] = [
    "no",
    "proposed",
    "planned",
    "demolished",
    "razed",
    "removed",
    "dismantled",
    "destroyed",
    "vacant_lot",
];

/// Set on what is mapped as a building that is gone, so Overture's copy of it is not built.
pub(crate) const BUILDING_GONE_TAG: &str = "arnis:building_gone";

/// Set on a plain `yes` typed by its use, whose size and look stay an untyped building's.
pub(crate) const KIND_FROM_USE_TAG: &str = "arnis:kind_from_use";

/// The first type of a `building` value, None where it says nothing stands there.
fn settled_kind(value: &str) -> Option<&str> {
    let first = value
        .split(';')
        .map(str::trim)
        .find(|v| !v.is_empty())
        .unwrap_or_default();
    (!NO_BUILDING.iter().any(|n| first.eq_ignore_ascii_case(n))).then_some(first)
}

/// `building` values, and prefixes of the key, of a building that stood there.
const GONE: [&str; 5] = ["demolished", "razed", "removed", "destroyed", "dismantled"];

/// Whether a `building` value, by its first type, is of a building that is gone.
fn is_gone(value: &str) -> bool {
    let first = value.split(';').map(str::trim).find(|v| !v.is_empty());
    first.is_some_and(|v| GONE.iter().any(|g| v.eq_ignore_ascii_case(g)))
}

/// Drops a building that is mapped as not there and takes the first of several types.
fn settle_building_kind(tags: &mut HashMap<String, String>) {
    for key in ["building", "building:part"] {
        let Some(value) = tags.get(key) else { continue };
        match settled_kind(value).map(str::to_string) {
            Some(kind) if kind != *value && !kind.is_empty() => {
                tags.insert(key.to_string(), kind);
            }
            Some(_) => {}
            None => {
                let gone = key == "building" && is_gone(value);
                tags.remove(key);
                if gone {
                    tags.insert(BUILDING_GONE_TAG.to_string(), "yes".to_string());
                }
            }
        }
    }
    let was = |prefix: &str| {
        tags.get(&format!("{prefix}:building"))
            .is_some_and(|v| !v.trim().eq_ignore_ascii_case("no"))
    };
    if !tags.contains_key("building") && GONE.into_iter().any(was) {
        tags.insert(BUILDING_GONE_TAG.to_string(), "yes".to_string());
    }
}

/// Types a plain `building=yes` by a use that fills it, on a footprint such a building has.
fn type_by_use(tags: &mut HashMap<String, String>, area_m2: impl FnOnce() -> f64) {
    if tags.get("building").map(String::as_str) != Some("yes") || tags.contains_key("building:part")
    {
        return;
    }
    if let Some((kind, least_m2)) = kind_from_use(tags) {
        if area_m2() >= least_m2 {
            tags.insert("building".to_string(), kind.to_string());
            tags.insert(KIND_FROM_USE_TAG.to_string(), "yes".to_string());
        }
    }
}

/// The type a whole-building use gives away, and the least square metres it is believed on.
fn kind_from_use(tags: &HashMap<String, String>) -> Option<(&'static str, f64)> {
    const USES: [(&str, &[&str], &str, f64); 15] = [
        ("tourism", &["hotel", "hostel"], "hotel", 150.0),
        ("amenity", &["school"], "school", 150.0),
        ("amenity", &["kindergarten"], "kindergarten", 80.0),
        ("amenity", &["college"], "college", 200.0),
        ("amenity", &["university"], "university", 200.0),
        ("amenity", &["hospital"], "hospital", 400.0),
        (
            "shop",
            &["supermarket", "wholesale", "doityourself", "trade"],
            "retail",
            500.0,
        ),
        ("shop", &["mall", "department_store"], "commercial", 600.0),
        (
            "leisure",
            &["sports_hall", "sports_centre", "ice_rink"],
            "sports_hall",
            300.0,
        ),
        ("building:use", &["industrial"], "industrial", 100.0),
        ("building:use", &["hotel"], "hotel", 150.0),
        ("building:use", &["education"], "school", 150.0),
        ("industrial", &["factory", "warehouse"], "industrial", 100.0),
        ("man_made", &["works"], "industrial", 100.0),
        ("power", &["substation"], "service", 0.0),
    ];
    USES.iter()
        .find(|(key, values, ..)| tags.get(*key).is_some_and(|v| values.contains(&v.as_str())))
        .map(|&(_, _, kind, least)| (kind, least))
}

/// Area of a way's ring in square blocks.
fn blocks_inside(nodes: &[ProcessedNode]) -> f64 {
    let twice: i64 = nodes
        .iter()
        .zip(nodes.iter().cycle().skip(1))
        .map(|(a, b)| i64::from(a.x) * i64::from(b.z) - i64::from(b.x) * i64::from(a.z))
        .sum();
    twice.unsigned_abs() as f64 / 2.0
}

/// The piste tags each member way of a `route=piste` relation takes where it has none.
fn piste_route_tags(relations: &[OsmElement]) -> IdMap<Vec<(String, String)>> {
    let mut out: IdMap<Vec<(String, String)>> = IdMap::default();
    for rel in relations {
        let Some(tags) = &rel.tags else { continue };
        if tags.get("type").map(String::as_str) != Some("route")
            || tags.get("route").map(String::as_str) != Some("piste")
        {
            continue;
        }
        let mut route: Vec<(String, String)> = [
            "piste:type",
            "piste:difficulty",
            "piste:grooming",
            "piste:width",
        ]
        .iter()
        .filter_map(|&k| tags.get(k).map(|v| (k.to_string(), v.clone())))
        .collect();
        for (key, fallback) in [("piste:name", "name"), ("piste:ref", "ref")] {
            if let Some(v) = tags.get(key).or_else(|| tags.get(fallback)) {
                route.push((key.to_string(), v.clone()));
            }
        }
        if !route.iter().any(|(k, _)| k == "piste:type") {
            continue;
        }
        for m in rel.members.iter().filter(|m| m.r#type == "way") {
            out.entry(m.r#ref).or_insert_with(|| route.clone());
        }
    }
    out
}

/// Natural values naming a region, like a peninsula, rather than what covers the ground.
fn is_landform(natural: &str) -> bool {
    matches!(
        natural,
        "peninsula"
            | "isthmus"
            | "cape"
            | "valley"
            | "plateau"
            | "massif"
            | "mountain_range"
            | "gorge"
            | "landform"
            | "plain"
            | "arete"
            | "couloir"
            | "coastline"
    )
}

// Raw data from OSM

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct OsmMember {
    pub r#type: String,
    pub r#ref: u64,
    pub r#role: String,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct OsmElement {
    pub r#type: String,
    pub id: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lat: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lon: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub nodes: Option<Vec<u64>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tags: Option<HashMap<String, String>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub members: Vec<OsmMember>,
}

#[derive(Debug, Deserialize, Serialize)]
pub struct OsmData {
    elements: Vec<OsmElement>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remark: Option<String>,
    #[serde(default, rename = "bounds", skip_serializing_if = "Option::is_none")]
    saved_bounds: Option<SavedBounds>,
}

/// The `bounds` layout of the OSM API's JSON.
#[derive(Debug, Clone, Copy, Deserialize, Serialize)]
struct SavedBounds {
    minlat: f64,
    minlon: f64,
    maxlat: f64,
    maxlon: f64,
}

impl OsmData {
    /// Returns true if there are no elements in the OSM data
    pub fn is_empty(&self) -> bool {
        self.elements.is_empty()
    }

    /// Dataset assembled outside the Overpass path (the tile archive), bypassing serde.
    pub fn from_elements(elements: Vec<OsmElement>) -> Self {
        OsmData {
            elements,
            remark: None,
            saved_bounds: None,
        }
    }

    pub(crate) fn elements_mut(&mut self) -> &mut [OsmElement] {
        &mut self.elements
    }

    pub fn elements(&self) -> &[OsmElement] {
        &self.elements
    }

    /// Keeps the ways and relations whose extent `meets` passes, every way of such a relation,
    /// and the nodes they use or that lie `inside`. Extents are `[min_lat, min_lng, max_lat, max_lng]`.
    pub fn retain_near(
        &mut self,
        meets: impl Fn([f64; 4]) -> bool,
        inside: impl Fn(f64, f64) -> bool,
    ) {
        let coords: IdMap<(f64, f64)> = self
            .elements
            .iter()
            .filter(|e| e.r#type == "node")
            .filter_map(|e| Some((e.id, (e.lat?, e.lon?))))
            .collect();
        let extent = |points: &mut dyn Iterator<Item = (f64, f64)>| {
            points.fold(None, |acc: Option<[f64; 4]>, (lat, lng)| {
                Some(match acc {
                    None => [lat, lng, lat, lng],
                    Some(e) => [e[0].min(lat), e[1].min(lng), e[2].max(lat), e[3].max(lng)],
                })
            })
        };
        let way_nodes: IdMap<&[u64]> = self
            .elements
            .iter()
            .filter(|e| e.r#type == "way")
            .map(|e| (e.id, e.nodes.as_deref().unwrap_or_default()))
            .collect();
        let way_extent =
            |refs: &[u64]| extent(&mut refs.iter().filter_map(|r| coords.get(r).copied()));
        let mut kept_ways: IdSet = way_nodes
            .iter()
            .filter(|(_, refs)| way_extent(refs).is_some_and(&meets))
            .map(|(&id, _)| id)
            .collect();
        let mut kept_relations: IdSet = IdSet::default();
        for e in self.elements.iter().filter(|e| e.r#type == "relation") {
            // A relation of relations is kept whole, as its parts are not looked into here.
            let nested = e.members.iter().any(|m| m.r#type == "relation");
            let points = e.members.iter().flat_map(|m| match m.r#type.as_str() {
                "way" => way_nodes.get(&m.r#ref).copied().unwrap_or_default(),
                "node" => std::slice::from_ref(&m.r#ref),
                _ => &[],
            });
            if nested
                || extent(&mut points.filter_map(|r| coords.get(r).copied())).is_some_and(&meets)
            {
                kept_relations.insert(e.id);
            }
        }
        let mut kept_nodes: IdSet = IdSet::default();
        for e in &self.elements {
            if e.r#type == "relation" && kept_relations.contains(&e.id) {
                for m in &e.members {
                    match m.r#type.as_str() {
                        "way" => {
                            kept_ways.insert(m.r#ref);
                        }
                        "node" => {
                            kept_nodes.insert(m.r#ref);
                        }
                        _ => {}
                    }
                }
            }
        }
        for id in &kept_ways {
            kept_nodes.extend(way_nodes.get(id).copied().unwrap_or_default());
        }
        self.elements.retain(|e| match e.r#type.as_str() {
            "node" => {
                kept_nodes.contains(&e.id)
                    || e.lat.zip(e.lon).is_some_and(|(lat, lng)| inside(lat, lng))
            }
            "way" => kept_ways.contains(&e.id),
            "relation" => kept_relations.contains(&e.id),
            _ => true,
        });
    }

    /// Object-free dataset, used by terrain-only runs that never query Overpass.
    pub fn empty() -> Self {
        OsmData {
            elements: Vec::new(),
            remark: None,
            saved_bounds: None,
        }
    }

    /// The requested area, which a saved copy regenerates instead of the wider node extent.
    pub fn set_saved_bounds(&mut self, bbox: &LLBBox) {
        self.saved_bounds = Some(SavedBounds {
            minlat: bbox.min().lat(),
            minlon: bbox.min().lng(),
            maxlat: bbox.max().lat(),
            maxlon: bbox.max().lng(),
        });
    }

    pub fn saved_bounds(&self) -> Option<LLBBox> {
        let b = self.saved_bounds?;
        LLBBox::new(b.minlat, b.minlon, b.maxlat, b.maxlon).ok()
    }

    /// Bounding box spanning every node with coordinates, or None when the data has no
    /// locatable nodes (or they are collinear/degenerate). Used as the fallback bbox for
    /// local `.osm` files that omit the `<bounds>` element.
    pub fn bounds(&self) -> Option<LLBBox> {
        let mut min_lat = f64::INFINITY;
        let mut min_lng = f64::INFINITY;
        let mut max_lat = f64::NEG_INFINITY;
        let mut max_lng = f64::NEG_INFINITY;
        let mut found = false;
        for element in &self.elements {
            if let (Some(lat), Some(lon)) = (element.lat, element.lon) {
                min_lat = min_lat.min(lat);
                max_lat = max_lat.max(lat);
                min_lng = min_lng.min(lon);
                max_lng = max_lng.max(lon);
                found = true;
            }
        }
        if !found {
            return None;
        }
        // LLBBox::new rejects a zero-area (min == max) box; treat that as "no usable bounds".
        LLBBox::new(min_lat, min_lng, max_lat, max_lng).ok()
    }
}

/// Parses a raw OSM XML (`.osm`) document into the same [`OsmData`] shape produced by the
/// Overpass `[out:json]` path, so the entire downstream pipeline is reused unchanged.
///
/// Returns the parsed data plus the `<bounds>` element as an [`LLBBox`] when the document
/// carries one. The caller decides bbox precedence via [`resolve_bbox`]; surfacing the
/// explicit `<bounds>` here keeps it from being silently replaced by the node-extent fallback.
pub fn parse_osm_xml(
    reader: impl std::io::BufRead,
) -> Result<(OsmData, Option<LLBBox>), Box<dyn std::error::Error>> {
    use quick_xml::events::{BytesStart, Event};
    use quick_xml::reader::Reader;

    // Single-attribute lookup, decoding XML entities in the value. Element attribute
    // counts are tiny, re-scan is cheap.
    fn attr_string(
        e: &BytesStart,
        key: &str,
    ) -> Result<Option<String>, Box<dyn std::error::Error>> {
        for attr in e.attributes() {
            let attr = attr?;
            if attr.key.into_inner() == key {
                // normalized_value resolves predefined entities (&amp; -> & etc.); Implicit1_0
                // applies XML 1.0 attribute-value normalization for OSM files.
                return Ok(Some(
                    attr.normalized_value(quick_xml::XmlVersion::Implicit1_0)?
                        .into_owned(),
                ));
            }
        }
        Ok(None)
    }
    fn attr_u64(e: &BytesStart, key: &str) -> Result<Option<u64>, Box<dyn std::error::Error>> {
        match attr_string(e, key)? {
            Some(s) => Ok(Some(s.trim().parse()?)),
            None => Ok(None),
        }
    }
    fn attr_f64(e: &BytesStart, key: &str) -> Result<Option<f64>, Box<dyn std::error::Error>> {
        match attr_string(e, key)? {
            Some(s) => Ok(Some(s.trim().parse()?)),
            None => Ok(None),
        }
    }

    // The node/way/relation currently being assembled from its child events.
    enum Building {
        Node {
            id: u64,
            lat: Option<f64>,
            lon: Option<f64>,
            tags: HashMap<String, String>,
        },
        Way {
            id: u64,
            nodes: Vec<u64>,
            tags: HashMap<String, String>,
        },
        Relation {
            id: u64,
            members: Vec<OsmMember>,
            tags: HashMap<String, String>,
        },
    }

    // Mirror Overpass JSON: an element with no tags deserializes to `None`, not an empty map.
    fn finish(b: Building) -> OsmElement {
        let opt = |t: HashMap<String, String>| if t.is_empty() { None } else { Some(t) };
        match b {
            Building::Node { id, lat, lon, tags } => OsmElement {
                r#type: "node".to_string(),
                id,
                lat,
                lon,
                nodes: None,
                tags: opt(tags),
                members: Vec::new(),
            },
            Building::Way { id, nodes, tags } => OsmElement {
                r#type: "way".to_string(),
                id,
                lat: None,
                lon: None,
                nodes: Some(nodes),
                tags: opt(tags),
                members: Vec::new(),
            },
            Building::Relation { id, members, tags } => OsmElement {
                r#type: "relation".to_string(),
                id,
                lat: None,
                lon: None,
                nodes: None,
                tags: opt(tags),
                members,
            },
        }
    }

    // Handles a start/empty tag. `is_empty` is true for self-closing tags (no child events,
    // so node/way/relation are finalized immediately rather than on a matching end tag).
    fn on_open(
        e: &BytesStart,
        is_empty: bool,
        elements: &mut Vec<OsmElement>,
        bounds: &mut Option<LLBBox>,
        building: &mut Option<Building>,
    ) -> Result<(), Box<dyn std::error::Error>> {
        match e.name().into_inner() {
            "bounds" => {
                if let (Some(minlat), Some(minlon), Some(maxlat), Some(maxlon)) = (
                    attr_f64(e, "minlat")?,
                    attr_f64(e, "minlon")?,
                    attr_f64(e, "maxlat")?,
                    attr_f64(e, "maxlon")?,
                ) {
                    // Propagate LLBBox::new's validation error
                    *bounds = Some(LLBBox::new(minlat, minlon, maxlat, maxlon)?);
                }
            }
            "node" => {
                let id = attr_u64(e, "id")?.ok_or("OSM node missing required id attribute")?;
                let node = Building::Node {
                    id,
                    lat: attr_f64(e, "lat")?,
                    lon: attr_f64(e, "lon")?,
                    tags: HashMap::new(),
                };
                if is_empty {
                    elements.push(finish(node));
                } else {
                    *building = Some(node);
                }
            }
            "way" => {
                let id = attr_u64(e, "id")?.ok_or("OSM way missing required id attribute")?;
                let way = Building::Way {
                    id,
                    nodes: Vec::new(),
                    tags: HashMap::new(),
                };
                if is_empty {
                    elements.push(finish(way));
                } else {
                    *building = Some(way);
                }
            }
            "relation" => {
                let id = attr_u64(e, "id")?.ok_or("OSM relation missing required id attribute")?;
                let relation = Building::Relation {
                    id,
                    members: Vec::new(),
                    tags: HashMap::new(),
                };
                if is_empty {
                    elements.push(finish(relation));
                } else {
                    *building = Some(relation);
                }
            }
            "tag" => {
                if let Some(b) = building.as_mut() {
                    if let (Some(k), Some(v)) = (attr_string(e, "k")?, attr_string(e, "v")?) {
                        match b {
                            Building::Node { tags, .. }
                            | Building::Way { tags, .. }
                            | Building::Relation { tags, .. } => {
                                tags.insert(k, v);
                            }
                        }
                    }
                }
            }
            "nd" => {
                if let Some(Building::Way { nodes, .. }) = building.as_mut() {
                    if let Some(node_ref) = attr_u64(e, "ref")? {
                        nodes.push(node_ref);
                    }
                }
            }
            "member" => {
                if let Some(Building::Relation { members, .. }) = building.as_mut() {
                    members.push(OsmMember {
                        r#type: attr_string(e, "type")?.unwrap_or_default(),
                        r#ref: attr_u64(e, "ref")?.unwrap_or_default(),
                        r#role: attr_string(e, "role")?.unwrap_or_default(),
                    });
                }
            }
            _ => {}
        }
        Ok(())
    }

    let mut xml = Reader::from_reader(reader);
    let mut buf: Vec<u8> = Vec::new();
    let mut elements: Vec<OsmElement> = Vec::new();
    let mut bounds: Option<LLBBox> = None;
    let mut building: Option<Building> = None;

    loop {
        match xml.read_event_into(&mut buf)? {
            Event::Eof => break,
            Event::Start(e) => on_open(&e, false, &mut elements, &mut bounds, &mut building)?,
            Event::Empty(e) => on_open(&e, true, &mut elements, &mut bounds, &mut building)?,
            Event::End(e) => {
                if matches!(e.name().into_inner(), "node" | "way" | "relation") {
                    if let Some(b) = building.take() {
                        elements.push(finish(b));
                    }
                }
            }
            _ => {}
        }
        buf.clear();
    }

    Ok((
        OsmData {
            elements,
            remark: None,
            saved_bounds: None,
        },
        bounds,
    ))
}

/// Resolves the effective bounding box with precedence: explicit `--bbox` > file `<bounds>`
/// element > node-coordinate extent. Returns None only when no source yields a usable box.
pub fn resolve_bbox(
    explicit: Option<LLBBox>,
    file_bounds: Option<LLBBox>,
    data: &OsmData,
) -> Option<LLBBox> {
    explicit.or(file_bounds).or_else(|| data.bounds())
}

struct SplitOsmData {
    pub nodes: Vec<OsmElement>,
    pub ways: Vec<OsmElement>,
    pub relations: Vec<OsmElement>,
    #[allow(dead_code)]
    pub others: Vec<OsmElement>,
}

impl SplitOsmData {
    fn total_count(&self) -> usize {
        self.nodes.len() + self.ways.len() + self.relations.len() + self.others.len()
    }
    fn from_raw_osm_data(osm_data: OsmData) -> Self {
        // Counted first: grown by doubling, the lists would hold room for twice as many.
        let count = |kind: &str| {
            osm_data
                .elements
                .iter()
                .filter(|e| e.r#type == kind)
                .count()
        };
        let mut nodes = Vec::with_capacity(count("node"));
        let mut ways = Vec::with_capacity(count("way"));
        let mut relations = Vec::with_capacity(count("relation"));
        let mut others = Vec::new();
        for mut element in osm_data.elements {
            if element.r#type != "node" {
                normalize_facade_colour(&mut element);
            }
            match element.r#type.as_str() {
                "node" => nodes.push(element),
                "way" => ways.push(element),
                "relation" => relations.push(element),
                _ => others.push(element),
            }
        }
        SplitOsmData {
            nodes,
            ways,
            relations,
            others,
        }
    }
}

// Resolve the older counterpart of building:facade:material before parts
// inherit the outline's fabric, so a part's own finish still wins.
fn normalize_facade_colour(element: &mut OsmElement) {
    let Some(tags) = &mut element.tags else {
        return;
    };
    if !tags.contains_key("building:facade:colour")
        || tags.contains_key("building:colour")
        || tags.contains_key("colour")
    {
        return;
    }
    if tags.contains_key("building")
        || tags.contains_key("building:part")
        || tags.get("type").is_some_and(|kind| kind == "building")
    {
        if let Some(colour) = tags.remove("building:facade:colour") {
            tags.insert("building:colour".to_string(), colour);
        }
    }
}

// End raw data

// Normalized data that we can use

// Most way nodes carry no tags, and a tagged node's copies in its ways share one map.
#[derive(Clone, Default)]
pub struct NodeTags(Option<Arc<HashMap<String, String>>>);

fn no_tags() -> &'static HashMap<String, String> {
    static EMPTY: std::sync::OnceLock<HashMap<String, String>> = std::sync::OnceLock::new();
    EMPTY.get_or_init(HashMap::new)
}

impl std::ops::Deref for NodeTags {
    type Target = HashMap<String, String>;

    #[inline]
    fn deref(&self) -> &HashMap<String, String> {
        match &self.0 {
            Some(tags) => tags,
            None => no_tags(),
        }
    }
}

impl std::ops::DerefMut for NodeTags {
    fn deref_mut(&mut self) -> &mut HashMap<String, String> {
        Arc::make_mut(self.0.get_or_insert_with(Default::default))
    }
}

impl From<HashMap<String, String>> for NodeTags {
    fn from(tags: HashMap<String, String>) -> Self {
        Self((!tags.is_empty()).then(|| Arc::new(tags)))
    }
}

impl<const N: usize> From<[(String, String); N]> for NodeTags {
    fn from(tags: [(String, String); N]) -> Self {
        HashMap::from(tags).into()
    }
}

impl FromIterator<(String, String)> for NodeTags {
    fn from_iter<I: IntoIterator<Item = (String, String)>>(iter: I) -> Self {
        HashMap::from_iter(iter).into()
    }
}

impl PartialEq for NodeTags {
    fn eq(&self, other: &Self) -> bool {
        **self == **other
    }
}

impl std::fmt::Debug for NodeTags {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        (**self).fmt(f)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ProcessedNode {
    pub id: u64,
    pub tags: NodeTags,

    // Minecraft coordinates
    pub x: i32,
    pub z: i32,
}

impl ProcessedNode {
    pub fn xz(&self) -> XZPoint {
        XZPoint {
            x: self.x,
            z: self.z,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ProcessedWay {
    pub id: u64,
    pub nodes: Vec<ProcessedNode>,
    pub tags: HashMap<String, String>,
}

#[derive(Debug, PartialEq, Clone)]
pub enum ProcessedMemberRole {
    Outer,
    Inner,
    Part,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ProcessedMember {
    pub role: ProcessedMemberRole,
    pub way: Arc<ProcessedWay>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ProcessedRelation {
    pub id: u64,
    pub tags: HashMap<String, String>,
    pub members: Vec<ProcessedMember>,
}

#[derive(Debug, Clone)]
pub enum ProcessedElement {
    Node(ProcessedNode),
    Way(ProcessedWay),
    Relation(ProcessedRelation),
}

impl ProcessedElement {
    pub fn tags(&self) -> &HashMap<String, String> {
        match self {
            ProcessedElement::Node(n) => &n.tags,
            ProcessedElement::Way(w) => &w.tags,
            ProcessedElement::Relation(r) => &r.tags,
        }
    }

    pub fn id(&self) -> u64 {
        match self {
            ProcessedElement::Node(n) => n.id,
            ProcessedElement::Way(w) => w.id,
            ProcessedElement::Relation(r) => r.id,
        }
    }

    pub fn kind(&self) -> &'static str {
        match self {
            ProcessedElement::Node(_) => "node",
            ProcessedElement::Way(_) => "way",
            ProcessedElement::Relation(_) => "relation",
        }
    }

    pub fn nodes<'a>(&'a self) -> Box<dyn Iterator<Item = &'a ProcessedNode> + 'a> {
        match self {
            ProcessedElement::Node(node) => Box::new([node].into_iter()),
            ProcessedElement::Way(way) => Box::new(way.nodes.iter()),
            ProcessedElement::Relation(_) => Box::new([].into_iter()),
        }
    }
}

pub type OutlineSuppression = HashSet<(&'static str, u64)>;

// building:part way id -> shared style seed (containing outline id, or salted relation id)
pub type PartGroups = HashMap<u64, u64>;

// building:part relation id -> shared style seed of its building
pub type RelationPartGroups = HashMap<u64, u64>;

// keeps relation-derived seeds out of the way-id namespace
const RELATION_SEED_BIT: u64 = 1 << 63;

// 2-bit facade-style hint packed into a part's shared seed (bits 61-62)
const STYLE_HINT_SHIFT: u64 = 61;
const STYLE_HINT_MASK: u64 = 0b11 << STYLE_HINT_SHIFT;

/// Facade-style hint derived from a building's OSM tags.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StyleHint {
    None = 0,
    Masonry = 1,      // historic / stone / brick
    Contemporary = 2, // concrete frame, modern
    Glass = 3,        // self-declared glass curtain
}

/// Reads the packed style hint back out of a shared seed.
pub fn style_hint_from_seed(seed: u64) -> StyleHint {
    match (seed & STYLE_HINT_MASK) >> STYLE_HINT_SHIFT {
        1 => StyleHint::Masonry,
        2 => StyleHint::Contemporary,
        3 => StyleHint::Glass,
        _ => StyleHint::None,
    }
}

/// The seed with its style-hint bits cleared (used for the random variant roll).
pub fn seed_without_hint(seed: u64) -> u64 {
    seed & !(STYLE_HINT_MASK | RESIDENTIAL_GROUP_BIT | YEAR_MASK)
}

// Set on the shared seed of parts whose building is housing (bit 60)
const RESIDENTIAL_GROUP_BIT: u64 = 1 << 60;

/// Whether a part's shared seed marks its building as housing, whose
/// levels-only parts take the residential storey height.
pub fn residential_group_from_seed(seed: u64) -> bool {
    seed & RESIDENTIAL_GROUP_BIT != 0
}

/// The seed without the housing mark, so every roll a part makes stays the
/// one it made before the mark existed.
pub fn seed_without_residential_mark(seed: u64) -> u64 {
    seed & !RESIDENTIAL_GROUP_BIT
}

pub(crate) fn seed_with_residential_mark(seed: u64, residential: bool) -> u64 {
    if residential {
        seed | RESIDENTIAL_GROUP_BIT
    } else {
        seed
    }
}

/// Building types built on the residential storey height: flats, houses and
/// their outbuildings.
fn is_housing_type(tags: &HashMap<String, String>) -> bool {
    matches!(
        tags.get("building").map(String::as_str),
        Some(
            "residential"
                | "apartments"
                | "house"
                | "detached"
                | "semidetached_house"
                | "terrace"
                | "dormitory"
                | "bungalow"
                | "villa"
        )
    )
}

/// The key the parts of one building are grouped under: the seed without its
/// packed style hint, year and housing mark, which two parts of one building
/// may not share.
pub fn group_key(seed: u64) -> u64 {
    seed & !(STYLE_HINT_MASK | YEAR_MASK | RESIDENTIAL_GROUP_BIT)
}

fn seed_with_hint(seed: u64, hint: StyleHint) -> u64 {
    (seed & !STYLE_HINT_MASK) | ((hint as u64) << STYLE_HINT_SHIFT)
}

// Construction year of the building a part belongs to, packed into the part's
// shared seed (bits 52-59) as years after 1800, so a start_date mapped only on
// the outline still dates its parts. 0 is no year.
const YEAR_SHIFT: u64 = 52;
const YEAR_MASK: u64 = 0xFF << YEAR_SHIFT;
const YEAR_BASE: i32 = 1800;

/// Reads the packed construction year of the part's building back out of a shared seed.
pub fn year_from_seed(seed: u64) -> Option<i32> {
    let packed = ((seed & YEAR_MASK) >> YEAR_SHIFT) as i32;
    (packed > 0).then_some(YEAR_BASE + packed)
}

/// The seed with its year bits cleared, which is the seed the building's own
/// rolls are made with: dating a building must not reroll its style.
pub fn seed_without_year(seed: u64) -> u64 {
    seed & !YEAR_MASK
}

fn seed_with_year(seed: u64, year: Option<i32>) -> u64 {
    let packed = year.map_or(0, |y| (y - YEAR_BASE).clamp(1, 255) as u64);
    (seed & !YEAR_MASK) | (packed << YEAR_SHIFT)
}

// lowercase, strip whitespace/_/- so art_deco, neo-gothic, "concrete masonry unit" all collapse
fn norm_tag(v: &str) -> String {
    v.chars()
        .filter(|c| !c.is_whitespace() && *c != '_' && *c != '-')
        .flat_map(|c| c.to_lowercase())
        .collect()
}

/// The mapped architectural style, normalised; the first of a `;` list.
fn architecture(tags: &HashMap<String, String>) -> Option<String> {
    tags.get("building:architecture")
        .or_else(|| tags.get("architecture"))
        .map(|a| norm_tag(a.split(';').next().unwrap_or(a)))
}

/// Whether the building is mapped as art deco.
pub fn is_art_deco(tags: &HashMap<String, String>) -> bool {
    architecture(tags).as_deref() == Some("artdeco")
}

pub(crate) fn is_romanesque(tags: &HashMap<String, String>) -> bool {
    matches!(
        architecture(tags).as_deref(),
        Some("romanesque" | "neoromanesque" | "romanesquerevival")
    )
}

/// Year the building went up, from the first of start_date, construction_date
/// and year_of_construction that holds one.
pub fn building_start_year(tags: &HashMap<String, String>) -> Option<i32> {
    ["start_date", "construction_date", "year_of_construction"]
        .iter()
        .find_map(|key| tags.get(*key).and_then(|v| first_year(v)))
}

// First 4-digit year in a date-ish value, e.g. "1911-1913" -> 1911, "1955-12-31" -> 1955.
fn first_year(v: &str) -> Option<i32> {
    let bytes = v.as_bytes();
    let mut i = 0;
    while i + 4 <= bytes.len() {
        if bytes[i..i + 4].iter().all(|b| b.is_ascii_digit()) {
            return v[i..i + 4].parse().ok();
        }
        i += 1;
    }
    None
}

// Brutalist styles are masonry for StyleHint but post-war for ArchEra.
const ORNATE_STYLES: &[&str] = &[
    "artdeco",
    "artnouveau",
    "gothic",
    "neogothic",
    "gothicrevival",
    "neoclassicism",
    "neoclassical",
    "classicism",
    "classicalrevival",
    "greekrevival",
    "baroque",
    "neobaroque",
    "rococo",
    "barocco",
    "historicism",
    "eclectic",
    "renaissance",
    "neorenaissance",
    "romanesque",
    "neoromanesque",
    "romanesquerevival",
    "victorian",
    "georgian",
    "federal",
    "italianate",
    "beauxarts",
    "wilhelminianstyle",
    "queenanne",
    // Stalinist high-rises and avenues are ornate classical masonry, not panel blocks.
    "stalinistneoclassicism",
    "stalinist",
    "stalinistempire",
    "socialistclassicism",
    "socialistrealism",
];
const BRUTALIST_STYLES: &[&str] = &["brutalist", "constructivism"];
const MODERN_STYLES: &[&str] = &[
    "modern",
    "contemporary",
    "modernism",
    "functionalism",
    "newobjectivity",
    "postmodern",
    "bauhaus",
];
const MASONRY_MATERIALS: &[&str] = &[
    "brick",
    "bricks",
    "redbrick",
    "silicatebrick",
    "stone",
    "naturalstone",
    "sandstone",
    "limestone",
    "masonry",
    "granite",
    "marble",
    "terracotta",
    "adobe",
    "stucco",
    "pebbledash",
];
const MASONRY_CLADDING: &[&str] = &[
    "brick",
    "brickmonolith",
    "plaster",
    "rendered",
    "rendering",
    "stone",
    "tiling",
];
const CONCRETE_MATERIALS: &[&str] = &[
    "concrete",
    "reinforcedconcrete",
    "concretereinforced",
    "concretemasonryunit",
];
const PANEL_MATERIALS: &[&str] = &["panel", "panels", "prefab", "prefabricated", "panelhouse"];

/// Picks a facade style for a building from its OSM tags, or None to leave it to the random roll.
pub fn building_style_hint(tags: &HashMap<String, String>) -> StyleHint {
    let material = tags
        .get("building:material")
        .or_else(|| tags.get("building:facade:material"))
        .or_else(|| tags.get("facade:material"))
        .map(|m| norm_tag(m));

    // Glass override wins over everything, so heritage-listed glass towers stay glass.
    if material.as_deref() == Some("glass") || material.as_deref() == Some("mirror") {
        return StyleHint::Glass;
    }
    if tags.get("roof:material").map(|r| norm_tag(r)).as_deref() == Some("glass") {
        return StyleHint::Glass;
    }

    // Masonry / historic, unless the listing is for a building of the modern
    // movement or one built after the war.
    let arch = architecture(tags);
    let year = building_start_year(tags);
    if is_listed(tags) && !listed_for_modern_design(tags, arch.as_deref(), year) {
        return StyleHint::Masonry;
    }
    if material
        .as_deref()
        .is_some_and(|m| MASONRY_MATERIALS.contains(&m))
    {
        return StyleHint::Masonry;
    }
    if let Some(c) = tags.get("building:cladding") {
        if MASONRY_CLADDING.contains(&norm_tag(c).as_str()) {
            return StyleHint::Masonry;
        }
    }
    if let Some(a) = arch.as_deref() {
        if ORNATE_STYLES.contains(&a) || BRUTALIST_STYLES.contains(&a) {
            return StyleHint::Masonry;
        }
        if MODERN_STYLES.contains(&a) {
            return StyleHint::Contemporary;
        }
    }
    // Pre-curtain-wall era: load-bearing masonry. start_date is the best-populated source.
    if year.is_some_and(|y| y < 1945) {
        return StyleHint::Masonry;
    }

    // Concrete frame reads as a solid facade with windows: the contemporary middle style.
    if material
        .as_deref()
        .is_some_and(|m| CONCRETE_MATERIALS.contains(&m))
    {
        return StyleHint::Contemporary;
    }
    StyleHint::None
}

/// Architectural era, consumed by low-rise styling. Recomputed from tags
/// per building, unlike the seed-packed `StyleHint`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArchEra {
    Unknown,
    /// Explicit heritage or ornate-architecture signals.
    HistoricOrnate,
    /// Pre-1945 masonry-era fabric without ornate signals.
    TraditionalPreWar,
    /// 1945–1979: panel, prefab, brutalist.
    PostWarPanel,
    /// 1980+: concrete/glass contemporary.
    Contemporary,
}

/// Whether a mapped material is stone, brick or a render over them.
pub(crate) fn is_masonry_material(material: &str) -> bool {
    let m = norm_tag(material);
    MASONRY_MATERIALS.contains(&m.as_str())
        || matches!(m.as_str(), "plaster" | "render" | "rendered")
}

/// Whether the building is listed or marked historic. `no` on these keys is
/// an explicit negation, not a signal.
pub(crate) fn is_listed(tags: &HashMap<String, String>) -> bool {
    let present_and_not_no =
        |key: &str| tags.get(key).is_some_and(|v| !v.eq_ignore_ascii_case("no"));
    present_and_not_no("historic")
        || present_and_not_no("heritage")
        || tags.contains_key("ref:nrhp")
        || present_and_not_no("listed_status")
}

/// Whether a listed building is listed for a modern design: mapped in a
/// modern style, or dated after the war. A listed church dated after the
/// war was far more often rebuilt in its old form, so its date does not
/// count.
fn listed_for_modern_design(
    tags: &HashMap<String, String>,
    arch: Option<&str>,
    year: Option<i32>,
) -> bool {
    arch.is_some_and(|a| MODERN_STYLES.contains(&a))
        || (year.is_some_and(|y| y >= 1945) && !is_place_of_worship(tags))
}

fn is_place_of_worship(tags: &HashMap<String, String>) -> bool {
    tags.get("amenity").is_some_and(|a| a == "place_of_worship")
        || tags.get("building").is_some_and(|b| {
            matches!(
                b.as_str(),
                "church"
                    | "cathedral"
                    | "chapel"
                    | "basilica"
                    | "mosque"
                    | "synagogue"
                    | "temple"
                    | "shrine"
                    | "monastery"
            )
        })
}

/// The year a building passes on to its parts: its own date, unless the
/// date is later than its style, as on a church rebuilt in its old form.
fn year_for_parts(tags: &HashMap<String, String>) -> Option<i32> {
    let year = building_start_year(tags)?;
    (year < 1945
        || matches!(
            building_arch_era_dated(tags, Some(year)),
            ArchEra::PostWarPanel | ArchEra::Contemporary
        ))
    .then_some(year)
}

/// Era of a building put up in `year`.
pub fn era_for_year(year: i32) -> ArchEra {
    if year < 1945 {
        ArchEra::TraditionalPreWar
    } else if year < 1980 {
        ArchEra::PostWarPanel
    } else {
        ArchEra::Contemporary
    }
}

/// Classifies a building's era from its tags; `Unknown` when nothing signals.
#[cfg(test)]
pub fn building_arch_era(tags: &HashMap<String, String>) -> ArchEra {
    building_arch_era_dated(tags, building_start_year(tags))
}

/// Era of a building from its tags, with `year` standing in for the date
/// tags: a part takes the year of the building it belongs to.
pub fn building_arch_era_dated(tags: &HashMap<String, String>, year: Option<i32>) -> ArchEra {
    // A named style says the most. A modern one keeps to its date: interwar
    // modernism is still a punched masonry wall, postwar modernism a panel.
    let arch = architecture(tags);
    if let Some(a) = arch.as_deref() {
        if ORNATE_STYLES.contains(&a) {
            return ArchEra::HistoricOrnate;
        }
        if BRUTALIST_STYLES.contains(&a) {
            return ArchEra::PostWarPanel;
        }
        if MODERN_STYLES.contains(&a) {
            return year.map_or(ArchEra::Contemporary, era_for_year);
        }
    }

    // A listing makes the building ornate unless it dates from after the war.
    if is_listed(tags) {
        return match year {
            Some(y) if listed_for_modern_design(tags, None, Some(y)) => era_for_year(y),
            _ => ArchEra::HistoricOrnate,
        };
    }

    if let Some(y) = year {
        return era_for_year(y);
    }

    let material = tags
        .get("building:material")
        .or_else(|| tags.get("building:facade:material"))
        .or_else(|| tags.get("facade:material"))
        .map(|m| norm_tag(m));
    if let Some(m) = material.as_deref() {
        if PANEL_MATERIALS.contains(&m) {
            return ArchEra::PostWarPanel;
        }
        if MASONRY_MATERIALS.contains(&m) {
            return ArchEra::TraditionalPreWar;
        }
        if CONCRETE_MATERIALS.contains(&m) || m == "glass" || m == "mirror" {
            return ArchEra::Contemporary;
        }
    }
    if let Some(c) = tags.get("building:cladding") {
        if MASONRY_CLADDING.contains(&norm_tag(c).as_str()) {
            return ArchEra::TraditionalPreWar;
        }
    }
    ArchEra::Unknown
}

/// Fallback era for untagged `building:part`s from the packed group-seed hint.
pub fn arch_era_from_hint(hint: StyleHint) -> ArchEra {
    match hint {
        StyleHint::Masonry => ArchEra::TraditionalPreWar,
        StyleHint::Contemporary | StyleHint::Glass => ArchEra::Contemporary,
        StyleHint::None => ArchEra::Unknown,
    }
}

pub(crate) fn way_touches_rect(nodes: &[ProcessedNode], rect: &XZBBox) -> bool {
    let mut min_x = i32::MAX;
    let mut max_x = i32::MIN;
    let mut min_z = i32::MAX;
    let mut max_z = i32::MIN;
    for n in nodes {
        min_x = min_x.min(n.x);
        max_x = max_x.max(n.x);
        min_z = min_z.min(n.z);
        max_z = max_z.max(n.z);
    }
    !nodes.is_empty()
        && max_x >= rect.min_x()
        && min_x <= rect.max_x()
        && max_z >= rect.min_z()
        && min_z <= rect.max_z()
}

pub fn parse_osm_data(
    osm_data: OsmData,
    bbox: LLBBox,
    debug: bool,
    projection: &crate::projection::ProjectionSpec,
) -> (
    Vec<ProcessedElement>,
    XZBBox,
    OutlineSuppression,
    PartGroups,
    RelationPartGroups,
) {
    println!("{} Parsing data...", "[2/7]".bold());
    println!("Bounding box: {bbox:?}");

    // Deserialize the JSON data into the OSMData structure
    let mut data = SplitOsmData::from_raw_osm_data(osm_data);

    let (coord_transformer, xzbbox) = projection
        .transformer(&bbox)
        // Panics rather than exits: the GUI calls this from a Tauri blocking task, where an
        // exit would take the whole app down. Bad scales are rejected up front by validate_scale.
        .unwrap_or_else(|e| {
            panic!("Error in defining coordinate transformation:\n{e}");
        });
    // Ways lying only in the clip margin cannot put a block into the world.
    let clip_bbox = projection.clip_bbox(&xzbbox);
    let touches_world = |nodes: &[ProcessedNode]| -> bool {
        projection.clip_pad <= 0 || way_touches_rect(nodes, &xzbbox)
    };

    if debug {
        println!("Total elements: {}", data.total_count());
        println!("Scale factor X: {}", coord_transformer.scale_factor_x());
        println!("Scale factor Z: {}", coord_transformer.scale_factor_z());
    }

    let mut part_groups = PartGroups::new();
    let mut relation_parts = RelationPartGroups::new();
    let outline_suppression = suppress_outlines(
        &data.relations,
        &data.ways,
        &data.nodes,
        &mut part_groups,
        &mut relation_parts,
    );
    // Both are added once the source tags are filtered, which drops every arnis: key.
    let inheritance =
        PartInheritance::new(&data.ways, &data.relations, &part_groups, &relation_parts);
    let open_skylights = open_skylights(&data.ways, &data.relations, &part_groups, &relation_parts);
    let model_parts = model_parts(&data.ways, &data.relations, &part_groups, &relation_parts);
    let piste_routes = piste_route_tags(&data.relations);
    let parts_tops = lower_outlines_under_parts(
        &mut data.ways,
        &data.nodes,
        &data.relations,
        &outline_suppression,
        &part_groups,
    );

    let mut nodes_map: IdMap<ProcessedNode> =
        IdMap::with_capacity_and_hasher(data.nodes.len(), Default::default());
    // Only relation members are looked up again, so only they keep an unclipped copy.
    let relation_way_ids: IdSet = data
        .relations
        .iter()
        .flat_map(|r| r.members.iter())
        .filter(|m| m.r#type == "way")
        .map(|m| m.r#ref)
        .collect();
    let mut ways_map: IdMap<Arc<ProcessedWay>> = IdMap::default();
    let mut seen_ways: IdSet = IdSet::default();
    // Outer ways tagged like the relation that draws them less its holes.
    let mut repeated_outers: IdSet = IdSet::default();

    let mut processed_elements: Vec<ProcessedElement> = Vec::new();
    // In a piece, what building entries replace, uncut, for the job's single-run view of it.
    let listed = crate::models_3d::entries::listed_in_piece();
    let is_listed = |kind: &str, id: u64| listed.as_ref().is_some_and(|l| l(kind, id));
    let mut whole_listed: Vec<ProcessedElement> = Vec::new();

    // First pass: store all nodes with Minecraft coordinates and process nodes with tags
    for element in data.nodes {
        // Overpass emits elements again per matching relation; keep the first copy only.
        if nodes_map.contains_key(&element.id) {
            continue;
        }
        if let (Some(lat), Some(lon)) = (element.lat, element.lon) {
            let llpoint = LLPoint::new(lat, lon).unwrap_or_else(|e| {
                eprintln!("Encountered invalid node element:\n{e}");
                panic!();
            });

            let xzpoint = coord_transformer.transform_point(llpoint);

            let processed: ProcessedNode = ProcessedNode {
                id: element.id,
                tags: filter_tags(element.tags.unwrap_or_default()).into(),
                x: xzpoint.x,
                z: xzpoint.z,
            };

            nodes_map.insert(element.id, processed.clone());
            if !processed.tags.is_empty() && is_listed("node", element.id) {
                whole_listed.push(ProcessedElement::Node(processed.clone()));
            }

            // Only add tagged nodes to processed_elements if they're within or near the bbox
            // This significantly improves performance by filtering out distant nodes
            if !processed.tags.is_empty() && xzbbox.contains(&xzpoint) {
                processed_elements.push(ProcessedElement::Node(processed));
            }
        }
    }

    // A way whose node list is not fully resolvable is silently shortened below.
    // For a road that only bends it; for an area it breaks the ring, and an
    // unclosed ring flood-fills to nothing, so the whole polygon disappears
    // without a word. Counted here so an incomplete source is reported once
    // rather than discovered by looking at the finished world.
    let mut unresolved_node_refs: u64 = 0;
    let mut total_node_refs: u64 = 0;
    let mut ways_missing_nodes: u64 = 0;

    // Surface lots as mapped and the parking aisles, unclipped: a lot is laid out from the
    // whole of it, so every piece of a One World draws its rows alike.
    let blocks_per_m2 = (projection.scale * projection.scale).max(1e-6);
    let mut lot_ways: IdMap<Vec<ProcessedNode>> = IdMap::default();
    let mut lot_aisles: Vec<ProcessedWay> = Vec::new();

    // Second pass: process ways and clip them to bbox
    for element in data.ways {
        if !seen_ways.insert(element.id) {
            continue;
        }
        let mut nodes: Vec<ProcessedNode> =
            Vec::with_capacity(element.nodes.as_ref().map_or(0, Vec::len));
        if let Some(node_ids) = &element.nodes {
            let before = unresolved_node_refs;
            for &node_id in node_ids {
                total_node_refs += 1;
                match nodes_map.get(&node_id) {
                    Some(node) => nodes.push(node.clone()),
                    None => unresolved_node_refs += 1,
                }
            }
            if unresolved_node_refs > before {
                ways_missing_nodes += 1;
                nodes.shrink_to_fit();
            }
        }

        // Clip the way to bbox to reduce node count dramatically
        let mut tags = filter_tags(element.tags.unwrap_or_default());
        if open_skylights.contains(&("way", element.id)) {
            tags.insert(skylights::TAG.to_string(), "yes".to_string());
        }
        inheritance.apply_to_way(element.id, &mut tags);
        // From the whole outline, so every piece of a One World types it alike.
        type_by_use(&mut tags, || blocks_inside(&nodes) / blocks_per_m2);
        if let Some(route) = piste_routes.get(&element.id) {
            for (k, v) in route {
                tags.entry(k.clone()).or_insert_with(|| v.clone());
            }
        }
        mark_grounds_area(&mut tags, || (vec![nodes.clone()], Vec::new()));
        if let Some(top) = parts_tops.get(&element.id) {
            tags.insert(PARTS_TOP_TAG.to_string(), top.clone());
        }

        let closed = nodes.len() >= 4 && nodes.first().map(|n| n.id) == nodes.last().map(|n| n.id);
        if closed && crate::element_processing::parking_lots::is_surface_lot(&tags) {
            lot_ways.insert(element.id, nodes.clone());
        }
        // A field's plots come from the way as mapped, not the part the area kept, so every
        // piece of a One World agrees on them. So do a 3D model's place and size, and whether
        // a building the area cuts stands in its footprint; a plain run keeps what it has.
        let field =
            is_closed_ring(&nodes) && crate::element_processing::field_texture::is_field(&tags);
        let cut_building = projection.model_footprints
            && crate::models_3d::may_be_hidden(&tags)
            && nodes
                .iter()
                .any(|n| !clip_bbox.contains(&XZPoint::new(n.x, n.z)));
        let model = projection.model_footprints && (cut_building || tags.contains_key("wikidata"));
        let whole = (field || model).then(|| nodes.clone());
        // Every piece decides by the same nodes whether it stands on a building.
        let railing = projection.model_footprints
            && crate::landmarks::stands_on_a_roof(&tags)
            && nodes
                .iter()
                .any(|n| !clip_bbox.contains(&XZPoint::new(n.x, n.z)));
        let railing = railing.then(|| crate::models_3d::footprint::line_tag(&nodes));
        if tags.get("service").map(String::as_str) == Some("parking_aisle")
            && tags.contains_key("highway")
        {
            lot_aisles.push(ProcessedWay {
                id: element.id,
                tags: tags.clone(),
                nodes: nodes.clone(),
            });
        }

        // A lift the area cuts must not end in the station beyond the cut.
        let lift_ends = match (nodes.first(), nodes.last()) {
            (Some(a), Some(b)) if a.id != b.id && tags.contains_key("aerialway") => {
                Some([(a.x, a.z), (b.x, b.z)])
            }
            _ => None,
        };

        // A ski run's line is clipped as a line, and one the area cuts learns where it lies.
        let (piste_kept, piste_along) =
            crate::element_processing::pistes::keep_line(&tags, &nodes, &clip_bbox, &xzbbox)
                .map_or((None, None), |(kept, along)| (Some(kept), along));

        if is_listed("way", element.id) {
            whole_listed.push(ProcessedElement::Way(ProcessedWay {
                id: element.id,
                tags: tags.clone(),
                nodes: nodes.clone(),
            }));
        }

        // Store unclipped way for relation assembly (clipping happens after ring merging)
        let (tags, mut clipped_nodes) = if relation_way_ids.contains(&element.id) {
            let way = Arc::new(ProcessedWay {
                id: element.id,
                tags,
                nodes,
            });
            ways_map.insert(element.id, Arc::clone(&way));
            let kept = piste_kept.unwrap_or_else(|| clip_way_to_bbox(&way.nodes, &clip_bbox));
            (way.tags.clone(), kept)
        } else {
            match piste_kept {
                Some(kept) => (tags, kept),
                None => (tags, clip_way_to_bbox_owned(nodes, &clip_bbox)),
            }
        };
        if let Some(ends) = lift_ends {
            mark_cut_ends(&mut clipped_nodes, ends, element.id);
        }

        // Skip ways that are completely outside the bbox (empty after clipping)
        if clipped_nodes.is_empty() || !touches_world(&clipped_nodes) {
            continue;
        }

        let mut processed: ProcessedWay = ProcessedWay {
            id: element.id,
            tags,
            nodes: clipped_nodes,
        };
        processed.tags.extend(piste_along);
        processed.tags.extend(railing);
        if let Some(whole) = whole {
            if field {
                let frame = crate::element_processing::field_texture::frame_tag(&whole);
                processed.tags.extend(frame);
            }
            if model && (cut_building || crate::models_3d::may_replace(&processed.tags)) {
                processed
                    .tags
                    .extend(crate::models_3d::footprint_tag(whole.iter()));
                let outline = crate::models_3d::footprint::outline_tag(vec![whole], Vec::new());
                processed.tags.extend(outline);
            }
        }

        processed_elements.push(ProcessedElement::Way(processed));
    }

    if unresolved_node_refs > 0 {
        let percent = unresolved_node_refs as f64 / total_node_refs.max(1) as f64 * 100.0;
        eprintln!(
            "{}",
            format!(
                "Warning: {unresolved_node_refs} of {total_node_refs} way node references \
                 ({percent:.1}%) could not be resolved, affecting {ways_missing_nodes} ways. \
                 Buildings and other areas that lost a corner cannot be filled and will not \
                 appear in the world. Expected near the edges of a clipped local file; from \
                 the API it means the response was incomplete."
            )
            .yellow()
            .bold()
        );
    }
    // Every way holds its own nodes now; relations only read `ways_map`.
    drop(nodes_map);

    // Third pass: process relations and clip member ways
    let mut seen_relations: IdSet = IdSet::default();
    for element in data.relations {
        if !seen_relations.insert(element.id) {
            continue;
        }
        let Some(raw_tags) = &element.tags else {
            continue;
        };
        let mut tags = filter_tags(raw_tags.clone());
        if open_skylights.contains(&("relation", element.id)) {
            tags.insert(skylights::TAG.to_string(), "yes".to_string());
        }
        inheritance.apply_to_relation(element.id, &mut tags);
        type_by_use(&mut tags, || {
            // A ring split over several ways has no area of its own: half the box of them all.
            let outers: Vec<_> = element
                .members
                .iter()
                .filter(|m| m.r#type == "way" && !m.role.trim().eq_ignore_ascii_case("inner"))
                .filter_map(|m| ways_map.get(&m.r#ref))
                .collect();
            let blocks = if outers.iter().all(|w| is_closed_way(w)) {
                outers.iter().map(|w| blocks_inside(&w.nodes)).sum()
            } else {
                let (mut lo, mut hi) = ((i32::MAX, i32::MAX), (i32::MIN, i32::MIN));
                for n in outers.iter().flat_map(|w| &w.nodes) {
                    lo = (lo.0.min(n.x), lo.1.min(n.z));
                    hi = (hi.0.max(n.x), hi.1.max(n.z));
                }
                f64::from(hi.0.saturating_sub(lo.0)) * f64::from(hi.1.saturating_sub(lo.1)) / 2.0
            };
            blocks / blocks_per_m2
        });
        mark_grounds_area(&mut tags, || {
            let (mut outer, mut inner) = (Vec::new(), Vec::new());
            for m in element.members.iter().filter(|m| m.r#type == "way") {
                let role = m.role.trim().to_ascii_lowercase();
                let inner_ring = role == "inner";
                // A ring of no role is settled by its shape later; its size is not known here.
                if role.is_empty() {
                    return (Vec::new(), Vec::new());
                }
                if !(inner_ring || matches!(role.as_str(), "outer" | "outline")) {
                    continue;
                }
                // A ring the data lacks leaves the size unknown.
                let Some(way) = ways_map.get(&m.r#ref) else {
                    return (Vec::new(), Vec::new());
                };
                if inner_ring {
                    inner.push(way.nodes.clone());
                } else {
                    outer.push(way.nodes.clone());
                }
            }
            (outer, inner)
        });
        let tags = &tags;

        // Process multipolygons and building relations
        let relation_type = tags.get("type").map(|x: &String| x.as_str());
        if relation_type != Some("multipolygon") && relation_type != Some("building") {
            continue;
        };

        let is_building_relation = relation_type == Some("building")
            || tags.contains_key("building")
            || tags.contains_key("building:part");

        let keep_unclipped = keeps_members_whole(tags);
        let field = crate::element_processing::field_texture::is_field(tags);

        let roles = member_roles(
            &element.members,
            &ways_map,
            relation_type == Some("building"),
            is_building_relation,
        );

        // Natural, landuse and leisure areas are filled one outer member at a time. A ring
        // split over several ways closes only once they are joined, and clipping each way
        // on its own cuts them apart at the bbox edge, so such a relation arrived as open
        // pieces that filled to nothing and left just an outline: the big beach and dune
        // relations are mapped this way. Relations whose members are all closed skip this.
        if !keep_unclipped
            && relation_type == Some("multipolygon")
            && is_filled_area_relation(tags)
            && element.members.iter().zip(&roles).any(|(m, role)| {
                role.is_some() && ways_map.get(&m.r#ref).is_some_and(|w| !is_closed_way(w))
            })
        {
            let members = assemble_area_rings(
                element.id,
                &element.members,
                &roles,
                &ways_map,
                &clip_bbox,
                touches_world,
                field,
            );
            if !members.is_empty() {
                repeated_outers.extend(repeating_outers(
                    tags,
                    &element.members,
                    &roles,
                    &members,
                    &ways_map,
                ));
                let mut tags = tags.clone();
                if projection.model_footprints && crate::models_3d::may_replace(&tags) {
                    let whole = whole_area_rings(element.id, &element.members, &roles, &ways_map);
                    tags.extend(crate::models_3d::footprint_tag(
                        whole.iter().flat_map(|m| m.way.nodes.iter()),
                    ));
                    tags.extend(model_outline(&element.members, &roles, &ways_map));
                }
                processed_elements.push(ProcessedElement::Relation(ProcessedRelation {
                    id: element.id,
                    members,
                    tags,
                }));
            }
            continue;
        }

        if is_listed("relation", element.id) {
            let members = element
                .members
                .iter()
                .zip(&roles)
                .filter_map(|(mem, role)| {
                    let way = ways_map.get(&mem.r#ref).filter(|_| mem.r#type == "way")?;
                    Some(ProcessedMember {
                        role: role.clone()?,
                        way: Arc::clone(way),
                    })
                });
            whole_listed.push(ProcessedElement::Relation(ProcessedRelation {
                id: element.id,
                members: members.collect(),
                tags: tags.clone(),
            }));
        }

        let members: Vec<ProcessedMember> = element
            .members
            .iter()
            .zip(&roles)
            .filter_map(|(mem, role)| {
                if mem.r#type != "way" {
                    if mem.r#type != "relation" && mem.r#type != "node" {
                        eprintln!("WARN: Unknown relation member type \"{}\"", mem.r#type);
                    }
                    return None;
                }
                let role = role.clone()?;

                // Check if the way exists in ways_map
                let way = match ways_map.get(&mem.r#ref) {
                    Some(w) => Arc::clone(w),
                    None => {
                        // Way was likely filtered out because it was completely outside the bbox
                        return None;
                    }
                };

                // If keep_unclipped is true (e.g., certain water or building multipolygon
                // relations), keep member ways unclipped for ring merging; otherwise clip now.
                let final_way = if keep_unclipped {
                    way
                } else {
                    let clipped_nodes = clip_way_to_bbox(&way.nodes, &clip_bbox);
                    if clipped_nodes.is_empty() {
                        return None;
                    }
                    let mut tags = way.tags.clone();
                    if field && role == ProcessedMemberRole::Outer && is_closed_ring(&way.nodes) {
                        tags.extend(crate::element_processing::field_texture::frame_tag(
                            &way.nodes,
                        ));
                    }
                    Arc::new(ProcessedWay {
                        id: way.id,
                        tags,
                        nodes: clipped_nodes,
                    })
                };

                Some(ProcessedMember {
                    role,
                    way: final_way,
                })
            })
            .collect();

        if !members.is_empty() {
            repeated_outers.extend(repeating_outers(
                tags,
                &element.members,
                &roles,
                &members,
                &ways_map,
            ));
            let mut tags = tags.clone();
            // The members of a cut building keep only what the area holds of them.
            let cut_building = !keep_unclipped
                && crate::models_3d::may_be_hidden(&tags)
                && element.members.iter().zip(&roles).any(|(m, role)| {
                    let way = ways_map.get(&m.r#ref).filter(|_| role.is_some());
                    way.is_some_and(|w| {
                        let mut nodes = w.nodes.iter();
                        nodes.any(|n| !clip_bbox.contains(&XZPoint::new(n.x, n.z)))
                    })
                });
            if projection.model_footprints && (cut_building || crate::models_3d::may_replace(&tags))
            {
                let whole = element
                    .members
                    .iter()
                    .zip(&roles)
                    .filter(|(m, role)| m.r#type == "way" && role.is_some())
                    .filter_map(|(m, _)| ways_map.get(&m.r#ref))
                    .flat_map(|w| w.nodes.iter());
                tags.extend(crate::models_3d::footprint_tag(whole));
                tags.extend(model_outline(&element.members, &roles, &ways_map));
            }
            processed_elements.push(ProcessedElement::Relation(ProcessedRelation {
                id: element.id,
                members,
                tags,
            }));
        }
    }
    if !repeated_outers.is_empty() {
        processed_elements.retain(
            |e| !matches!(e, ProcessedElement::Way(way) if repeated_outers.contains(&way.id)),
        );
        whole_listed.retain(
            |e| !matches!(e, ProcessedElement::Way(way) if repeated_outers.contains(&way.id)),
        );
    }
    if listed.is_some() {
        crate::models_3d::entries::keep_whole(whole_listed);
    }

    if !lot_ways.is_empty()
        || processed_elements.iter().any(|e| {
            matches!(e, ProcessedElement::Relation(r)
                if crate::element_processing::parking_lots::is_surface_lot(&r.tags))
        })
    {
        crate::element_processing::parking_lots::lay_out_whole_lots(
            &mut processed_elements,
            &lot_ways,
            lot_aisles,
            &ways_map,
        );
    }

    if !model_parts.is_empty() {
        let part_of = crate::models_3d::footprint::PART_OF_TAG;
        for e in &mut processed_elements {
            let Some(keys) = model_parts.get(&(e.kind(), e.id())) else {
                continue;
            };
            let tags = match e {
                ProcessedElement::Way(w) => &mut w.tags,
                ProcessedElement::Relation(r) => &mut r.tags,
                ProcessedElement::Node(_) => continue,
            };
            tags.insert(part_of.to_string(), keys.clone());
        }
    }

    emit_gui_progress_update(18.5, "");

    drop(ways_map);

    (
        processed_elements,
        xzbbox,
        outline_suppression,
        part_groups,
        relation_parts,
    )
}

/// The outlines in raw `data` that generation replaces with their parts.
pub(crate) fn outlines_replaced_by_parts(data: &OsmData) -> OutlineSuppression {
    let (mut nodes, mut ways, mut relations) = (Vec::new(), Vec::new(), Vec::new());
    for e in data.elements() {
        match e.r#type.as_str() {
            "node" => nodes.push(e),
            "way" => ways.push(e),
            "relation" => relations.push(e),
            _ => {}
        }
    }
    suppress_outlines(
        &relations,
        &ways,
        &nodes,
        &mut PartGroups::new(),
        &mut RelationPartGroups::new(),
    )
}

/// Skylights by their raw tags that are in no building's group and listed in no building relation.
fn open_skylights(
    ways: &[OsmElement],
    relations: &[OsmElement],
    part_groups: &PartGroups,
    relation_parts: &RelationPartGroups,
) -> HashSet<(&'static str, u64)> {
    let lit = |e: &&OsmElement| e.tags.as_ref().is_some_and(skylights::is_skylight);
    let ways = ways
        .iter()
        .filter(lit)
        .filter(|w| !part_groups.contains_key(&w.id))
        .map(|w| ("way", w.id));
    let parts = relations
        .iter()
        .filter(lit)
        .filter(|r| !relation_parts.contains_key(&r.id))
        .map(|r| ("relation", r.id));
    let mut open: HashSet<(&'static str, u64)> = ways.chain(parts).collect();
    if open.is_empty() {
        return open;
    }
    for r in relations {
        let kind = r.tags.as_ref().and_then(|t| t.get("type"));
        if kind.is_some_and(|t| t == "building") {
            open.retain(|&(kind, id)| !r.members.iter().any(|m| m.r#ref == id && m.r#type == kind));
        }
    }
    open
}

/// Outlines that generation replaces with their parts, grouping the parts as it goes.
fn suppress_outlines<E: Borrow<OsmElement>>(
    relations: &[E],
    ways: &[E],
    nodes: &[E],
    part_groups: &mut PartGroups,
    relation_parts: &mut RelationPartGroups,
) -> OutlineSuppression {
    let mut suppressed =
        compute_outline_suppression(relations, ways, nodes, part_groups, relation_parts);
    // Ways owned by a type=building relation are handled above; the spatial pass must
    // not re-judge them against unrelated parts that merely fall inside their footprint.
    let relation_ways: IdSet = elements(relations)
        .filter(|r| {
            r.tags
                .as_ref()
                .and_then(|t| t.get("type"))
                .map(|t| t == "building")
                .unwrap_or(false)
        })
        .flat_map(|r| {
            r.members
                .iter()
                .filter(|m| m.r#type == "way")
                .map(|m| m.r#ref)
        })
        .collect();
    // also catch S3DB outlines mapped without a relation
    suppressed.extend(spatial_part_suppression(
        ways,
        nodes,
        relations,
        &relation_ways,
        part_groups,
        relation_parts,
    ));
    // S3DB outlines expressed as multipolygon RELATIONS (e.g. an amphitheatre whose tiers are
    // separate building:part relations) are invisible to both passes above: the membership
    // pass only links parts that are relation MEMBERS, and the way pass only scans closed ways.
    // Judge them spatially so a relation outline covered by part relations is dropped.
    suppressed.extend(spatial_relation_part_suppression(
        relations,
        ways,
        nodes,
        part_groups,
        relation_parts,
    ));
    // A ride drawn whole replaces any 3D parts mapped inside it, and is never replaced by them.
    suppress_ride_parts(ways, nodes, &mut suppressed);
    suppressed
}

// The passes read raw elements both owned (parse_osm_data) and borrowed (the height check).
fn elements<E: Borrow<OsmElement>>(slice: &[E]) -> impl Iterator<Item = &OsmElement> {
    slice.iter().map(Borrow::borrow)
}

// Parts replace the outline only when they cover at least this much of it.
const MIN_PART_COVERAGE: f64 = 0.5;

// Rows across an outline's bounds along which its coverage is measured: one every
// COVERAGE_ROW_M, so a thin part on a big outline falls on some, and never fewer than
// COVERAGE_ROWS, nor more than MAX_COVERAGE_ROWS on a broken outline.
const COVERAGE_ROW_M: f64 = 2.0;
const COVERAGE_ROWS: usize = 48;
const MAX_COVERAGE_ROWS: usize = 2048;

/// Southern, western, northern and eastern edge of (lat, lon) points.
#[derive(Clone, Copy)]
struct Bounds {
    south: f64,
    west: f64,
    north: f64,
    east: f64,
}

impl Bounds {
    fn of<'a>(points: impl IntoIterator<Item = &'a (f64, f64)>) -> Self {
        points.into_iter().fold(
            Bounds {
                south: f64::MAX,
                west: f64::MAX,
                north: f64::MIN,
                east: f64::MIN,
            },
            |b, &(lat, lon)| Bounds {
                south: b.south.min(lat),
                west: b.west.min(lon),
                north: b.north.max(lat),
                east: b.east.max(lon),
            },
        )
    }
}

/// Whether `parts` stand in for an outline: they cover at least `MIN_PART_COVERAGE` of
/// its outer rings. Parts stacked on one footprint, as Philadelphia City Hall's tower is
/// mapped three times from the ground up, count once, and a part only counts inside the
/// outline.
fn parts_cover(outline: &[Vec<(f64, f64)>], parts: &[&[(f64, f64)]]) -> bool {
    // What the parts cover is never more than their areas add up to, so parts that are
    // too small even added up settle it without sampling.
    let outline_area: f64 = outline.iter().map(|r| ring_area(r)).sum();
    let parts_area: f64 = parts.iter().map(|p| ring_area(p)).sum();
    parts_area >= MIN_PART_COVERAGE * outline_area
        && covered_share(outline, parts) >= MIN_PART_COVERAGE
}

/// Share of an outline's outer rings that at least one of `parts` covers, measured
/// exactly along rows across it.
fn covered_share(outline: &[Vec<(f64, f64)>], parts: &[&[(f64, f64)]]) -> f64 {
    let b = Bounds::of(outline.iter().flatten());
    if b.south >= b.north || b.west >= b.east {
        return 0.0;
    }
    let rows = ((b.north - b.south) * 111_320.0 / COVERAGE_ROW_M).ceil() as usize;
    let rows = rows.clamp(COVERAGE_ROWS, MAX_COVERAGE_ROWS);
    let parts: Vec<(&[(f64, f64)], Bounds)> = parts.iter().map(|&p| (p, Bounds::of(p))).collect();
    let (mut inside, mut covered) = (0.0, 0.0);
    let (mut crossings, mut ground, mut over) = (Vec::new(), Vec::new(), Vec::new());
    for row in 0..rows {
        let lat = b.south + (row as f64 + 0.5) * (b.north - b.south) / rows as f64;
        ground.clear();
        for ring in outline {
            row_spans(ring, lat, &mut crossings, &mut ground);
        }
        merge_spans(&mut ground);
        if ground.is_empty() {
            continue;
        }
        over.clear();
        for (part, pb) in &parts {
            if (pb.south..=pb.north).contains(&lat) {
                row_spans(part, lat, &mut crossings, &mut over);
            }
        }
        merge_spans(&mut over);
        inside += ground.iter().map(|(w, e)| e - w).sum::<f64>();
        covered += overlap(&ground, &over);
    }
    if inside > 0.0 {
        covered / inside
    } else {
        0.0
    }
}

/// Appends the stretches of latitude `lat` inside `ring`, west to east, by the same
/// even-odd rule as `point_in_ring`.
fn row_spans(ring: &[(f64, f64)], lat: f64, crossings: &mut Vec<f64>, out: &mut Vec<(f64, f64)>) {
    crossings.clear();
    let mut prev = match ring.last() {
        Some(&p) => p,
        None => return,
    };
    for &(la, lo) in ring {
        let (pla, plo) = prev;
        if (la > lat) != (pla > lat) {
            crossings.push((plo - lo) * (lat - la) / (pla - la) + lo);
        }
        prev = (la, lo);
    }
    crossings.sort_unstable_by(f64::total_cmp);
    out.extend(crossings.as_chunks::<2>().0.iter().map(|&[a, b]| (a, b)));
}

/// Sorts stretches west to east and joins those that touch or overlap.
pub(crate) fn merge_spans(spans: &mut Vec<(f64, f64)>) {
    spans.sort_unstable_by(|a, b| a.0.total_cmp(&b.0));
    spans.dedup_by(|next, kept| {
        let joins = next.0 <= kept.1;
        if joins {
            kept.1 = kept.1.max(next.1);
        }
        joins
    });
}

/// Length two sorted, merged sets of stretches share.
pub(crate) fn overlap(a: &[(f64, f64)], b: &[(f64, f64)]) -> f64 {
    let (mut i, mut j, mut shared) = (0, 0, 0.0);
    while i < a.len() && j < b.len() {
        let (w, e) = (a[i].0.max(b[j].0), a[i].1.min(b[j].1));
        if e > w {
            shared += e - w;
        }
        if a[i].1 < b[j].1 {
            i += 1;
        } else {
            j += 1;
        }
    }
    shared
}

// Grid cell size (degrees) for the spatial index that buckets nearby outline bboxes.
const SUPPRESSION_GRID_CELL_DEG: f64 = 0.0005;

/// Roofs and the otherwise untyped parts mapped as open canopies.
pub(crate) fn open_roof_part(tags: &HashMap<String, String>) -> bool {
    match tags.get("building:part").map(String::as_str) {
        Some("roof" | "canopy") => true,
        Some(kind) if kind == "yes" || tags.contains_key(KIND_TAKEN_TAG) => {
            tags.get("wall").is_some_and(|wall| wall == "no")
        }
        _ => false,
    }
}

// A part covers the outline's ground footprint only if it starts at ground level.
// Elevated parts (min_height / building:min_level > 0) model raised roof/dome volumes
// that float above the ground (e.g. S3DB churches), so they can't stand in for the outline.
pub(crate) fn part_covers_ground(tags: &HashMap<String, String>) -> bool {
    // Leading number only: sign at position 0, one decimal point. So "54-60" → 54, not a parse fail.
    let leading_f64 = |s: &str| {
        let t = s.trim();
        let mut end = 0;
        let mut seen_dot = false;
        for (i, c) in t.char_indices() {
            let ok =
                c.is_ascii_digit() || (c == '.' && !seen_dot) || ((c == '-' || c == '+') && i == 0);
            if !ok {
                break;
            }
            seen_dot |= c == '.';
            end = i + c.len_utf8();
        }
        t[..end].parse::<f64>().ok()
    };
    let min_h = tags.get("min_height").and_then(|s| leading_f64(s));
    let min_lvl = tags.get("building:min_level").and_then(|s| leading_f64(s));
    min_h.unwrap_or(0.0) <= 0.0 && min_lvl.unwrap_or(0.0) <= 0.0
}

/// Prefix of the tags a part is handed from its building that other features read as well:
/// a landmark, a sign or a discovery must not find the building again on every part.
pub(crate) const OUTLINE_PREFIX: &str = "arnis:outline:";

/// Building tags a part is handed under `OUTLINE_PREFIX`.
const OUTLINE_IDENTITY_KEYS: [&str; 9] = [
    "building",
    "amenity",
    "historic",
    "castle_type",
    "heritage",
    "wikidata",
    "tourism",
    "ruins",
    "abandoned",
];

/// Building tags a part takes as they are where it has none of its own.
const OUTLINE_FABRIC_KEYS: [&str; 10] = [
    "roof:colour",
    "roof:material",
    "building:architecture",
    "architecture",
    "building:use",
    "ruins:building",
    "abandoned:building",
    "disused:building",
    "construction:building",
    "construction",
];

const COLOUR_KEYS: [&str; 2] = ["building:colour", "colour"];
const MATERIAL_KEYS: [&str; 4] = [
    "building:material",
    "building:facade:material",
    "facade:material",
    "building:cladding",
];

/// Set on a part of `building:part=yes` that took its building's type: its height is still
/// guessed as an untyped part's, so a porch does not rise to the nave.
pub(crate) const KIND_TAKEN_TAG: &str = "arnis:part_kind_taken";

/// Building types a part does not take: a stand's parts are built by the stand, and a part
/// of a canopy is not itself a roof without walls.
const KINDS_NOT_HANDED_DOWN: [&str; 5] = ["stadium", "grandstand", "bleachers", "tribune", "roof"];

/// The building's own tag `key`, else the one its outline handed down to this part.
pub(crate) fn building_tag<'a>(tags: &'a HashMap<String, String>, key: &str) -> Option<&'a str> {
    tags.get(key)
        .or_else(|| tags.get(&format!("{OUTLINE_PREFIX}{key}")))
        .map(String::as_str)
}

/// The facade material a building maps, normalised.
fn facade_material<'a>(get: impl Fn(&str) -> Option<&'a String>) -> Option<String> {
    MATERIAL_KEYS.into_iter().find_map(get).map(|m| norm_tag(m))
}

/// Whether a facade is mapped as glass; a glass cladding is not, as the generator reads it.
fn is_glass_facade(tags: &HashMap<String, String>) -> bool {
    let material = [
        "building:material",
        "building:facade:material",
        "facade:material",
    ]
    .into_iter()
    .find_map(|k| tags.get(k))
    .map(|m| norm_tag(m));
    matches!(material.as_deref(), Some("glass" | "mirror"))
}

/// What the parts of one building take from the tags it is mapped with once for all of them.
#[derive(Default)]
struct Inherited {
    /// The building's type, which a part of `building:part=yes` takes.
    kind: Option<String>,
    /// Its facade material, for a part that names none; never glass, which stays with the
    /// building, where the group's style hint carries it.
    material: Vec<(String, String)>,
    /// Its facade colour: a glass building's tint, else the shade of its material.
    colour: Vec<(String, String)>,
    /// Whether the building is glass.
    glass: bool,
    /// Tags a part takes where it has none of its own.
    rest: Vec<(String, String)>,
    /// Whether the building is mapped as not there: neither are its untyped parts.
    gone: bool,
}

impl Inherited {
    /// From the building's tag sets, the first of them deciding.
    fn of(sources: &[&HashMap<String, String>]) -> Self {
        let first = |key: &str| {
            sources
                .iter()
                .find_map(|t| t.get(key).filter(|v| !v.trim().is_empty()))
        };
        let types = || sources.iter().filter_map(|t| t.get("building"));
        let kind = types()
            .filter_map(|v| settled_kind(v))
            .find(|v| !v.is_empty() && !v.eq_ignore_ascii_case("yes"))
            .map(str::to_string);
        // A relation may say no where its outline has the type.
        let gone = types()
            .any(|v| !v.trim().eq_ignore_ascii_case("no") && settled_kind(v).is_none())
            && !types().any(|v| settled_kind(v).is_some_and(|k| !k.is_empty()));
        let mut rest = Vec::new();
        if matches!(kind.as_deref(), Some("church" | "cathedral" | "chapel")) {
            use crate::element_processing::buildings::{measured_eaves, NAVE_EAVES_TAG};
            if let Some(eaves) = sources.iter().find_map(|s| measured_eaves(s)) {
                rest.push((NAVE_EAVES_TAG.to_owned(), eaves.to_string()));
            }
        }
        for key in OUTLINE_IDENTITY_KEYS {
            let value = if key == "building" {
                kind.as_ref()
            } else {
                first(key)
            };
            if let Some(v) = value {
                rest.push((format!("{OUTLINE_PREFIX}{key}"), v.clone()));
            }
        }
        for key in OUTLINE_FABRIC_KEYS {
            if let Some(v) = first(key) {
                rest.push((key.to_string(), v.clone()));
            }
        }
        let pick = |tags: &HashMap<String, String>, keys: &[&str]| -> Vec<(String, String)> {
            keys.iter()
                .filter_map(|&k| {
                    tags.get(k)
                        .filter(|v| !v.trim().is_empty())
                        .map(|v| (k.to_string(), v.clone()))
                })
                .collect()
        };
        // The material and the colour each from the first tag set that maps one.
        let with = |keys: &[&str]| {
            sources.iter().find(|t| {
                keys.iter()
                    .any(|k| t.get(*k).is_some_and(|v| !v.trim().is_empty()))
            })
        };
        let material = with(&MATERIAL_KEYS);
        let glass = material.is_some_and(|t| is_glass_facade(t));
        Self {
            kind,
            material: material
                .filter(|_| !glass)
                .map(|t| pick(t, &MATERIAL_KEYS))
                .unwrap_or_default(),
            colour: with(&COLOUR_KEYS)
                .map(|t| pick(t, &COLOUR_KEYS))
                .unwrap_or_default(),
            glass,
            rest,
            gone,
        }
    }

    fn is_empty(&self) -> bool {
        !self.gone
            && self.kind.is_none()
            && self.material.is_empty()
            && self.colour.is_empty()
            && self.rest.is_empty()
    }

    fn apply(&self, tags: &mut HashMap<String, String>) {
        if self.gone {
            if tags.get("building:part").is_some_and(|v| v == "yes") {
                tags.remove("building:part");
            }
            return;
        }
        if let Some(kind) = self
            .kind
            .as_ref()
            .filter(|k| !KINDS_NOT_HANDED_DOWN.contains(&k.trim().to_ascii_lowercase().as_str()))
        {
            if let Some(v) = tags
                .get_mut("building:part")
                .filter(|v| v.trim().eq_ignore_ascii_case("yes"))
            {
                v.clone_from(kind);
                tags.insert(KIND_TAKEN_TAG.to_string(), "yes".to_string());
            }
        }
        let names = |keys: &[&str], tags: &HashMap<String, String>| {
            keys.iter().any(|k| tags.contains_key(*k))
        };
        let own_material = names(&MATERIAL_KEYS, tags);
        if !names(&COLOUR_KEYS, tags) {
            // A glass part takes a glass building's tint; a part of the building's material,
            // or of none, its shade.
            let takes = if self.glass {
                is_glass_facade(tags)
            } else {
                let theirs = |k: &str| {
                    self.material
                        .iter()
                        .find(|(key, _)| key == k)
                        .map(|(_, v)| v)
                };
                !own_material || facade_material(|k| tags.get(k)) == facade_material(theirs)
            };
            if takes {
                tags.extend(self.colour.iter().cloned());
            }
        }
        if !own_material {
            tags.extend(self.material.iter().cloned());
        }
        // A roof's colour and material are one: a part that maps either keeps its roof.
        let own_roof = ROOF_KEYS.iter().any(|k| tags.contains_key(*k));
        for (k, v) in &self.rest {
            if own_roof && ROOF_KEYS.contains(&k.as_str()) {
                continue;
            }
            tags.entry(k.clone()).or_insert_with(|| v.clone());
        }
    }
}

const ROOF_KEYS: [&str; 2] = ["roof:colour", "roof:material"];

/// Tags castle grounds with their size, measured on their rings before clipping cuts them.
fn mark_grounds_area(
    tags: &mut HashMap<String, String>,
    rings: impl FnOnce() -> (Vec<Vec<ProcessedNode>>, Vec<Vec<ProcessedNode>>),
) {
    use crate::element_processing::fortifications;
    if !fortifications::is_castle_grounds(tags) {
        return;
    }
    let (outer, inner) = rings();
    if let Some(area) = fortifications::grounds_area(outer, inner) {
        tags.insert(
            fortifications::GROUNDS_AREA_TAG.to_string(),
            area.to_string(),
        );
    }
}

/// The tags each building passes to its parts, which the mapper set once on its outline or
/// relation: the parts are that building and are built as it would be, bar their shape.
pub(crate) struct PartInheritance<'a> {
    part_groups: &'a PartGroups,
    relation_parts: &'a RelationPartGroups,
    groups: IdMap<Inherited>,
}

impl<'a> PartInheritance<'a> {
    fn new(
        ways: &[OsmElement],
        relations: &[OsmElement],
        part_groups: &'a PartGroups,
        relation_parts: &'a RelationPartGroups,
    ) -> Self {
        let keys: IdSet = part_groups
            .values()
            .chain(relation_parts.values())
            .map(|&s| group_key(s))
            .collect();
        let mut sources: IdMap<Vec<&HashMap<String, String>>> = IdMap::default();
        if !keys.is_empty() {
            let outline_role = |m: &OsmMember| {
                let role = m.role.trim();
                role.eq_ignore_ascii_case("outline") || role.eq_ignore_ascii_case("outer")
            };
            // A building relation's tags come first, then its outline's, then those of the
            // multipolygon building an outline ring bounds.
            let mut outline_of: IdMap<Vec<u64>> = IdMap::default();
            // Each relation's outline ways, in member order.
            let mut outlines: Vec<(u64, u64)> = Vec::new();
            let mut ring_owner: IdMap<&HashMap<String, String>> = IdMap::default();
            let mut multipolygons: IdMap<&HashMap<String, String>> = IdMap::default();
            for rel in relations {
                let Some(tags) = &rel.tags else { continue };
                if tags.get("type").map(String::as_str) == Some("multipolygon")
                    && tags.contains_key("building")
                {
                    multipolygons.insert(rel.id, tags);
                    for m in rel
                        .members
                        .iter()
                        .filter(|m| m.r#type == "way" && outline_role(m))
                    {
                        ring_owner.entry(m.r#ref).or_insert(tags);
                    }
                }
            }
            for rel in relations {
                let Some(tags) = &rel.tags else { continue };
                let key = RELATION_SEED_BIT | rel.id;
                if !keys.contains(&key) {
                    continue;
                }
                sources.entry(key).or_default().push(tags);
                for m in rel.members.iter().filter(|m| outline_role(m)) {
                    match m.r#type.as_str() {
                        "way" => {
                            outline_of.entry(m.r#ref).or_default().push(key);
                            outlines.push((key, m.r#ref));
                        }
                        "relation" => {
                            if let Some(outline) = multipolygons.get(&m.r#ref) {
                                sources.entry(key).or_default().push(outline);
                            }
                        }
                        _ => {}
                    }
                }
            }
            for w in ways {
                let Some(tags) = &w.tags else { continue };
                if keys.contains(&w.id) {
                    sources.entry(w.id).or_default().push(tags);
                }
                for &key in outline_of.get(&w.id).into_iter().flatten() {
                    sources.entry(key).or_default().push(tags);
                }
            }
            for (key, way) in outlines {
                if let Some(owner) = ring_owner.get(&way) {
                    sources.entry(key).or_default().push(owner);
                }
            }
        }
        let groups = sources
            .into_iter()
            .map(|(key, tags)| (key, Inherited::of(&tags)))
            .filter(|(_, inherited)| !inherited.is_empty())
            .collect();
        Self {
            part_groups,
            relation_parts,
            groups,
        }
    }

    fn apply(&self, seed: Option<&u64>, tags: &mut HashMap<String, String>) {
        if let Some(inherited) = seed.and_then(|&s| self.groups.get(&group_key(s))) {
            inherited.apply(tags);
        }
    }

    pub(crate) fn apply_to_way(&self, id: u64, tags: &mut HashMap<String, String>) {
        self.apply(self.part_groups.get(&id), tags);
    }

    pub(crate) fn apply_to_relation(&self, id: u64, tags: &mut HashMap<String, String>) {
        self.apply(self.relation_parts.get(&id), tags);
    }
}

fn compute_outline_suppression<E: Borrow<OsmElement>>(
    relations: &[E],
    ways: &[E],
    nodes: &[E],
    part_group: &mut PartGroups,
    relation_parts: &mut RelationPartGroups,
) -> OutlineSuppression {
    let is_outline = |r: &str| r.eq_ignore_ascii_case("outline") || r.eq_ignore_ascii_case("outer");

    let mut needed_ways: IdSet = IdSet::default();
    for rel in elements(relations) {
        let Some(tags) = &rel.tags else { continue };
        if tags.get("type").map(|t| t.as_str()) != Some("building") {
            continue;
        }
        for m in &rel.members {
            let r = m.role.trim();
            if m.r#type == "way" && (r.eq_ignore_ascii_case("part") || is_outline(r)) {
                needed_ways.insert(m.r#ref);
            }
        }
    }
    if needed_ways.is_empty() {
        return HashSet::new();
    }

    // Single pass over member ways: geometry (way_nodes) plus style hint (way_hint,
    // so the group seed carries the building's decision).
    let mut way_nodes: IdMap<&Vec<u64>> = IdMap::default();
    let mut way_hint: IdMap<StyleHint> = IdMap::default();
    let mut way_year: IdMap<i32> = IdMap::default();
    let mut way_ground: IdMap<bool> = IdMap::default();
    let mut housing_ways: IdSet = IdSet::default();
    let mut tagged_parts: IdSet = IdSet::default();
    let mut way_height: IdMap<f64> = IdMap::default();
    for w in elements(ways).filter(|w| needed_ways.contains(&w.id)) {
        if let Some(ns) = w.nodes.as_ref() {
            way_nodes.insert(w.id, ns);
        }
        if let Some(t) = w.tags.as_ref() {
            if t.get("building:part")
                .is_some_and(|v| !v.eq_ignore_ascii_case("no"))
            {
                tagged_parts.insert(w.id);
            }
            if let Some(h) = t.get("height").and_then(|h| parse_length_m(h)) {
                way_height.insert(w.id, h);
            }
            way_hint.insert(w.id, building_style_hint(t));
            if let Some(y) = year_for_parts(t) {
                way_year.insert(w.id, y);
            }
            way_ground.insert(w.id, part_covers_ground(t));
            if is_housing_type(t) {
                housing_ways.insert(w.id);
            }
        }
    }
    let mut needed_nodes: IdSet = IdSet::default();
    for ns in way_nodes.values() {
        needed_nodes.extend(ns.iter().copied());
    }
    let node_ll: IdMap<(f64, f64)> = elements(nodes)
        .filter(|n| needed_nodes.contains(&n.id))
        .filter_map(|n| Some((n.id, (n.lat?, n.lon?))))
        .collect();

    // A member way's ring of (lat, lon), when it has enough nodes to enclose anything.
    let way_ring = |way_ref: u64| -> Option<Vec<(f64, f64)>> {
        let pts: Vec<(f64, f64)> = way_nodes
            .get(&way_ref)?
            .iter()
            .filter_map(|id| node_ll.get(id).copied())
            .collect();
        (pts.len() >= 3).then_some(pts)
    };

    // A building relation may give as its outline the outer ring of a multipolygon building,
    // and that multipolygon carries the building's tags: Philadelphia City Hall's listing and
    // type sit on it, not on the relation of its parts.
    let mut ring_owner: IdMap<&HashMap<String, String>> = IdMap::default();
    // So may a multipolygon building given as the outline itself.
    let mut multipolygons: IdMap<&HashMap<String, String>> = IdMap::default();
    for rel in elements(relations) {
        let Some(tags) = &rel.tags else { continue };
        if tags.get("type").map(|t| t.as_str()) != Some("multipolygon")
            || !tags.contains_key("building")
        {
            continue;
        }
        multipolygons.insert(rel.id, tags);
        for m in rel.members.iter().filter(|m| m.r#type == "way") {
            if is_outline(m.role.trim()) {
                ring_owner.entry(m.r#ref).or_insert(tags);
            }
        }
    }

    let mut suppressed: OutlineSuppression = HashSet::new();
    for rel in elements(relations) {
        let Some(tags) = &rel.tags else { continue };
        if tags.get("type").map(|t| t.as_str()) != Some("building") {
            continue;
        }
        let owner = rel
            .members
            .iter()
            .filter(|m| is_outline(m.role.trim()))
            .find_map(|m| match m.r#type.as_str() {
                "way" => ring_owner.get(&m.r#ref).copied(),
                "relation" => multipolygons.get(&m.r#ref).copied(),
                _ => None,
            });

        // Style decision lives on the relation, any of its member ways, or the
        // multipolygon its outline bounds.
        let mut rel_hint = building_style_hint(tags);
        if rel_hint == StyleHint::None {
            rel_hint = rel
                .members
                .iter()
                .filter_map(|m| way_hint.get(&m.r#ref).copied())
                .find(|h| *h != StyleHint::None)
                .or_else(|| owner.map(building_style_hint))
                .unwrap_or(StyleHint::None);
        }
        // So does its date, which the outline usually carries alone.
        let rel_year = year_for_parts(tags)
            .or_else(|| {
                rel.members
                    .iter()
                    .filter(|m| is_outline(m.role.trim()))
                    .find_map(|m| way_year.get(&m.r#ref).copied())
            })
            .or_else(|| owner.and_then(year_for_parts));

        // Housing when the relation or its outline says so.
        let housing = is_housing_type(tags)
            || owner.is_some_and(is_housing_type)
            || rel.members.iter().any(|m| {
                is_outline(m.role.trim()) && m.r#type == "way" && housing_ways.contains(&m.r#ref)
            });

        let group_seed = seed_with_residential_mark(
            seed_with_year(
                seed_with_hint(RELATION_SEED_BIT | rel.id, rel_hint),
                rel_year,
            ),
            housing,
        );
        // Sub-relation parts carry no way geometry here, so they skip the coverage gate.
        let mut has_part = false;
        let mut has_relation_part = false;
        let mut tallest_part: Option<f64> = None;
        let mut part_rings: Vec<Vec<(f64, f64)>> = Vec::new();
        for m in &rel.members {
            if !m.role.trim().eq_ignore_ascii_case("part") {
                continue;
            }
            has_part = true;
            match m.r#type.as_str() {
                "relation" => {
                    has_relation_part = true;
                    relation_parts.insert(m.r#ref, group_seed);
                }
                "way" => {
                    if way_ground.get(&m.r#ref).copied().unwrap_or(true) {
                        part_rings.extend(way_ring(m.r#ref));
                    }
                    if let Some(&h) = way_height.get(&m.r#ref) {
                        tallest_part = Some(tallest_part.map_or(h, |t: f64| t.max(h)));
                    }
                    part_group.insert(m.r#ref, group_seed);
                }
                _ => {}
            }
        }
        if !has_part {
            continue;
        }
        let parts: Vec<&[(f64, f64)]> = part_rings.iter().map(Vec::as_slice).collect();

        for m in &rel.members {
            let r = m.role.trim();
            if !is_outline(r) {
                continue;
            }
            let kind: &'static str = match m.r#type.as_str() {
                "way" => "way",
                "relation" => "relation",
                _ => continue,
            };

            // An outline tagged as a part is one, often the podium the towers stand on,
            // as the spatial pass takes such a way too, and it takes the towers' style.
            // One as tall as the tallest part is the whole building, not a podium.
            if kind == "way" && tagged_parts.contains(&m.r#ref) {
                let podium = match (way_height.get(&m.r#ref), tallest_part) {
                    (Some(&h), Some(t)) => h < t,
                    _ => true,
                };
                if podium {
                    part_group.insert(m.r#ref, group_seed);
                    continue;
                }
            }
            // Keep the outline when the parts are too sparse to stand in for it.
            if kind == "way" && !has_relation_part {
                if let Some(outline) = way_ring(m.r#ref).filter(|r| ring_area(r) > 0.0) {
                    if !parts_cover(&[outline], &parts) {
                        continue;
                    }
                }
            }

            suppressed.insert((kind, m.r#ref));
        }
    }
    suppressed
}

// Shoelace area of a closed lat/lon ring; lon scaled by cos(lat) so only the ratio matters.
fn ring_area(r: &[(f64, f64)]) -> f64 {
    if r.len() < 3 {
        return 0.0;
    }
    let lon_scale = r[0].0.to_radians().cos();
    let mut a = 0.0;
    for i in 0..r.len() {
        let (lat_a, lon_a) = r[i];
        let (lat_b, lon_b) = r[(i + 1) % r.len()];
        a += (lon_a * lat_b - lon_b * lat_a) * lon_scale;
    }
    (a / 2.0).abs()
}

/// Suppresses building:part ways whose centre lies inside a ride `attractions` draws
/// whole, and keeps the ride's own outline.
fn suppress_ride_parts<E: Borrow<OsmElement>>(
    ways: &[E],
    nodes: &[E],
    suppressed: &mut OutlineSuppression,
) {
    use crate::element_processing::attractions;
    let rides: Vec<&OsmElement> = elements(ways)
        .filter(|w| w.tags.as_ref().is_some_and(attractions::replaces_parts))
        .collect();
    if rides.is_empty() {
        return;
    }
    for w in &rides {
        suppressed.remove(&("way", w.id));
    }
    let is_part = |tags: &HashMap<String, String>| {
        tags.get("building:part")
            .is_some_and(|v| !v.eq_ignore_ascii_case("no"))
            && !attractions::claims(tags)
    };
    let parts: Vec<&OsmElement> = elements(ways)
        .filter(|w| w.tags.as_ref().is_some_and(is_part))
        .collect();
    if parts.is_empty() {
        return;
    }
    // Only the rides' and parts' own nodes, not every node in the area.
    let wanted: IdSet = rides
        .iter()
        .chain(&parts)
        .flat_map(|w| w.nodes.iter().flatten().copied())
        .collect();
    let coords: IdMap<(f64, f64)> = elements(nodes)
        .filter(|n| wanted.contains(&n.id))
        .filter_map(|n| Some((n.id, (n.lat?, n.lon?))))
        .collect();
    let ring = |w: &OsmElement| -> Vec<(f64, f64)> {
        w.nodes
            .iter()
            .flatten()
            .filter_map(|id| coords.get(id).copied())
            .collect()
    };
    let outlines: Vec<Vec<(f64, f64)>> = rides
        .iter()
        .map(|w| ring(w))
        .filter(|r| r.len() >= 4)
        .collect();
    for w in parts {
        let pts = ring(w);
        if pts.is_empty() {
            continue;
        }
        let n = pts.len() as f64;
        let lat = pts.iter().map(|p| p.0).sum::<f64>() / n;
        let lon = pts.iter().map(|p| p.1).sum::<f64>() / n;
        if outlines.iter().any(|o| point_in_ring(lat, lon, o)) {
            suppressed.insert(("way", w.id));
        }
    }
}

// Ray-cast point-in-polygon test on a lat/lon ring.
pub(crate) fn point_in_ring(lat: f64, lon: f64, r: &[(f64, f64)]) -> bool {
    let n = r.len();
    if n < 3 {
        return false;
    }
    let mut inside = false;
    let mut j = n - 1;
    for i in 0..n {
        let (yi, xi) = r[i];
        let (yj, xj) = r[j];
        if (yi > lat) != (yj > lat) && lon < (xj - xi) * (lat - yi) / (yj - yi) + xi {
            inside = !inside;
        }
        j = i;
    }
    inside
}

/// Stitches way segments (each a node-id sequence) into closed rings of (lat,lon) points by
/// matching shared endpoint node ids. A multipolygon outer boundary is frequently split across
/// several member ways (e.g. an ellipse mapped as 4 arcs), so segments must be joined before
/// their area/containment can be measured. Segments that never close into a ring, or whose
/// nodes lack coordinates, are dropped (degenerate geometry is skipped, never panics).
pub(crate) fn stitch_rings(
    segments: Vec<Vec<u64>>,
    node_ll: &IdMap<(f64, f64)>,
) -> Vec<Vec<(f64, f64)>> {
    let mut open: Vec<Vec<u64>> = segments.into_iter().filter(|s| s.len() >= 2).collect();
    let mut rings: Vec<Vec<(f64, f64)>> = Vec::new();

    while let Some(mut ring) = open.pop() {
        // Grow this ring by attaching segments at either end until it closes or stalls.
        // `ring` is never empty here, so the pattern always binds; we exit via the breaks below.
        while let (Some(&head), Some(&tail)) = (ring.first(), ring.last()) {
            if ring.len() >= 4 && head == tail {
                break; // closed ring
            }
            // Find a remaining segment that shares an endpoint node with either ring end.
            let Some(i) = open.iter().position(|seg| match (seg.first(), seg.last()) {
                (Some(&sf), Some(&sl)) => sf == tail || sl == tail || sf == head || sl == head,
                _ => false,
            }) else {
                break; // nothing connects: leave this ring open (it will be discarded)
            };
            let seg = open.swap_remove(i);
            let (sf, sl) = (seg[0], seg[seg.len() - 1]);
            if sf == tail {
                ring.extend(seg.into_iter().skip(1)); // drop the shared node
            } else if sl == tail {
                let mut s = seg;
                s.reverse();
                ring.extend(s.into_iter().skip(1));
            } else if sl == head {
                let mut s = seg;
                s.pop(); // drop the shared node
                s.extend(ring);
                ring = s;
            } else {
                // sf == head
                let mut s = seg;
                s.reverse();
                s.pop();
                s.extend(ring);
                ring = s;
            }
        }

        if ring.len() >= 4 && ring.first() == ring.last() {
            let pts: Vec<(f64, f64)> = ring
                .iter()
                .filter_map(|id| node_ll.get(id).copied())
                .collect();
            // A closed node ring may still lose points if some node lacked coordinates.
            if pts.len() >= 4 {
                rings.push(pts);
            }
        }
    }
    rings
}

#[cfg(test)]
fn compute_spatial_part_suppression<E: Borrow<OsmElement>>(
    ways: &[E],
    nodes: &[E],
    relation_ways: &IdSet,
    part_group: &mut PartGroups,
) -> OutlineSuppression {
    spatial_part_suppression(
        ways,
        nodes,
        &[],
        relation_ways,
        part_group,
        &mut RelationPartGroups::new(),
    )
}

/// Suppresses relation-less S3DB outlines: a building polygon that spatially contains building:part polygons.
/// Ways in `relation_ways` belong to a type=building relation and are judged by the relation pass instead.
/// The parts are its part ways and the multipolygon parts no building relation lists.
fn spatial_part_suppression<E: Borrow<OsmElement>>(
    ways: &[E],
    nodes: &[E],
    relations: &[E],
    relation_ways: &IdSet,
    part_group: &mut PartGroups,
    relation_parts: &mut RelationPartGroups,
) -> OutlineSuppression {
    let is_part = |tags: &HashMap<String, String>| {
        tags.get("building:part")
            .is_some_and(|v| !v.eq_ignore_ascii_case("no"))
    };
    let listed: IdSet = elements(relations)
        .filter(|r| {
            r.tags
                .as_ref()
                .is_some_and(|t| t.get("type").is_some_and(|t| t == "building"))
        })
        .flat_map(|r| &r.members)
        .filter(|m| m.r#type == "relation" && m.role.trim().eq_ignore_ascii_case("part"))
        .map(|m| m.r#ref)
        .collect();
    // Each such part relation, its outer member ways, whether it stands on the ground and
    // its own style.
    let part_relations: Vec<(u64, Vec<u64>, bool, StyleHint)> = elements(relations)
        .filter_map(|r| {
            let tags = r.tags.as_ref()?;
            let wanted = tags.get("type").is_some_and(|t| t == "multipolygon")
                && is_part(tags)
                && !crate::element_processing::buildings::is_underground_building(tags)
                && !listed.contains(&r.id);
            let outers = r
                .members
                .iter()
                .filter(|m| {
                    let role = m.role.trim();
                    m.r#type == "way"
                        && (role.eq_ignore_ascii_case("outer")
                            || role.eq_ignore_ascii_case("outline"))
                })
                .map(|m| m.r#ref)
                .collect();
            wanted.then(|| {
                (
                    r.id,
                    outers,
                    part_covers_ground(tags),
                    building_style_hint(tags),
                )
            })
        })
        .collect();
    let member_ways: IdSet = part_relations
        .iter()
        .flat_map(|(_, ws, _, _)| ws.iter().copied())
        .collect();
    let mut member_nodes: IdMap<&Vec<u64>> = IdMap::default();

    // split building ways into candidate outlines and parts
    let mut outline_ids: Vec<u64> = Vec::new();
    let mut part_ids: Vec<u64> = Vec::new();
    let mut way_nodes: IdMap<&Vec<u64>> = IdMap::default();
    let mut way_hint: IdMap<StyleHint> = IdMap::default();
    let mut way_year: IdMap<i32> = IdMap::default();
    let mut way_ground: IdMap<bool> = IdMap::default();
    let mut housing_outlines: IdSet = IdSet::default();
    let mut needed_nodes: IdSet = IdSet::default();
    for w in elements(ways) {
        if let Some(ns) = w.nodes.as_ref().filter(|_| member_ways.contains(&w.id)) {
            member_nodes.insert(w.id, ns);
            needed_nodes.extend(ns.iter().copied());
        }
        if relation_ways.contains(&w.id) {
            continue;
        }
        let (Some(tags), Some(ns)) = (&w.tags, &w.nodes) else {
            continue;
        };
        // need a closed ring (first node repeated as last)
        if ns.len() < 4 || ns.first() != ns.last() {
            continue;
        }
        if is_part(tags) {
            part_ids.push(w.id);
        } else if tags.contains_key("building") {
            outline_ids.push(w.id);
            if is_housing_type(tags) {
                housing_outlines.insert(w.id);
            }
        } else {
            continue;
        }
        way_nodes.insert(w.id, ns);
        way_hint.insert(w.id, building_style_hint(tags));
        if let Some(y) = year_for_parts(tags) {
            way_year.insert(w.id, y);
        }
        way_ground.insert(w.id, part_covers_ground(tags));
        needed_nodes.extend(ns.iter().copied());
    }
    if outline_ids.is_empty() || (part_ids.is_empty() && part_relations.is_empty()) {
        return HashSet::new();
    }

    let node_ll: IdMap<(f64, f64)> = elements(nodes)
        .filter(|n| needed_nodes.contains(&n.id))
        .filter_map(|n| Some((n.id, (n.lat?, n.lon?))))
        .collect();

    let ring = |id: u64| -> Vec<(f64, f64)> {
        way_nodes
            .get(&id)
            .map(|ids| ids.iter().filter_map(|i| node_ll.get(i).copied()).collect())
            .unwrap_or_default()
    };

    // area (shoelace) and point_in_ring are shared module-level helpers (see above).

    struct OutlineGeom {
        id: u64,
        ring: Vec<(f64, f64)>,
        area: f64,
    }

    // grid of outline bboxes so each part only tests nearby outlines
    let cell = |lat: f64, lon: f64| {
        (
            (lat / SUPPRESSION_GRID_CELL_DEG).floor() as i64,
            (lon / SUPPRESSION_GRID_CELL_DEG).floor() as i64,
        )
    };

    let mut geoms: Vec<OutlineGeom> = Vec::new();
    let mut grid: HashMap<(i64, i64), Vec<usize>> = HashMap::new();
    for id in outline_ids {
        let r = ring(id);
        let a = ring_area(&r);
        if a <= 0.0 {
            continue;
        }
        let b = Bounds::of(&r);
        let gi = geoms.len();
        let (c0a, c0o) = cell(b.south, b.west);
        let (c1a, c1o) = cell(b.north, b.east);
        for ca in c0a..=c1a {
            for co in c0o..=c1o {
                grid.entry((ca, co)).or_default().push(gi);
            }
        }
        geoms.push(OutlineGeom {
            id,
            ring: r,
            area: a,
        });
    }

    // The seed the parts of outline `gi` share, of its style or else the part's own.
    let seed_of = |gi: usize, own: StyleHint| {
        let id = geoms[gi].id;
        let mut hint = way_hint.get(&id).copied().unwrap_or(StyleHint::None);
        if hint == StyleHint::None {
            hint = own;
        }
        seed_with_residential_mark(
            seed_with_year(seed_with_hint(id, hint), way_year.get(&id).copied()),
            housing_outlines.contains(&id),
        )
    };
    // The smallest outline containing a point (tie-break min id), and every one containing it.
    let containing = |lat: f64, lon: f64| -> (Option<usize>, Vec<usize>) {
        let mut all = Vec::new();
        let mut best: Option<usize> = None;
        for &gi in grid.get(&cell(lat, lon)).into_iter().flatten() {
            if point_in_ring(lat, lon, &geoms[gi].ring) {
                all.push(gi);
                best = Some(match best {
                    Some(b) if (geoms[b].area, geoms[b].id) <= (geoms[gi].area, geoms[gi].id) => b,
                    _ => gi,
                });
            }
        }
        (best, all)
    };

    // credit each part to every outline containing its centroid
    let part_rings: Vec<Vec<(f64, f64)>> = part_ids.iter().map(|&pid| ring(pid)).collect();
    type PartRings = (u64, Vec<Vec<(f64, f64)>>, bool, StyleHint);
    let relation_rings: Vec<PartRings> = part_relations
        .into_iter()
        .filter_map(|(id, outers, ground, hint)| {
            let segments = outers
                .iter()
                .filter_map(|w| member_nodes.get(w).map(|ns| (*ns).clone()))
                .collect();
            let rings = stitch_rings(segments, &node_ll);
            let area: f64 = rings.iter().map(|r| ring_area(r)).sum();
            (area > 0.0).then_some((id, rings, ground, hint))
        })
        .collect();
    let mut covered: HashMap<usize, Vec<&[(f64, f64)]>> = HashMap::new();
    for (id, rings, ground, hint) in &relation_rings {
        // The largest ring places the part: the mean of rings apart can fall between them.
        let Some(main_ring) = rings
            .iter()
            .max_by(|a, b| ring_area(a).total_cmp(&ring_area(b)))
        else {
            continue;
        };
        let n = main_ring.len() as f64;
        let (sla, slo) = main_ring
            .iter()
            .fold((0.0, 0.0), |(a, o), &(la, lo)| (a + la, o + lo));
        let (best, all) = containing(sla / n, slo / n);
        if *ground {
            for gi in all {
                covered
                    .entry(gi)
                    .or_default()
                    .extend(rings.iter().map(Vec::as_slice));
            }
        }
        if let Some(gi) = best {
            relation_parts
                .entry(*id)
                .or_insert_with(|| seed_of(gi, *hint));
        }
    }
    for (&pid, r) in part_ids.iter().zip(&part_rings) {
        if ring_area(r) <= 0.0 {
            continue;
        }
        let (mut sla, mut slo) = (0.0, 0.0);
        for &(la, lo) in r {
            sla += la;
            slo += lo;
        }
        let (cla, clo) = (sla / r.len() as f64, slo / r.len() as f64);
        let ground = way_ground.get(&pid).copied().unwrap_or(true);
        // smallest containing outline (tie-break min id) is the part's building
        let (best, all) = containing(cla, clo);
        if ground {
            for gi in all {
                covered.entry(gi).or_default().push(r);
            }
        }
        if let Some(gi) = best {
            // prefer the outline's style, fall back to the part's own tags
            let own = way_hint.get(&pid).copied().unwrap_or(StyleHint::None);
            part_group.insert(pid, seed_of(gi, own));
        }
    }

    let mut suppressed: OutlineSuppression = HashSet::new();
    for (gi, parts) in covered {
        let g = &geoms[gi];
        if parts_cover(std::slice::from_ref(&g.ring), &parts) {
            suppressed.insert(("way", g.id));
        }
    }
    suppressed
}

/// Suppresses S3DB outlines expressed as MULTIPOLYGON RELATIONS: a building relation whose
/// ground footprint is spatially covered (>= MIN_PART_COVERAGE) by independent building:part
/// RELATIONS, each of which still renders on its own via the relation path. Mirrors
/// `compute_spatial_part_suppression` but sources footprints from relations rather than
/// closed ways.
///
/// Two relation specifics drive the extra work here:
///   * A relation's outer boundary is frequently SPLIT across several member ways (the
///     Colosseum ellipse = 4 outer arcs, #1191), so the segments are stitched into closed rings
///     before area/containment (see `stitch_rings`). Inner rings are ignored: gross outer
///     area biases safely toward suppressing a genuinely covered outline, matching the
///     way-based pass.
///   * Association is SPATIAL (part centroid inside the outline footprint), never membership:
///     the parts are separate relations or closed ways, not members of the outline relation,
///     so the membership pass (`compute_outline_suppression`) never links them.
///
/// A building:part WAY is credited too, as long as it does not stand in one of the outline's
/// courtyards, and joins the group of the smallest outline it stands in, so it takes the
/// building's date, style and storey height as the parts of an outline way do.
#[cfg(test)]
fn compute_spatial_relation_part_suppression(
    relations: &[OsmElement],
    ways: &[OsmElement],
    nodes: &[OsmElement],
) -> OutlineSuppression {
    spatial_relation_part_suppression(
        relations,
        ways,
        nodes,
        &mut PartGroups::new(),
        &mut RelationPartGroups::new(),
    )
}

fn spatial_relation_part_suppression<E: Borrow<OsmElement>>(
    relations: &[E],
    ways: &[E],
    nodes: &[E],
    part_group: &mut PartGroups,
    relation_parts: &mut RelationPartGroups,
) -> OutlineSuppression {
    let is_part = |tags: &HashMap<String, String>| {
        tags.get("building:part")
            .is_some_and(|v| !v.eq_ignore_ascii_case("no"))
    };
    // Only relations the parser actually turns into a ProcessedElement::Relation can render.
    // Anything else must be ignored here: crediting a part that will never be drawn could
    // suppress an outline and leave the building missing entirely.
    // Keep this in sync with the relation type filter in `parse_osm_data`.
    let is_renderable = |tags: &HashMap<String, String>| {
        matches!(
            tags.get("type").map(|t| t.as_str()),
            Some("multipolygon") | Some("building")
        )
    };
    // A relation's footprint is bounded by its outer/outline member ways; inner rings (holes)
    // and non-boundary roles are excluded.
    let is_outer_role =
        |r: &str| r.eq_ignore_ascii_case("outer") || r.eq_ignore_ascii_case("outline");
    let is_inner_role = |r: &str| r.eq_ignore_ascii_case("inner");

    // Resolve only the geometry we need: the outer member ways of every building /
    // building:part relation, plus the nodes those ways reference.
    let mut needed_ways: IdSet = IdSet::default();
    for rel in elements(relations) {
        let Some(tags) = &rel.tags else { continue };
        if !is_renderable(tags) || !(tags.contains_key("building") || is_part(tags)) {
            continue;
        }
        for m in &rel.members {
            let role = m.role.trim();
            if m.r#type == "way" && (is_outer_role(role) || is_inner_role(role)) {
                needed_ways.insert(m.r#ref);
            }
        }
    }
    if needed_ways.is_empty() {
        return HashSet::new();
    }
    // Closed building:part ways above ground: the wings of a courtyard block are drawn as
    // often as part ways as as part relations.
    let part_ways: Vec<&OsmElement> = elements(ways)
        .filter(|w| {
            w.tags.as_ref().is_some_and(|t| {
                is_part(t) && !crate::element_processing::buildings::is_underground_building(t)
            }) && w
                .nodes
                .as_ref()
                .is_some_and(|ns| ns.len() >= 4 && ns.first() == ns.last())
        })
        .collect();

    let mut way_nodes: IdMap<&Vec<u64>> = IdMap::default();
    let mut needed_nodes: IdSet = IdSet::default();
    for w in elements(ways).filter(|w| needed_ways.contains(&w.id)) {
        if let Some(ns) = w.nodes.as_ref() {
            way_nodes.insert(w.id, ns);
            needed_nodes.extend(ns.iter().copied());
        }
    }
    for w in &part_ways {
        if let Some(ns) = w.nodes.as_ref() {
            needed_nodes.extend(ns.iter().copied());
        }
    }
    let node_ll: IdMap<(f64, f64)> = elements(nodes)
        .filter(|n| needed_nodes.contains(&n.id))
        .filter_map(|n| Some((n.id, (n.lat?, n.lon?))))
        .collect();

    // Stitch a relation's outer (or inner) member ways into closed rings of (lat,lon).
    let rel_rings = |rel: &OsmElement, inner: bool| -> Vec<Vec<(f64, f64)>> {
        let segments: Vec<Vec<u64>> = rel
            .members
            .iter()
            .filter(|m| {
                let role = m.role.trim();
                m.r#type == "way"
                    && if inner {
                        is_inner_role(role)
                    } else {
                        is_outer_role(role)
                    }
            })
            .filter_map(|m| way_nodes.get(&m.r#ref).map(|ns| (*ns).clone()))
            .collect();
        stitch_rings(segments, &node_ll)
    };

    struct RelOutline {
        id: u64,
        rings: Vec<Vec<(f64, f64)>>,
        holes: Vec<Vec<(f64, f64)>>,
        area: f64,
        seed: u64,
    }
    struct RelPart {
        rings: Vec<Vec<(f64, f64)>>,
        centroid: (f64, f64),
        ground: bool,
        /// Set for a building:part way, which joins its outline's group.
        way: Option<u64>,
        /// Set for a building:part relation no type=building relation lists.
        relation: Option<u64>,
    }

    // The membership pass already judged the part relations a type=building relation lists.
    let listed_parts: IdSet = elements(relations)
        .filter(|r| {
            r.tags
                .as_ref()
                .is_some_and(|t| t.get("type").is_some_and(|t| t == "building"))
        })
        .flat_map(|r| &r.members)
        .filter(|m| m.r#type == "relation" && m.role.trim().eq_ignore_ascii_case("part"))
        .map(|m| m.r#ref)
        .collect();
    // Classify each relation and assemble its footprint. building:part=no marks the OUTLINE
    // (not a part, e.g. the Colosseum outline); an outline candidate carries `building` and is
    // not itself a part.
    let mut outlines: Vec<RelOutline> = Vec::new();
    let mut parts: Vec<RelPart> = Vec::new();
    for rel in elements(relations) {
        let Some(tags) = &rel.tags else { continue };
        if !is_renderable(tags) {
            continue;
        }
        let part = is_part(tags);
        let outline = !part && tags.contains_key("building");
        if !part && !outline {
            continue;
        }
        let rings = rel_rings(rel, false);
        let area: f64 = rings.iter().map(|r| ring_area(r)).sum();
        if area <= 0.0 {
            continue; // no closed ring could be assembled (degenerate/open geometry): skip
        }
        if outline {
            // The seed the parts of an outline way get from it, keyed by the relation.
            let seed = seed_with_residential_mark(
                seed_with_year(
                    seed_with_hint(RELATION_SEED_BIT | rel.id, building_style_hint(tags)),
                    year_for_parts(tags),
                ),
                is_housing_type(tags),
            );
            outlines.push(RelOutline {
                id: rel.id,
                rings,
                holes: rel_rings(rel, true),
                area,
                seed,
            });
        } else {
            // Gross outer area; centroid = vertex average over all assembled rings. The
            // closing node is counted (first == last), matching the way-based pass exactly.
            let (mut sla, mut slo, mut cnt) = (0.0, 0.0, 0usize);
            for ring in &rings {
                for &(la, lo) in ring {
                    sla += la;
                    slo += lo;
                    cnt += 1;
                }
            }
            if cnt == 0 {
                continue;
            }
            parts.push(RelPart {
                rings,
                centroid: (sla / cnt as f64, slo / cnt as f64),
                ground: part_covers_ground(tags),
                way: None,
                relation: (!listed_parts.contains(&rel.id)).then_some(rel.id),
            });
        }
    }
    for w in &part_ways {
        let (Some(tags), Some(ns)) = (&w.tags, &w.nodes) else {
            continue;
        };
        let ring: Vec<(f64, f64)> = ns.iter().filter_map(|i| node_ll.get(i).copied()).collect();
        if ring_area(&ring) <= 0.0 || ring.is_empty() {
            continue;
        }
        let (sla, slo) = ring
            .iter()
            .fold((0.0, 0.0), |(a, o), &(la, lo)| (a + la, o + lo));
        let centroid = (sla / ring.len() as f64, slo / ring.len() as f64);
        parts.push(RelPart {
            rings: vec![ring],
            centroid,
            ground: part_covers_ground(tags),
            way: Some(w.id),
            relation: None,
        });
    }
    if outlines.is_empty() || parts.is_empty() {
        return HashSet::new();
    }

    // grid of outline bboxes so each part only tests nearby outlines
    let cell = |lat: f64, lon: f64| {
        (
            (lat / SUPPRESSION_GRID_CELL_DEG).floor() as i64,
            (lon / SUPPRESSION_GRID_CELL_DEG).floor() as i64,
        )
    };

    let mut grid: HashMap<(i64, i64), Vec<usize>> = HashMap::new();
    for (gi, g) in outlines.iter().enumerate() {
        let (mut min_la, mut min_lo, mut max_la, mut max_lo) =
            (f64::MAX, f64::MAX, f64::MIN, f64::MIN);
        for ring in &g.rings {
            for &(la, lo) in ring {
                min_la = min_la.min(la);
                max_la = max_la.max(la);
                min_lo = min_lo.min(lo);
                max_lo = max_lo.max(lo);
            }
        }
        let (c0a, c0o) = cell(min_la, min_lo);
        let (c1a, c1o) = cell(max_la, max_lo);
        for ca in c0a..=c1a {
            for co in c0o..=c1o {
                grid.entry((ca, co)).or_default().push(gi);
            }
        }
    }

    // Credit each ground-level part to every outline whose footprint contains the part
    // centroid (matches the way-based pass, which credits every containing outline).
    let mut covered: HashMap<usize, Vec<&[(f64, f64)]>> = HashMap::new();
    for p in &parts {
        let (cla, clo) = p.centroid;
        let Some(cands) = grid.get(&cell(cla, clo)) else {
            continue;
        };
        // The smallest outline a part way stands in (tie-break min id) is its building.
        let mut best: Option<usize> = None;
        for &gi in cands {
            let g = &outlines[gi];
            if !g.rings.iter().any(|r| point_in_ring(cla, clo, r)) {
                continue;
            }
            // A part way in a courtyard is a building of its own there, not the block.
            if p.way.is_some() && g.holes.iter().any(|r| point_in_ring(cla, clo, r)) {
                continue;
            }
            // Elevated parts (min_height / building:min_level > 0) model raised roof/dome
            // volumes that float above the ground, so they can't stand in for the ground
            // footprint.
            if p.ground {
                covered
                    .entry(gi)
                    .or_default()
                    .extend(p.rings.iter().map(Vec::as_slice));
            }
            best = Some(match best {
                Some(b) if (outlines[b].area, outlines[b].id) <= (g.area, g.id) => b,
                _ => gi,
            });
        }
        // A building:part RELATION renders via the relation arm and carries its own tags, so
        // only part ways are grouped; a group set by an earlier pass stays.
        if let (Some(pid), Some(gi)) = (p.way, best) {
            part_group.entry(pid).or_insert(outlines[gi].seed);
        }
        // A part relation joins its building's group too, as the part ways do.
        if let (Some(rid), Some(gi)) = (p.relation, best) {
            relation_parts.entry(rid).or_insert(outlines[gi].seed);
        }
    }

    let mut suppressed: OutlineSuppression = HashSet::new();
    for (gi, parts) in covered {
        let g = &outlines[gi];
        if parts_cover(&g.rings, &parts) {
            suppressed.insert(("relation", g.id));
        }
    }
    suppressed
}

/// Metres a building or part rises to by its `height`, else by its storeys as parts are built.
fn mapped_top(tags: &HashMap<String, String>, storey: f64) -> Option<f64> {
    tags.get("height")
        .and_then(|h| parse_length_m(h))
        .or_else(|| {
            tags.get("building:levels")
                .and_then(|l| l.trim().parse::<f64>().ok())
                .map(|l| storeys_m(l, storey))
        })
        .filter(|m| m.is_finite() && *m > 0.0)
}

/// Metres of `storeys` on the raised ground floor, as parts are built and lifted.
fn storeys_m(storeys: f64, storey: f64) -> f64 {
    storeys * storey + 2.0
}

/// Storey height of the parts of a building: a housing block's are lower.
fn part_storey_m(outline: &HashMap<String, String>) -> f64 {
    if is_housing_type(outline) {
        3.0
    } else {
        4.0
    }
}

/// A raised part sets the storeys under it when it covers this share of its outline.
const PODIUM_PART_SHARE: f64 = 0.25;

/// Parts smaller than this share of their outline do not count for its height.
const MINOR_PART_SHARE: f64 = 0.05;

/// A raised part larger than its outline by more than this, as a canopy over a kiosk, stands
/// over it rather than on it.
const PART_FIT: f64 = 1.25;

/// On an outline kept beside its parts, the top an Overture height for it must stay under.
pub(crate) const PARTS_TOP_TAG: &str = "arnis:parts_top";

/// Lowers each outline kept beside its parts where it would stand over them and hide them, and
/// gives the `PARTS_TOP_TAG` value of each outline of no height of its own.
fn lower_outlines_under_parts(
    ways: &mut [OsmElement],
    nodes: &[OsmElement],
    relations: &[OsmElement],
    suppressed: &OutlineSuppression,
    part_groups: &PartGroups,
) -> IdMap<String> {
    let mut tops = IdMap::default();
    use crate::element_processing::buildings::is_underground_building;
    let mut outline_ids: Vec<usize> = Vec::new();
    let mut part_ids: Vec<usize> = Vec::new();
    for (i, w) in ways.iter().enumerate() {
        let (Some(tags), Some(ns)) = (&w.tags, &w.nodes) else {
            continue;
        };
        if ns.len() < 4 || ns.first() != ns.last() || is_underground_building(tags) {
            continue;
        }
        if tags
            .get("building:part")
            .is_some_and(|v| !v.eq_ignore_ascii_case("no"))
        {
            part_ids.push(i);
        } else if tags.get("building").is_some_and(|b| b != "no")
            && !suppressed.contains(&("way", w.id))
        {
            outline_ids.push(i);
        }
    }
    if outline_ids.is_empty() || part_ids.is_empty() {
        return tops;
    }
    let wanted: IdSet = outline_ids
        .iter()
        .chain(&part_ids)
        .flat_map(|&i| ways[i].nodes.iter().flatten().copied())
        .collect();
    let node_ll: IdMap<(f64, f64)> = nodes
        .iter()
        .filter(|n| wanted.contains(&n.id))
        .filter_map(|n| Some((n.id, (n.lat?, n.lon?))))
        .collect();
    let ring = |i: usize| -> Vec<(f64, f64)> {
        ways[i]
            .nodes
            .iter()
            .flatten()
            .filter_map(|id| node_ll.get(id).copied())
            .collect()
    };
    let mut outlines: HashMap<usize, (Vec<(f64, f64)>, f64)> = HashMap::new();
    // The outlines a part's group stands for: its way, or a building relation's outlines.
    let mut by_group: IdMap<Vec<usize>> = IdMap::default();
    let mut by_id: IdMap<usize> = IdMap::default();
    for &i in &outline_ids {
        let r = ring(i);
        let area = ring_area(&r);
        if area <= 0.0 {
            continue;
        }
        outlines.insert(i, (r, area));
        by_group.entry(ways[i].id).or_default().push(i);
        by_id.insert(ways[i].id, i);
    }
    let is_outline = |r: &str| r.eq_ignore_ascii_case("outline") || r.eq_ignore_ascii_case("outer");
    for rel in relations {
        let building = rel
            .tags
            .as_ref()
            .and_then(|t| t.get("type"))
            .is_some_and(|t| t == "building");
        if !building {
            continue;
        }
        for m in rel.members.iter().filter(|m| m.r#type == "way") {
            if let (true, Some(&i)) = (is_outline(m.role.trim()), by_id.get(&m.r#ref)) {
                by_group
                    .entry(RELATION_SEED_BIT | rel.id)
                    .or_default()
                    .push(i);
            }
        }
    }

    struct Part {
        ring: Vec<(f64, f64)>,
        area: f64,
        top: Option<f64>,
        /// Metres above the ground its lowest storey starts.
        base: f64,
    }
    let mut parts_of: HashMap<usize, Vec<Part>> = HashMap::new();
    for &pi in &part_ids {
        let r = ring(pi);
        let area = ring_area(&r);
        let Some(tags) = ways[pi].tags.as_ref().filter(|_| area > 0.0) else {
            continue;
        };
        // A roof on posts gives its building no storeys.
        if open_roof_part(tags) {
            continue;
        }
        let n = r.len() as f64;
        let lat = r.iter().map(|p| p.0).sum::<f64>() / n;
        let lon = r.iter().map(|p| p.1).sum::<f64>() / n;
        // Only the outline the part is grouped with counts it, as generation does.
        let Some(group) = part_groups.get(&ways[pi].id).map(|&seed| group_key(seed)) else {
            continue;
        };
        let Some(oi) = by_group.get(&group).and_then(|cands| {
            cands
                .iter()
                .copied()
                .filter(|oi| cands.len() == 1 || point_in_ring(lat, lon, &outlines[oi].0))
                .min_by(|a, b| outlines[a].1.total_cmp(&outlines[b].1))
        }) else {
            continue;
        };
        let storey = ways[oi].tags.as_ref().map_or(4.0, part_storey_m);
        let metres = |k: &str| tags.get(k).and_then(|v| parse_length_m(v));
        let base = metres("min_height")
            .or_else(|| {
                metres("building:min_level")
                    .filter(|l| *l > 0.0)
                    .map(|l| storeys_m(l, storey))
            })
            .filter(|b| b.is_finite() && *b > 0.0)
            .unwrap_or(0.0);
        parts_of.entry(oi).or_default().push(Part {
            ring: r,
            area,
            top: mapped_top(tags, storey),
            base,
        });
    }

    for (oi, parts) in parts_of {
        let (outline, area) = &outlines[&oi];
        let id = ways[oi].id;
        let Some(tags) = ways[oi].tags.as_mut() else {
            continue;
        };
        let own_top = mapped_top(tags, part_storey_m(tags));
        let share = |p: &Part| p.area / area;
        let on_it = |p: &&Part| p.base > 0.0 && share(p) <= PART_FIT;
        let lowest = |least: f64| {
            parts
                .iter()
                .filter(on_it)
                .filter(|p| share(p) >= least)
                .map(|p| p.base)
                .min_by(f64::total_cmp)
        };
        let raised: Vec<&[(f64, f64)]> = parts
            .iter()
            .filter(on_it)
            .map(|p| p.ring.as_slice())
            .collect();
        // Parts covering the outline from some height up leave it the storeys below them.
        let podium = lowest(PODIUM_PART_SHARE)
            .filter(|_| parts_cover(std::slice::from_ref(outline), &raised))
            .filter(|&p| own_top.is_none_or(|t| t > p));
        if let Some(p) = podium {
            for k in [
                "building:levels",
                "roof:height",
                "roof:levels",
                "roof:angle",
            ] {
                tags.remove(k);
            }
            tags.insert("height".to_string(), format!("{p:.1}"));
            tags.insert("roof:shape".to_string(), "flat".to_string());
            continue;
        }
        let parts_top = parts
            .iter()
            .filter(|p| share(p) >= MINOR_PART_SHARE)
            .filter_map(|p| p.top)
            .max_by(f64::total_cmp);
        if let (None, Some(t)) = (own_top, parts_top) {
            tops.insert(id, format!("{t:.1}"));
        }
    }
    tops
}

/// Water and building multipolygon relations, joined into rings before they are clipped.
pub fn keeps_members_whole(tags: &HashMap<String, String>) -> bool {
    let is_building_multipolygon = (tags.contains_key("building")
        || tags.contains_key("building:part"))
        && tags.get("type").map(String::as_str) == Some("multipolygon");
    is_water_element(tags) || is_building_multipolygon
}

/// Returns true if tags indicate a water element handled by water_areas.rs.
fn is_water_element(tags: &HashMap<String, String>) -> bool {
    // Check for explicit water tag
    if tags.contains_key("water") {
        return true;
    }

    // Check for natural=water or natural=bay
    if let Some(natural_val) = tags.get("natural") {
        if natural_val == "water" || natural_val == "bay" {
            return true;
        }
    }

    // Docks and old-style river areas are water areas too.
    if let Some(waterway_val) = tags.get("waterway") {
        if waterway_val == "dock" || waterway_val == "riverbank" {
            return true;
        }
    }

    false
}

/// Relations whose outer members are filled as areas: natural, landuse, leisure, golf, camp
/// site and cemetery grounds, surface parking lots, roads, squares, and the piers and
/// breakwaters drawn as decks and mounds.
fn is_filled_area_relation(tags: &HashMap<String, String>) -> bool {
    tags.contains_key("natural")
        || tags.contains_key("piste:type")
        || tags.contains_key("landuse")
        || tags.contains_key("leisure")
        || crate::element_processing::parking_lots::is_surface_lot(tags)
        || crate::element_processing::golf::claims(tags)
        || crate::element_processing::camp_sites::claims(tags)
        || crate::element_processing::cemetery::claims(tags)
        || matches!(
            tags.get("man_made").map(String::as_str),
            Some("pier" | "breakwater" | "groyne")
        )
        // A square's outline keeps its level beside lowered streets, and holds off ESA's water.
        || tags.contains_key("highway")
        || tags.contains_key("area:highway")
        || tags.get("place").is_some_and(|p| p == "square")
}

/// Each member's role, None for members that are not rings of the relation. "part" only
/// counts in type=building relations, and any other role of a building is outer.
///
/// A blank role in a multipolygon is read from the geometry. A closed way is inner when it
/// lies inside an odd number of the relation's other rings, and outer otherwise. An open
/// way is a piece of a ring only where it joins the other pieces end to end, each of its
/// end nodes shared with exactly one other piece; it takes the role of the pieces it joins.
/// Anything else, like a stray line, stays out, as it did before blank roles were read.
fn member_roles(
    members: &[OsmMember],
    ways_map: &IdMap<Arc<ProcessedWay>>,
    building_type: bool,
    building: bool,
) -> Vec<Option<ProcessedMemberRole>> {
    let blank = |m: &OsmMember| m.r#type == "way" && m.role.trim().is_empty();
    let mut roles: Vec<Option<ProcessedMemberRole>> = members
        .iter()
        .map(|m| {
            if m.r#type != "way" {
                None
            } else if m.role.trim().eq_ignore_ascii_case("part") {
                building_type.then_some(ProcessedMemberRole::Part)
            } else {
                area_member_role(&m.role).or_else(|| building.then_some(ProcessedMemberRole::Outer))
            }
        })
        .collect();
    if building || !members.iter().any(blank) {
        return roles;
    }
    let way = |i: usize| {
        ways_map
            .get(&members[i].r#ref)
            .filter(|w| w.nodes.len() >= 2)
    };
    let ends = |w: &ProcessedWay| [w.nodes[0].id, w.nodes[w.nodes.len() - 1].id];
    let candidates: Vec<usize> = (0..members.len())
        .filter(|&i| roles[i].is_some() || blank(&members[i]))
        .filter(|&i| way(i).is_some())
        .collect();

    // Open pieces: end node degrees, and which explicit roles end at each node.
    let mut degree: IdMap<usize> = IdMap::default();
    let mut role_at: IdMap<Vec<ProcessedMemberRole>> = IdMap::default();
    for &i in &candidates {
        let w = way(i).unwrap();
        if is_closed_way(w) {
            continue;
        }
        for node in ends(w) {
            *degree.entry(node).or_default() += 1;
            if let Some(role) = &roles[i] {
                role_at.entry(node).or_default().push(role.clone());
            }
        }
    }
    for &i in &candidates {
        let w = way(i).unwrap();
        if !blank(&members[i]) || is_closed_way(w) {
            continue;
        }
        if ends(w).iter().all(|node| degree.get(node) == Some(&2)) {
            let joined: Vec<&ProcessedMemberRole> = ends(w)
                .iter()
                .flat_map(|n| role_at.get(n))
                .flatten()
                .collect();
            let inner =
                !joined.is_empty() && joined.iter().all(|r| **r == ProcessedMemberRole::Inner);
            roles[i] = Some(if inner {
                ProcessedMemberRole::Inner
            } else {
                ProcessedMemberRole::Outer
            });
        }
    }

    // Closed blank rings by depth, among closed members and the rings the pieces make.
    let closed_blanks: Vec<usize> = candidates
        .iter()
        .copied()
        .filter(|&i| blank(&members[i]) && is_closed_way(way(i).unwrap()))
        .collect();
    if closed_blanks.is_empty() {
        return roles;
    }
    let mut containers: Vec<(Option<usize>, Vec<ProcessedNode>)> = Vec::new();
    for role in [ProcessedMemberRole::Outer, ProcessedMemberRole::Inner] {
        let mut pieces: Vec<Vec<ProcessedNode>> = candidates
            .iter()
            .filter(|&&i| roles[i].as_ref() == Some(&role) && !is_closed_way(way(i).unwrap()))
            .map(|&i| way(i).unwrap().nodes.clone())
            .collect();
        crate::element_processing::merge_way_segments(&mut pieces);
        containers.extend(
            pieces
                .into_iter()
                .filter(|r| r.len() >= 4 && r[0].id == r[r.len() - 1].id)
                .map(|r| (None, r)),
        );
    }
    for &i in &candidates {
        let w = way(i).unwrap();
        if is_closed_way(w) {
            containers.push((Some(i), w.nodes.clone()));
        }
    }
    for i in closed_blanks {
        let nodes = &way(i).unwrap().nodes;
        let around = containers
            .iter()
            .filter(|(j, ring)| {
                *j != Some(i)
                    && crate::floodfill_cache::mostly_inside(
                        nodes,
                        ring,
                        crate::floodfill_cache::node_xz,
                    )
            })
            .count();
        roles[i] = Some(if around % 2 == 1 {
            ProcessedMemberRole::Inner
        } else {
            ProcessedMemberRole::Outer
        });
    }
    roles
}

/// Closed outer ways of a relation that draws its area less its holes, whose own tags say
/// nothing the relation does not. Drawn as ways too, they would fill the holes in again.
/// A way with a tag of its own, a fence or another use, is left to draw as before.
fn repeating_outers<'a>(
    tags: &'a HashMap<String, String>,
    raw: &'a [OsmMember],
    roles: &'a [Option<ProcessedMemberRole>],
    members: &[ProcessedMember],
    ways_map: &'a IdMap<Arc<ProcessedWay>>,
) -> impl Iterator<Item = u64> + 'a {
    let holed = members.iter().any(|m| m.role == ProcessedMemberRole::Inner)
        && crate::element_processing::RelationArea::of(tags)
            .is_some_and(|area| area.draws_area(tags));
    let said = |key: &str| {
        key == "name"
            || key.ends_with("_name")
            || matches!(key, "wikidata" | "wikipedia" | "area" | "type")
    };
    raw.iter()
        .zip(roles)
        .filter(move |(_, role)| holed && **role == Some(ProcessedMemberRole::Outer))
        .filter_map(move |(m, _)| ways_map.get(&m.r#ref))
        .filter(move |way| {
            is_closed_way(way)
                && way.tags.keys().any(|k| !said(k))
                && way
                    .tags
                    .iter()
                    .all(|(k, v)| said(k) || tags.get(k) == Some(v))
        })
        .map(|way| way.id)
}

/// Outer or inner, the two roles a multipolygon ring can have.
fn area_member_role(role: &str) -> Option<ProcessedMemberRole> {
    let role = role.trim();
    if role.eq_ignore_ascii_case("outer") || role.eq_ignore_ascii_case("outline") {
        Some(ProcessedMemberRole::Outer)
    } else if role.eq_ignore_ascii_case("inner") {
        Some(ProcessedMemberRole::Inner)
    } else {
        None
    }
}

fn is_closed_way(way: &ProcessedWay) -> bool {
    is_closed_ring(&way.nodes)
}

/// Closed by its node ids or its coordinates, as the clipper reads a polygon.
fn is_closed_ring(nodes: &[ProcessedNode]) -> bool {
    match (nodes.first(), nodes.last()) {
        (Some(first), Some(last)) => {
            nodes.len() >= 3 && (first.id == last.id || (first.x == last.x && first.z == last.z))
        }
        _ => false,
    }
}

/// Id of a ring assembled from a relation's member ways. Bit 61 is past every OSM way id
/// and bit 63, which Overture ids carry, stays clear, so it collides with neither.
fn assembled_ring_id(relation_id: u64, inner: bool, index: usize) -> u64 {
    (1 << 61)
        | ((relation_id & ((1 << 45) - 1)) << 16)
        | (u64::from(inner) << 15)
        | (index as u64 & 0x7FFF)
}

/// Joins a multipolygon's member ways into closed rings, clips every ring to the clip bbox
/// and returns those reaching the world as synthetic member ways. Pieces that still do not
/// close are dropped: filled they would make a wedge, and drawn they would be a stray
/// outline around nothing. The outer rings of a `field` keep their frame as mapped.
fn assemble_area_rings(
    relation_id: u64,
    members: &[OsmMember],
    roles: &[Option<ProcessedMemberRole>],
    ways_map: &IdMap<Arc<ProcessedWay>>,
    clip_bbox: &XZBBox,
    touches_world: impl Fn(&[ProcessedNode]) -> bool,
    field: bool,
) -> Vec<ProcessedMember> {
    let mut outers: Vec<Vec<ProcessedNode>> = Vec::new();
    let mut inners: Vec<Vec<ProcessedNode>> = Vec::new();
    for (member, role) in members.iter().zip(roles) {
        let rings = match role {
            Some(ProcessedMemberRole::Outer) => &mut outers,
            Some(ProcessedMemberRole::Inner) => &mut inners,
            _ => continue,
        };
        if let Some(way) = ways_map.get(&member.r#ref) {
            if way.nodes.len() >= 2 {
                rings.push(way.nodes.clone());
            }
        }
    }
    crate::element_processing::merge_way_segments(&mut outers);
    crate::element_processing::merge_way_segments(&mut inners);

    let mut assembled = Vec::new();
    for (role, rings) in [
        (ProcessedMemberRole::Outer, outers),
        (ProcessedMemberRole::Inner, inners),
    ] {
        for (index, mut ring) in rings.into_iter().enumerate() {
            let (Some(first), Some(last)) = (ring.first(), ring.last()) else {
                continue;
            };
            if first.id != last.id {
                // merge_way_segments joins ends up to a block apart, as the clipper leaves them.
                if ring.len() < 3 || (first.x - last.x).abs() > 1 || (first.z - last.z).abs() > 1 {
                    continue;
                }
                let first = first.clone();
                ring.push(first);
            }
            let nodes = clip_way_to_bbox(&ring, clip_bbox);
            if nodes.len() < 4 || !touches_world(&nodes) {
                continue;
            }
            let inner = role == ProcessedMemberRole::Inner;
            let mut tags = HashMap::new();
            if field && !inner {
                tags.extend(crate::element_processing::field_texture::frame_tag(&ring));
            }
            assembled.push(ProcessedMember {
                role: role.clone(),
                way: Arc::new(ProcessedWay {
                    id: assembled_ring_id(relation_id, inner, index),
                    tags,
                    nodes,
                }),
            });
        }
    }
    assembled
}

/// The rings `assemble_area_rings` joins, unclipped and kept whether or not they reach the
/// world; pieces that do not close are still left out. A relation whose rings are whole ways
/// takes its footprint from those ways instead.
fn whole_area_rings(
    relation_id: u64,
    members: &[OsmMember],
    roles: &[Option<ProcessedMemberRole>],
    ways_map: &IdMap<Arc<ProcessedWay>>,
) -> Vec<ProcessedMember> {
    let (x0, z0, x1, z1) = members
        .iter()
        .zip(roles)
        .filter(|(_, role)| role.is_some())
        .filter_map(|(m, _)| ways_map.get(&m.r#ref))
        .flat_map(|w| w.nodes.iter())
        .fold(
            (i32::MAX, i32::MAX, i32::MIN, i32::MIN),
            |(a, b, c, d), n| (a.min(n.x), b.min(n.z), c.max(n.x), d.max(n.z)),
        );
    if x0 > x1 {
        return Vec::new();
    }
    match XZBBox::rect_from_min_max(x0, z0, x1, z1) {
        Ok(bounds) => assemble_area_rings(
            relation_id,
            members,
            roles,
            ways_map,
            &bounds,
            |_| true,
            false,
        ),
        Err(_) => Vec::new(),
    }
}

/// The outline tag of a relation; none when an outer way is missing.
fn model_outline(
    members: &[OsmMember],
    roles: &[Option<ProcessedMemberRole>],
    ways_map: &IdMap<Arc<ProcessedWay>>,
) -> Option<(String, String)> {
    let ways = |wanted: ProcessedMemberRole| {
        members
            .iter()
            .zip(roles)
            .filter(move |(_, role)| **role == Some(wanted.clone()))
            .map(|(m, _)| ways_map.get(&m.r#ref).map(|w| w.nodes.clone()))
    };
    let outers = ways(ProcessedMemberRole::Outer).collect::<Option<Vec<_>>>()?;
    let inners = ways(ProcessedMemberRole::Inner).flatten().collect();
    crate::models_3d::footprint::outline_tag(outers, inners)
}

/// `PART_OF_TAG` for every part of a building a 3D model may stand in for.
fn model_parts(
    ways: &[OsmElement],
    relations: &[OsmElement],
    part_groups: &PartGroups,
    relation_parts: &RelationPartGroups,
) -> HashMap<(&'static str, u64), String> {
    let replaced = |e: &&OsmElement| e.tags.as_ref().is_some_and(crate::models_3d::may_replace);
    let of_relation = |id: u64| group_key(RELATION_SEED_BIT | id);
    // The landmarks each group of parts belongs to, and those a way or relation outlines.
    let mut groups: IdMap<HashSet<String>> = IdMap::default();
    let mut outlines: HashMap<(&str, u64), HashSet<String>> = HashMap::new();
    let outer = |m: &&OsmMember| {
        ["outline", "outer"]
            .iter()
            .any(|r| m.role.trim().eq_ignore_ascii_case(r))
    };
    for w in ways.iter().filter(replaced) {
        let key = format!("way/{}", w.id);
        groups
            .entry(group_key(w.id))
            .or_default()
            .insert(key.clone());
        outlines.entry(("way", w.id)).or_default().insert(key);
    }
    for r in relations.iter().filter(replaced) {
        let key = format!("relation/{}", r.id);
        groups
            .entry(of_relation(r.id))
            .or_default()
            .insert(key.clone());
        outlines
            .entry(("relation", r.id))
            .or_default()
            .insert(key.clone());
        for m in r.members.iter().filter(outer) {
            let of = outlines.entry((m.r#type.as_str(), m.r#ref)).or_default();
            of.insert(key.clone());
        }
    }
    if outlines.is_empty() {
        return HashMap::new();
    }
    let building = |r: &&OsmElement| {
        r.tags
            .as_ref()
            .and_then(|t| t.get("type"))
            .is_some_and(|t| t == "building")
    };
    for r in relations.iter().filter(building) {
        for m in r.members.iter().filter(outer) {
            if let Some(keys) = outlines.get(&(m.r#type.as_str(), m.r#ref)) {
                groups
                    .entry(of_relation(r.id))
                    .or_default()
                    .extend(keys.iter().cloned());
            }
        }
    }
    let parts = part_groups.iter().map(|(&id, &seed)| (("way", id), seed));
    parts
        .chain(
            relation_parts
                .iter()
                .map(|(&id, &seed)| (("relation", id), seed)),
        )
        .filter_map(|(part, seed)| {
            let mut keys: Vec<String> = groups.get(&group_key(seed))?.iter().cloned().collect();
            keys.sort_unstable();
            Some((part, keys.join(" ")))
        })
        .collect()
}

const PRIORITY_ORDER: [&str; 6] = [
    "entrance", "building", "highway", "waterway", "water", "barrier",
];

// Function to determine the priority of each element
pub fn get_priority(element: &ProcessedElement) -> usize {
    use crate::element_processing::rooftops::{fixture, Fixture};
    // Fit mapped equipment after building parts and masts. Panel rows can
    // work around a pad, while a pad needs its entire surface free.
    match fixture(element) {
        Some(Fixture::Helipad) => return PRIORITY_ORDER.len() + 2,
        Some(Fixture::Solar) => return PRIORITY_ORDER.len() + 3,
        None => {}
    }
    // Check each tag against the priority order
    for (i, &tag) in PRIORITY_ORDER.iter().enumerate() {
        if element.tags().contains_key(tag) {
            return i;
        }
    }
    // Masts and chimneys stand on the roof they are mapped on, so they wait for every
    // building part, which has the default priority and comes after nodes.
    if matches!(
        element.tags().get("man_made").map(String::as_str),
        Some("antenna" | "mast" | "chimney")
    ) {
        return PRIORITY_ORDER.len() + 1;
    }
    // Return a default priority if none of the tags match
    PRIORITY_ORDER.len()
}

/// Render order for the CLI, GUI and tests: by `get_priority`, with plain landuse last so it only
/// fills ground around what is already there.
pub fn sort_by_priority(elements: &mut [ProcessedElement]) {
    elements.sort_by_cached_key(|element| {
        let priority = get_priority(element);
        (
            priority >= PRIORITY_ORDER.len() && element.tags().contains_key("landuse"),
            priority,
        )
    });
}

#[cfg(test)]
mod outline_suppression_tests {
    use super::*;

    fn node(id: u64, lat: f64, lon: f64) -> OsmElement {
        OsmElement {
            r#type: "node".into(),
            id,
            lat: Some(lat),
            lon: Some(lon),
            nodes: None,
            tags: None,
            members: Vec::new(),
        }
    }

    // Axis-aligned square way with corner (0,0) and the given side length.
    fn square_way(id: u64, first_node_id: u64, side: f64) -> (OsmElement, Vec<OsmElement>) {
        let corners = [(0.0, 0.0), (0.0, side), (side, side), (side, 0.0)];
        let nodes: Vec<OsmElement> = corners
            .iter()
            .enumerate()
            .map(|(i, &(lat, lon))| node(first_node_id + i as u64, lat, lon))
            .collect();
        let mut ids: Vec<u64> = nodes.iter().map(|n| n.id).collect();
        ids.push(first_node_id);
        let way = OsmElement {
            r#type: "way".into(),
            id,
            lat: None,
            lon: None,
            nodes: Some(ids),
            tags: None,
            members: Vec::new(),
        };
        (way, nodes)
    }

    fn member(kind: &str, r#ref: u64, role: &str) -> OsmMember {
        OsmMember {
            r#type: kind.into(),
            r#ref,
            r#role: role.into(),
        }
    }

    fn building_relation(members: Vec<OsmMember>) -> OsmElement {
        OsmElement {
            r#type: "relation".into(),
            id: 1,
            lat: None,
            lon: None,
            nodes: None,
            tags: Some(HashMap::from([(
                "type".to_string(),
                "building".to_string(),
            )])),
            members,
        }
    }

    // Therme Erding: parts cover ~24% of the outline, so the outline must survive.
    #[test]
    fn sparse_way_parts_keep_the_outline() {
        let (outline, outline_nodes) = square_way(100, 1000, 1.0);
        let (part, part_nodes) = square_way(200, 2000, 0.5);
        let rel = building_relation(vec![
            member("way", 100, "outline"),
            member("way", 200, "part"),
        ]);

        let nodes: Vec<OsmElement> = outline_nodes.into_iter().chain(part_nodes).collect();
        let suppressed = compute_outline_suppression(
            &[rel],
            &[outline, part],
            &nodes,
            &mut PartGroups::new(),
            &mut RelationPartGroups::new(),
        );

        assert!(!suppressed.contains(&("way", 100)));
    }

    // Well-tiled parts (64% coverage) stand in for the outline, so it is dropped.
    #[test]
    fn covering_way_parts_suppress_the_outline() {
        let (outline, outline_nodes) = square_way(100, 1000, 1.0);
        let (part, part_nodes) = square_way(200, 2000, 0.8);
        let rel = building_relation(vec![
            member("way", 100, "outline"),
            member("way", 200, "part"),
        ]);

        let nodes: Vec<OsmElement> = outline_nodes.into_iter().chain(part_nodes).collect();
        let suppressed = compute_outline_suppression(
            &[rel],
            &[outline, part],
            &nodes,
            &mut PartGroups::new(),
            &mut RelationPartGroups::new(),
        );

        assert!(suppressed.contains(&("way", 100)));
    }

    // Socony-Mobil Building: the outline is tagged as the 22 m podium part too, so the
    // towers covering 65% of it leave the rest of the podium standing.
    #[test]
    fn an_outline_tagged_as_a_part_stays() {
        let (outline, outline_nodes) = square_way(100, 1000, 1.0);
        let outline = with_tag(with_tag(outline, "building:part", "yes"), "height", "22");
        let (part, part_nodes) = square_way(200, 2000, 0.8);
        let part = with_tag(part, "height", "174");
        let rel = building_relation(vec![
            member("way", 100, "outline"),
            member("way", 200, "part"),
        ]);

        let nodes: Vec<OsmElement> = outline_nodes.into_iter().chain(part_nodes).collect();
        let mut groups = PartGroups::new();
        let suppressed = compute_outline_suppression(
            &[rel],
            &[outline, part],
            &nodes,
            &mut groups,
            &mut RelationPartGroups::new(),
        );

        assert!(!suppressed.contains(&("way", 100)));
        // The podium takes the style of the towers on it.
        assert!(groups.contains_key(&100));
        assert_eq!(groups.get(&100), groups.get(&200));
    }

    // An outline tagged as a part with the tallest part's height is the whole building.
    #[test]
    fn an_outline_part_as_tall_as_its_towers_is_replaced_by_them() {
        let (outline, outline_nodes) = square_way(100, 1000, 1.0);
        let outline = with_tag(with_tag(outline, "building:part", "yes"), "height", "120");
        let (part, part_nodes) = square_way(200, 2000, 0.8);
        let part = with_tag(part, "height", "120");
        let rel = building_relation(vec![
            member("way", 100, "outline"),
            member("way", 200, "part"),
        ]);
        let nodes: Vec<OsmElement> = outline_nodes.into_iter().chain(part_nodes).collect();
        let suppressed = compute_outline_suppression(
            &[rel],
            &[outline, part],
            &nodes,
            &mut PartGroups::new(),
            &mut RelationPartGroups::new(),
        );
        assert!(suppressed.contains(&("way", 100)));
    }

    fn with_tag(mut w: OsmElement, k: &str, v: &str) -> OsmElement {
        w.tags
            .get_or_insert_with(HashMap::new)
            .insert(k.to_string(), v.to_string());
        w
    }

    // S3DB churches (e.g. St. Peter's): parts model the raised roof/dome and float on
    // min_height, so they don't cover the ground footprint and can't drop the outline.
    #[test]
    fn elevated_way_parts_keep_the_outline() {
        let (outline, outline_nodes) = square_way(100, 1000, 1.0);
        let (part, part_nodes) = square_way(200, 2000, 0.8);
        let part = with_tag(part, "min_height", "54");
        let rel = building_relation(vec![
            member("way", 100, "outline"),
            member("way", 200, "part"),
        ]);

        let nodes: Vec<OsmElement> = outline_nodes.into_iter().chain(part_nodes).collect();
        let suppressed = compute_outline_suppression(
            &[rel],
            &[outline, part],
            &nodes,
            &mut PartGroups::new(),
            &mut RelationPartGroups::new(),
        );

        assert!(!suppressed.contains(&("way", 100)));
    }

    // Sub-relation parts carry no way geometry, so fall back to always suppressing.
    #[test]
    fn relation_parts_suppress_the_outline() {
        let (outline, outline_nodes) = square_way(100, 1000, 1.0);
        let rel = building_relation(vec![
            member("way", 100, "outline"),
            member("relation", 300, "part"),
        ]);

        let suppressed = compute_outline_suppression(
            &[rel],
            &[outline],
            &outline_nodes,
            &mut PartGroups::new(),
            &mut RelationPartGroups::new(),
        );

        assert!(suppressed.contains(&("way", 100)));
    }

    // The part relations of a building join its group; those of a block of flats take its
    // storey height, those of an office block do not.
    #[test]
    fn relation_parts_of_flats_are_marked_housing() {
        let (outline, outline_nodes) = square_way(100, 1000, 1.0);
        let members = || {
            vec![
                member("way", 100, "outline"),
                member("relation", 300, "part"),
            ]
        };
        let mut housing = RelationPartGroups::new();
        compute_outline_suppression(
            &[with_tag(
                building_relation(members()),
                "building",
                "apartments",
            )],
            std::slice::from_ref(&outline),
            &outline_nodes,
            &mut PartGroups::new(),
            &mut housing,
        );
        assert!(residential_group_from_seed(housing[&300]));

        let mut groups = RelationPartGroups::new();
        compute_outline_suppression(
            &[with_tag(building_relation(members()), "building", "office")],
            &[outline],
            &outline_nodes,
            &mut PartGroups::new(),
            &mut groups,
        );
        assert!(!residential_group_from_seed(groups[&300]));
        assert_eq!(group_key(groups[&300]), group_key(housing[&300]));
    }

    // No parts at all: nothing is ever suppressed.
    #[test]
    fn outline_without_parts_is_kept() {
        let (outline, outline_nodes) = square_way(100, 1000, 1.0);
        let rel = building_relation(vec![member("way", 100, "outline")]);

        let suppressed = compute_outline_suppression(
            &[rel],
            &[outline],
            &outline_nodes,
            &mut PartGroups::new(),
            &mut RelationPartGroups::new(),
        );

        assert!(suppressed.is_empty());
    }

    fn tagged(mut w: OsmElement, k: &str, v: &str) -> OsmElement {
        w.tags = Some(HashMap::from([(k.to_string(), v.to_string())]));
        w
    }

    // A building:part covering >=50% of a relation-less outline suppresses it.
    #[test]
    fn spatial_part_covering_outline_suppresses_it() {
        let (o, on) = square_way(100, 1000, 1.0);
        let (p, pn) = square_way(200, 2000, 0.8);
        let ways = [
            tagged(o, "building", "yes"),
            tagged(p, "building:part", "yes"),
        ];
        let nodes: Vec<OsmElement> = on.into_iter().chain(pn).collect();
        let s = compute_spatial_part_suppression(
            &ways,
            &nodes,
            &IdSet::default(),
            &mut PartGroups::new(),
        );
        assert!(s.contains(&("way", 100)));
    }

    // A relation-less S3DB outline whose only parts float on min_height survives.
    #[test]
    fn spatial_elevated_part_keeps_outline() {
        let (o, on) = square_way(100, 1000, 1.0);
        let (p, pn) = square_way(200, 2000, 0.8);
        let p = with_tag(tagged(p, "building:part", "yes"), "min_height", "54");
        let ways = [tagged(o, "building", "yes"), p];
        let nodes: Vec<OsmElement> = on.into_iter().chain(pn).collect();
        let s = compute_spatial_part_suppression(
            &ways,
            &nodes,
            &IdSet::default(),
            &mut PartGroups::new(),
        );
        assert!(!s.contains(&("way", 100)));
    }

    // Therme Erding: a relation-owned outline must be left to the relation pass, not
    // suppressed by the spatial pass counting unrelated parts that fall inside its footprint.
    #[test]
    fn spatial_skips_relation_owned_outline() {
        let (o, on) = square_way(100, 1000, 1.0);
        let (p, pn) = square_way(200, 2000, 0.8);
        let ways = [
            tagged(o, "building", "yes"),
            tagged(p, "building:part", "yes"),
        ];
        let nodes: Vec<OsmElement> = on.into_iter().chain(pn).collect();
        let relation_ways = IdSet::from_iter([100]);
        let s =
            compute_spatial_part_suppression(&ways, &nodes, &relation_ways, &mut PartGroups::new());
        assert!(!s.contains(&("way", 100)));
    }

    // An open (unclosed) part ring is ignored, so it can't suppress the outline.
    #[test]
    fn spatial_open_part_is_ignored() {
        let (o, on) = square_way(100, 1000, 1.0);
        let (mut p, pn) = square_way(200, 2000, 0.8);
        // drop the closing node so first != last
        p.nodes.as_mut().unwrap().pop();
        let ways = [
            tagged(o, "building", "yes"),
            tagged(p, "building:part", "yes"),
        ];
        let nodes: Vec<OsmElement> = on.into_iter().chain(pn).collect();
        let s = compute_spatial_part_suppression(
            &ways,
            &nodes,
            &IdSet::default(),
            &mut PartGroups::new(),
        );
        assert!(!s.contains(&("way", 100)));
    }

    // A sparse part (25% coverage) leaves the outline in place.
    #[test]
    fn spatial_sparse_part_keeps_outline() {
        let (o, on) = square_way(100, 1000, 1.0);
        let (p, pn) = square_way(200, 2000, 0.5);
        let ways = [
            tagged(o, "building", "yes"),
            tagged(p, "building:part", "yes"),
        ];
        let nodes: Vec<OsmElement> = on.into_iter().chain(pn).collect();
        let s = compute_spatial_part_suppression(
            &ways,
            &nodes,
            &IdSet::default(),
            &mut PartGroups::new(),
        );
        assert!(!s.contains(&("way", 100)));
    }

    // building:part=no marks the outline, not a part, so nothing suppresses it.
    #[test]
    fn spatial_outline_without_parts_is_kept() {
        let (o, on) = square_way(100, 1000, 1.0);
        let ways = [tagged(o, "building", "commercial")];
        let s =
            compute_spatial_part_suppression(&ways, &on, &IdSet::default(), &mut PartGroups::new());
        assert!(s.is_empty());
    }

    // A contained part is grouped under its outline way id (shared style seed).
    #[test]
    fn spatial_part_is_grouped_under_its_outline() {
        let (o, on) = square_way(100, 1000, 1.0);
        let (p, pn) = square_way(200, 2000, 0.5);
        let ways = [
            tagged(o, "building", "yes"),
            tagged(p, "building:part", "yes"),
        ];
        let nodes: Vec<OsmElement> = on.into_iter().chain(pn).collect();
        let mut groups = PartGroups::new();
        compute_spatial_part_suppression(&ways, &nodes, &IdSet::default(), &mut groups);
        assert_eq!(groups.get(&200), Some(&100));
    }

    // The outline's start_date reaches its parts through the shared seed,
    // which still keys the same group.
    #[test]
    fn spatial_part_carries_the_outline_year() {
        let (o, on) = square_way(100, 1000, 1.0);
        let (p, pn) = square_way(200, 2000, 0.5);
        let mut outline = tagged(o, "building", "yes");
        if let Some(t) = outline.tags.as_mut() {
            t.insert("start_date".to_string(), "1962".to_string());
        }
        let ways = [outline, tagged(p, "building:part", "yes")];
        let nodes: Vec<OsmElement> = on.into_iter().chain(pn).collect();
        let mut groups = PartGroups::new();
        compute_spatial_part_suppression(&ways, &nodes, &IdSet::default(), &mut groups);
        let seed = groups[&200];
        assert_eq!(year_from_seed(seed), Some(1962));
        assert_eq!(group_key(seed), 100);
        assert_eq!(style_hint_from_seed(seed), StyleHint::None);
    }

    // A church rebuilt after the war in its old form keeps the date of its
    // rebuilding to itself; its parts stay with its style.
    #[test]
    fn a_rebuilt_church_does_not_date_its_parts() {
        let (o, on) = square_way(100, 1000, 1.0);
        let (p, pn) = square_way(200, 2000, 0.5);
        let mut outline = tagged(o, "building", "church");
        if let Some(t) = outline.tags.as_mut() {
            t.insert("building:architecture".to_string(), "gothic".to_string());
            t.insert("start_date".to_string(), "1954".to_string());
        }
        let ways = [outline, tagged(p, "building:part", "tower")];
        let nodes: Vec<OsmElement> = on.into_iter().chain(pn).collect();
        let mut groups = PartGroups::new();
        compute_spatial_part_suppression(&ways, &nodes, &IdSet::default(), &mut groups);
        let seed = groups[&200];
        assert_eq!(year_from_seed(seed), None);
        assert_eq!(style_hint_from_seed(seed), StyleHint::Masonry);
    }

    // Hands the parts what they take from their outline, on the raw tags.
    fn inherit(ways: &mut [OsmElement], groups: &PartGroups) {
        let relation_parts = RelationPartGroups::new();
        let inheritance = PartInheritance::new(ways, &[], groups, &relation_parts);
        for w in ways.iter_mut() {
            if let Some(tags) = w.tags.as_mut() {
                inheritance.apply_to_way(w.id, tags);
            }
        }
    }

    // An untagged part takes the stone of its outline; a part keeps its own colour and a glass
    // outline its facade.
    #[test]
    fn untagged_parts_take_the_masonry_of_their_outline() {
        let (o, on) = square_way(100, 1000, 1.0);
        let (p, pn) = square_way(200, 2000, 0.5);
        let (q, qn) = square_way(300, 3000, 0.3);
        let outline = with_tag(
            tagged(o, "building", "retail"),
            "building:material",
            "stone",
        );
        let outline = with_tag(outline, "building:colour", "#cfc6b5");
        let own = with_tag(
            tagged(q, "building:part", "yes"),
            "building:colour",
            "black",
        );
        let mut ways = vec![outline, tagged(p, "building:part", "yes"), own];
        let nodes: Vec<OsmElement> = on.into_iter().chain(pn).chain(qn).collect();
        let mut groups = PartGroups::new();
        compute_spatial_part_suppression(&ways, &nodes, &IdSet::default(), &mut groups);
        inherit(&mut ways, &groups);
        let part = ways[1].tags.as_ref().unwrap();
        assert_eq!(
            part.get("building:material").map(String::as_str),
            Some("stone")
        );
        assert_eq!(
            part.get("building:colour").map(String::as_str),
            Some("#cfc6b5")
        );
        // A part with a colour of its own keeps it, on the outline's stone.
        let own = ways[2].tags.as_ref().unwrap();
        assert_eq!(
            own.get("building:material").map(String::as_str),
            Some("stone")
        );
        assert_eq!(
            own.get("building:colour").map(String::as_str),
            Some("black")
        );

        let glass = with_tag(
            tagged(square_way(100, 1000, 1.0).0, "building", "office"),
            "building:material",
            "glass",
        );
        let glass = with_tag(glass, "building:colour", "#8085a2");
        let mut ways = vec![
            glass,
            tagged(square_way(200, 2000, 0.5).0, "building:part", "yes"),
        ];
        inherit(&mut ways, &groups);
        assert!(!ways[1]
            .tags
            .as_ref()
            .unwrap()
            .contains_key("building:colour"));
    }

    #[test]
    fn untagged_parts_take_a_colour_or_timber_facade_too() {
        let (o, on) = square_way(100, 1000, 1.0);
        let (p, pn) = square_way(200, 2000, 0.5);
        let nodes: Vec<OsmElement> = on.into_iter().chain(pn).collect();
        for facade in [
            &[("building:colour", "pink")][..],
            &[("building:material", "wood")][..],
        ] {
            let mut outline = tagged(o.clone(), "building", "house");
            for (k, v) in facade {
                outline = with_tag(outline, k, v);
            }
            let mut ways = vec![outline, tagged(p.clone(), "building:part", "yes")];
            let mut groups = PartGroups::new();
            compute_spatial_part_suppression(&ways, &nodes, &IdSet::default(), &mut groups);
            inherit(&mut ways, &groups);
            let part = ways[1].tags.as_ref().unwrap();
            for (k, v) in facade {
                assert_eq!(part.get(*k).map(String::as_str), Some(*v));
            }
            assert_eq!(part.get("building:part").map(String::as_str), Some("house"));
        }
    }

    #[test]
    fn glass_parts_take_the_tint_of_their_glass_outline() {
        let (o, on) = square_way(100, 1000, 1.0);
        let (p, pn) = square_way(200, 2000, 0.5);
        let (q, qn) = square_way(300, 3000, 0.3);
        let outline = with_tag(
            tagged(o, "building", "office"),
            "building:material",
            "glass",
        );
        let outline = with_tag(outline, "building:colour", "#FFFFFF");
        let part = with_tag(
            tagged(p, "building:part", "yes"),
            "building:material",
            "glass",
        );
        let own = with_tag(
            tagged(q, "building:part", "yes"),
            "building:material",
            "glass",
        );
        let own = with_tag(own, "building:colour", "black");
        let mut ways = vec![outline, part, own];
        let nodes: Vec<OsmElement> = on.into_iter().chain(pn).chain(qn).collect();
        let mut groups = PartGroups::new();
        compute_spatial_part_suppression(&ways, &nodes, &IdSet::default(), &mut groups);
        inherit(&mut ways, &groups);
        let colour = |i: usize| {
            ways[i]
                .tags
                .as_ref()
                .unwrap()
                .get("building:colour")
                .cloned()
        };
        assert_eq!(colour(1).as_deref(), Some("#FFFFFF"));
        assert_eq!(colour(2).as_deref(), Some("black"));
    }

    // The parts of a block of flats carry the housing mark; it leaves the
    // group key and every roll made from the seed as they were.
    #[test]
    fn spatial_parts_of_flats_carry_the_housing_mark() {
        let (o, on) = square_way(100, 1000, 1.0);
        let (p, pn) = square_way(200, 2000, 0.5);
        let ways = [
            tagged(o, "building", "apartments"),
            tagged(p, "building:part", "yes"),
        ];
        let nodes: Vec<OsmElement> = on.into_iter().chain(pn).collect();
        let mut groups = PartGroups::new();
        compute_spatial_part_suppression(&ways, &nodes, &IdSet::default(), &mut groups);
        let seed = groups[&200];
        assert!(residential_group_from_seed(seed));
        assert_eq!(seed_without_hint(seed), 100);
        assert_eq!(seed_without_residential_mark(seed), 100);
        assert!(!residential_group_from_seed(100));
    }

    fn tagmap(pairs: &[(&str, &str)]) -> HashMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    #[test]
    fn hint_is_masonry_for_historic_material_and_style() {
        let m = |p: &[(&str, &str)]| building_style_hint(&tagmap(p));
        assert_eq!(m(&[("historic", "building")]), StyleHint::Masonry);
        assert_eq!(m(&[("heritage", "2")]), StyleHint::Masonry);
        assert_eq!(m(&[("ref:nrhp", "79001603")]), StyleHint::Masonry);
        assert_eq!(m(&[("listed_status", "Grade II*")]), StyleHint::Masonry);
        assert_eq!(m(&[("building:material", "sandstone")]), StyleHint::Masonry);
        assert_eq!(m(&[("building:material", "Brick")]), StyleHint::Masonry);
        // separator variants both normalize to a match
        assert_eq!(
            m(&[("building:architecture", "art_deco")]),
            StyleHint::Masonry
        );
        assert_eq!(m(&[("architecture", "neo-gothic")]), StyleHint::Masonry);
        // pre-1945 construction year
        assert_eq!(m(&[("start_date", "1902")]), StyleHint::Masonry);
        assert_eq!(
            m(&[("year_of_construction", "1911-1913")]),
            StyleHint::Masonry
        );
    }

    #[test]
    fn hint_is_contemporary_for_concrete_and_modern() {
        let m = |p: &[(&str, &str)]| building_style_hint(&tagmap(p));
        assert_eq!(
            m(&[("building:material", "concrete")]),
            StyleHint::Contemporary
        );
        assert_eq!(
            m(&[("building:material", "reinforced_concrete")]),
            StyleHint::Contemporary
        );
        assert_eq!(
            m(&[("building:architecture", "modern")]),
            StyleHint::Contemporary
        );
    }

    #[test]
    fn a_listed_modern_building_is_not_masonry() {
        let m = |p: &[(&str, &str)]| building_style_hint(&tagmap(p));
        assert_eq!(
            m(&[("heritage", "yes"), ("start_date", "1969")]),
            StyleHint::None
        );
        assert_eq!(
            m(&[("heritage", "yes"), ("building:architecture", "modernism")]),
            StyleHint::Contemporary
        );
        assert_eq!(
            m(&[("heritage", "yes"), ("start_date", "1911")]),
            StyleHint::Masonry
        );
        assert_eq!(
            m(&[
                ("building", "church"),
                ("heritage", "4"),
                ("start_date", "1954")
            ]),
            StyleHint::Masonry
        );
    }

    #[test]
    fn glass_material_overrides_heritage() {
        let m = |p: &[(&str, &str)]| building_style_hint(&tagmap(p));
        // the Seagram case: self-declared glass wins over a heritage listing
        assert_eq!(
            m(&[("building:material", "glass"), ("heritage", "yes")]),
            StyleHint::Glass
        );
        assert_eq!(m(&[("roof:material", "glass")]), StyleHint::Glass);
    }

    #[test]
    fn hint_is_none_for_plain_buildings() {
        let m = |p: &[(&str, &str)]| building_style_hint(&tagmap(p));
        assert_eq!(m(&[("building", "commercial")]), StyleHint::None);
        assert_eq!(m(&[("start_date", "2012")]), StyleHint::None);
    }

    // A relation part is grouped under the salted relation id.
    #[test]
    fn relation_part_is_grouped_under_salted_relation_id() {
        let (outline, on) = square_way(100, 1000, 1.0);
        let (part, pn) = square_way(200, 2000, 0.8);
        let rel = building_relation(vec![
            member("way", 100, "outline"),
            member("way", 200, "part"),
        ]);
        let nodes: Vec<OsmElement> = on.into_iter().chain(pn).collect();
        let mut groups = PartGroups::new();
        compute_outline_suppression(
            &[rel],
            &[outline, part],
            &nodes,
            &mut groups,
            &mut RelationPartGroups::new(),
        );
        assert_eq!(groups.get(&200), Some(&(RELATION_SEED_BIT | 1)));
    }

    // --- compute_spatial_relation_part_suppression (multipolygon-relation outlines) ---

    // An axis-aligned square footprint (corner at origin, side `side`) built as FOUR OPEN outer
    // ways sharing endpoint node ids, plus the four corner nodes. Exercises the ring stitcher.
    fn split_square(
        way_ids: [u64; 4],
        node_ids: [u64; 4],
        side: f64,
    ) -> (Vec<OsmElement>, Vec<OsmElement>) {
        let corners = [(0.0, 0.0), (0.0, side), (side, side), (side, 0.0)];
        let nodes: Vec<OsmElement> = node_ids
            .iter()
            .zip(corners.iter())
            .map(|(&id, &(lat, lon))| node(id, lat, lon))
            .collect();
        let ways: Vec<OsmElement> = (0..4)
            .map(|i| OsmElement {
                r#type: "way".into(),
                id: way_ids[i],
                lat: None,
                lon: None,
                nodes: Some(vec![node_ids[i], node_ids[(i + 1) % 4]]),
                tags: None,
                members: Vec::new(),
            })
            .collect();
        (ways, nodes)
    }

    /// Defaults to `type=multipolygon`, since that is what the parser actually renders;
    /// pass an explicit `type` to model a relation the parser would drop.
    fn relation_el(id: u64, tags: &[(&str, &str)], members: Vec<OsmMember>) -> OsmElement {
        let mut map = tagmap(tags);
        map.entry("type".to_string())
            .or_insert_with(|| "multipolygon".to_string());
        OsmElement {
            r#type: "relation".into(),
            id,
            lat: None,
            lon: None,
            nodes: None,
            tags: Some(map),
            members,
        }
    }

    fn outer_members(way_ids: &[u64]) -> Vec<OsmMember> {
        way_ids
            .iter()
            .map(|&id| member("way", id, "outer"))
            .collect()
    }

    // A part takes the material and the colour each from where the building maps it, and the
    // outline of two building relations gives to the parts of both.
    #[test]
    fn parts_take_material_and_colour_from_wherever_they_are_mapped() {
        let mut relations = [
            relation_el(
                1,
                &[("type", "building"), ("building:facade:colour", "white")],
                vec![member("way", 20, "outline"), member("way", 10, "part")],
            ),
            relation_el(
                2,
                &[("type", "building")],
                vec![member("way", 20, "outline"), member("way", 11, "part")],
            ),
        ];
        normalize_facade_colour(&mut relations[0]);
        let outline = with_tag(
            tagged(square_way(20, 200, 0.001).0, "building", "church"),
            "building:material",
            "brick",
        );
        let groups: PartGroups = [(10, RELATION_SEED_BIT | 1), (11, RELATION_SEED_BIT | 2)]
            .into_iter()
            .collect();
        let relation_parts = RelationPartGroups::new();
        let inheritance = PartInheritance::new(&[outline], &relations, &groups, &relation_parts);
        let tags_of = |id: u64| {
            let mut tags = tagmap(&[("building:part", "yes")]);
            inheritance.apply_to_way(id, &mut tags);
            tags
        };
        let first = tags_of(10);
        assert_eq!(
            first.get("building:material").map(String::as_str),
            Some("brick")
        );
        assert_eq!(
            first.get("building:colour").map(String::as_str),
            Some("white")
        );
        assert_eq!(first.get(KIND_TAKEN_TAG).map(String::as_str), Some("yes"));
        let second = tags_of(11);
        assert_eq!(
            second.get("building:part").map(String::as_str),
            Some("church")
        );
        assert_eq!(
            second.get("building:material").map(String::as_str),
            Some("brick")
        );
        // A part mapping only its colour takes the brick; one of brick takes the white, one of
        // stone keeps its own look.
        let facade = |own: &[(&str, &str)]| {
            let mut tags = tagmap(&[("building:part", "yes")]);
            tags.extend(tagmap(own));
            inheritance.apply_to_way(10, &mut tags);
            let get = |k: &str| tags.get(k).cloned();
            (get("building:material"), get("building:colour"))
        };
        let some = |m: &str, c: &str| (Some(m.to_string()), Some(c.to_string()));
        assert_eq!(facade(&[("building:colour", "red")]), some("brick", "red"));
        assert_eq!(
            facade(&[("building:material", "brick")]),
            some("brick", "white")
        );
        assert_eq!(
            facade(&[("building:material", "stone")]),
            (Some("stone".to_string()), None)
        );
    }

    // A part of a canopy is no canopy itself.
    #[test]
    fn parts_of_a_roof_keep_their_walls() {
        let outline = tagged(square_way(20, 200, 0.001).0, "building", "roof");
        let groups: PartGroups = [(10, 20)].into_iter().collect();
        let relation_parts = RelationPartGroups::new();
        let inheritance = PartInheritance::new(&[outline], &[], &groups, &relation_parts);
        let mut kiosk = tagmap(&[("building:part", "yes")]);
        inheritance.apply_to_way(10, &mut kiosk);
        assert_eq!(kiosk.get("building:part").map(String::as_str), Some("yes"));
    }

    // A part that maps its roof's colour keeps it, and takes no roof material from its building.
    #[test]
    fn a_part_keeps_the_roof_it_maps() {
        let outline = with_tag(
            with_tag(
                tagged(square_way(20, 200, 0.001).0, "building", "church"),
                "roof:material",
                "copper",
            ),
            "roof:colour",
            "green",
        );
        let groups: PartGroups = [(10, 20)].into_iter().collect();
        let relation_parts = RelationPartGroups::new();
        let inheritance = PartInheritance::new(&[outline], &[], &groups, &relation_parts);
        let mut dome = tagmap(&[("building:part", "yes"), ("roof:colour", "lightyellow")]);
        inheritance.apply_to_way(10, &mut dome);
        assert_eq!(
            dome.get("roof:colour").map(String::as_str),
            Some("lightyellow")
        );
        assert!(!dome.contains_key("roof:material"));
        let mut plain = tagmap(&[("building:part", "yes")]);
        inheritance.apply_to_way(10, &mut plain);
        assert_eq!(
            plain.get("roof:material").map(String::as_str),
            Some("copper")
        );
        assert_eq!(plain.get("roof:colour").map(String::as_str), Some("green"));
    }

    // A building clad in glass, which the generator does not read as a glass facade, hands its
    // cladding and colour to its parts.
    #[test]
    fn a_glass_cladding_reaches_the_parts() {
        let outline = with_tag(
            with_tag(
                tagged(square_way(20, 200, 0.001).0, "building", "office"),
                "building:cladding",
                "glass",
            ),
            "building:colour",
            "#88aacc",
        );
        let groups: PartGroups = [(10, 20)].into_iter().collect();
        let relation_parts = RelationPartGroups::new();
        let inheritance = PartInheritance::new(&[outline], &[], &groups, &relation_parts);
        let mut tags = tagmap(&[("building:part", "yes")]);
        inheritance.apply_to_way(10, &mut tags);
        assert_eq!(
            tags.get("building:cladding").map(String::as_str),
            Some("glass")
        );
        assert_eq!(
            tags.get("building:colour").map(String::as_str),
            Some("#88aacc")
        );
    }

    // A multipolygon part inside a plain outline way is that building's part: it joins its
    // group and covers it, so the outline steps aside for it.
    #[test]
    fn part_relations_in_an_outline_way_join_it() {
        let (outline, outline_nodes) = square_way(100, 1000, 0.002);
        let (ring, ring_nodes) = square_way(200, 2000, 0.0018);
        let ways = vec![tagged(outline, "building", "church"), ring];
        let nodes: Vec<OsmElement> = outline_nodes.into_iter().chain(ring_nodes).collect();
        let relations = vec![relation_el(
            300,
            &[("building:part", "yes"), ("height", "20")],
            outer_members(&[200]),
        )];
        let mut groups = RelationPartGroups::new();
        let suppressed = spatial_part_suppression(
            &ways,
            &nodes,
            &relations,
            &IdSet::default(),
            &mut PartGroups::new(),
            &mut groups,
        );
        assert!(suppressed.contains(&("way", 100)));
        assert_eq!(group_key(groups[&300]), 100);
    }

    // The parts of a building relation take what its outline maps, be the outline a way or a
    // multipolygon; a stadium's parts keep their own type, which would make each a stand.
    #[test]
    fn parts_inherit_from_a_relation_outline_but_not_a_stadium_kind() {
        let relations = [
            relation_el(
                1,
                &[("type", "building")],
                vec![member("relation", 2, "outline"), member("way", 10, "part")],
            ),
            relation_el(
                2,
                &[("building", "cathedral"), ("roof:colour", "grey")],
                vec![],
            ),
            relation_el(
                3,
                &[("type", "building")],
                vec![member("way", 20, "outline"), member("way", 21, "part")],
            ),
        ];
        let ways = [
            tagged(square_way(10, 100, 0.001).0, "building:part", "yes"),
            tagged(square_way(20, 200, 0.001).0, "building", "stadium"),
            tagged(square_way(21, 300, 0.001).0, "building:part", "yes"),
        ];
        let groups: PartGroups = [(10, RELATION_SEED_BIT | 1), (21, RELATION_SEED_BIT | 3)]
            .into_iter()
            .collect();
        let relation_parts = RelationPartGroups::new();
        let inheritance = PartInheritance::new(&ways, &relations, &groups, &relation_parts);
        let tags_of = |id: u64| {
            let mut tags = tagmap(&[("building:part", "yes")]);
            inheritance.apply_to_way(id, &mut tags);
            tags
        };
        let nave = tags_of(10);
        assert_eq!(
            nave.get("building:part").map(String::as_str),
            Some("cathedral")
        );
        assert_eq!(nave.get("roof:colour").map(String::as_str), Some("grey"));
        let stand = tags_of(21);
        assert_eq!(stand.get("building:part").map(String::as_str), Some("yes"));
        assert_eq!(
            stand.get("arnis:outline:building").map(String::as_str),
            Some("stadium")
        );
    }

    // The Colosseum case: a multipolygon building outline (building=amphitheatre, building:part=no)
    // whose ellipse is SPLIT across four outer ways, spatially covered by an independent
    // building:part RELATION. The outline relation is suppressed; the part relation survives.
    #[test]
    fn suppresses_outline_covered_by_part_relations() {
        // Small footprints keep the outline-bbox grid tiny; only the coverage ratio matters.
        let (outline_ways, outline_nodes) =
            split_square([100, 101, 102, 103], [10, 11, 12, 13], 0.002);
        let (part_way, part_nodes) = square_way(200, 2000, 0.0016); // 0.0016^2 / 0.002^2 = 0.64
        assert!((0.0016_f64 / 0.002).powi(2) >= MIN_PART_COVERAGE);

        let outline = relation_el(
            1,
            &[("building", "amphitheatre"), ("building:part", "no")],
            outer_members(&[100, 101, 102, 103]),
        );
        let part = relation_el(2, &[("building:part", "yes")], outer_members(&[200]));

        let mut ways = outline_ways;
        ways.push(part_way);
        let nodes: Vec<OsmElement> = outline_nodes.into_iter().chain(part_nodes).collect();

        let s = compute_spatial_relation_part_suppression(&[outline, part], &ways, &nodes);
        assert!(s.contains(&("relation", 1)));
        assert!(!s.contains(&("relation", 2)));
    }

    // A courtyard block mapped as a multipolygon with its wings as building:part ways: the
    // ways cover the outline as part relations do, and join its group with its date.
    #[test]
    fn part_ways_cover_and_join_a_relation_outline() {
        let (outline_ways, outline_nodes) =
            split_square([100, 101, 102, 103], [10, 11, 12, 13], 0.002);
        let (part_way, part_nodes) = square_way(200, 2000, 0.0016);
        let outline = relation_el(
            1,
            &[("building", "apartments"), ("start_date", "1910")],
            outer_members(&[100, 101, 102, 103]),
        );
        let mut ways = outline_ways;
        ways.push(tagged(part_way, "building:part", "yes"));
        let nodes: Vec<OsmElement> = outline_nodes.into_iter().chain(part_nodes).collect();
        let mut groups = PartGroups::new();
        let s = spatial_relation_part_suppression(
            &[outline],
            &ways,
            &nodes,
            &mut groups,
            &mut RelationPartGroups::new(),
        );
        assert!(s.contains(&("relation", 1)));
        let seed = groups[&200];
        assert_eq!(group_key(seed), RELATION_SEED_BIT | 1);
        assert_eq!(year_from_seed(seed), Some(1910));
        assert!(residential_group_from_seed(seed));
    }

    // A part relation standing in a multipolygon block of flats takes its storey height,
    // unless a type=building relation that is not housing lists it.
    #[test]
    fn part_relations_of_a_relation_block_of_flats_are_marked_housing() {
        let (outline_ways, outline_nodes) =
            split_square([100, 101, 102, 103], [10, 11, 12, 13], 0.002);
        let (part_way, part_nodes) = square_way(200, 2000, 0.0016);
        let mut ways = outline_ways;
        ways.push(part_way);
        let nodes: Vec<OsmElement> = outline_nodes.into_iter().chain(part_nodes).collect();
        let mut relations = vec![
            relation_el(
                1,
                &[("building", "apartments")],
                outer_members(&[100, 101, 102, 103]),
            ),
            relation_el(2, &[("building:part", "yes")], outer_members(&[200])),
        ];
        let mut housing = RelationPartGroups::new();
        spatial_relation_part_suppression(
            &relations,
            &ways,
            &nodes,
            &mut PartGroups::new(),
            &mut housing,
        );
        assert!(residential_group_from_seed(housing[&2]));
        assert_eq!(group_key(housing[&2]), RELATION_SEED_BIT | 1);

        relations.push(relation_el(
            3,
            &[("type", "building"), ("building", "office")],
            vec![
                member("relation", 1, "outline"),
                member("relation", 2, "part"),
            ],
        ));
        let mut housing = RelationPartGroups::new();
        spatial_relation_part_suppression(
            &relations,
            &ways,
            &nodes,
            &mut PartGroups::new(),
            &mut housing,
        );
        assert!(housing.is_empty());
    }

    #[test]
    fn coverage_counts_what_the_parts_cover_once_and_only_inside() {
        // Rings of (lat, lon): a square outline and strips of it from the west edge.
        let strip = |w: f64, e: f64| vec![(0.0, w), (0.0, e), (10.0, e), (10.0, w), (0.0, w)];
        let outline = vec![strip(0.0, 10.0)];
        let (west, stacked, beside, outside) = (
            strip(0.0, 3.0),
            strip(0.0, 3.0),
            strip(2.0, 5.0),
            strip(12.0, 20.0),
        );
        let share = |parts: &[&Vec<(f64, f64)>]| {
            let parts: Vec<&[(f64, f64)]> = parts.iter().map(|p| p.as_slice()).collect();
            covered_share(&outline, &parts)
        };
        assert!((share(&[&west, &stacked, &outside]) - 0.3).abs() < 1e-9);
        assert!((share(&[&west, &beside]) - 0.5).abs() < 1e-9);
        assert_eq!(share(&[&outside]), 0.0);
        // A campus a kilometre deep, and parts 6 m deep every 25 m across its south
        // half: rows 21 m apart, one per 48th of it, would make that 8% and not 12%.
        let deg = |m: f64| m / 111_320.0;
        let campus = vec![vec![
            (0.0, 0.0),
            (0.0, deg(500.0)),
            (deg(1000.0), deg(500.0)),
            (deg(1000.0), 0.0),
            (0.0, 0.0),
        ]];
        let strips: Vec<Vec<(f64, f64)>> = (0..20)
            .map(|i| {
                let (s, n) = (deg(25.0 * i as f64), deg(25.0 * i as f64 + 6.0));
                vec![
                    (s, 0.0),
                    (s, deg(500.0)),
                    (n, deg(500.0)),
                    (n, 0.0),
                    (s, 0.0),
                ]
            })
            .collect();
        let strips: Vec<&[(f64, f64)]> = strips.iter().map(Vec::as_slice).collect();
        let got = covered_share(&campus, &strips);
        assert!((got - 0.12).abs() < 0.005, "{got}");
    }

    // Philadelphia City Hall: a building relation lists the parts and, as its outline, the
    // outer ring of the multipolygon that carries the listing. The parts take its style.
    #[test]
    fn parts_take_the_style_of_the_multipolygon_their_outline_bounds() {
        let (ring, ring_nodes) = square_way(100, 1000, 1.0);
        let (part, part_nodes) = square_way(200, 2000, 0.4);
        let part = tagged(part, "building:part", "yes");
        let parts = OsmElement {
            r#type: "relation".into(),
            id: 7,
            lat: None,
            lon: None,
            nodes: None,
            tags: Some(tagmap(&[("type", "building"), ("name", "City Hall")])),
            members: vec![member("way", 200, "part"), member("way", 100, "outer")],
        };
        let hall = relation_el(
            8,
            &[("building", "civic"), ("ref:nrhp", "76001666")],
            vec![member("way", 100, "outer")],
        );
        let nodes: Vec<OsmElement> = ring_nodes.into_iter().chain(part_nodes).collect();
        let mut groups = PartGroups::new();
        compute_outline_suppression(
            &[parts, hall],
            &[ring, part],
            &nodes,
            &mut groups,
            &mut RelationPartGroups::new(),
        );
        assert_eq!(style_hint_from_seed(groups[&200]), StyleHint::Masonry);
    }

    // Philadelphia City Hall maps its tower as three parts from the ground up on one
    // footprint. Stacked parts cover their ground once, so three parts on 36% of an
    // outline leave it standing, whether it is a building relation's outline, a bare
    // way or a multipolygon.
    #[test]
    fn stacked_parts_cover_their_ground_once() {
        let stack = |side: f64| -> (Vec<OsmElement>, Vec<OsmElement>) {
            (0..3u64)
                .map(|i| {
                    let (w, n) = square_way(200 + i, 2000 + 10 * i, side);
                    (tagged(w, "building:part", "yes"), n)
                })
                .fold((Vec::new(), Vec::new()), |(mut ws, mut ns), (w, n)| {
                    ws.push(w);
                    ns.extend(n);
                    (ws, ns)
                })
        };
        let suppressed = |relations: &[&OsmElement], ways: &[&OsmElement], nodes: &[OsmElement]| {
            suppress_outlines(
                relations,
                ways,
                &nodes.iter().collect::<Vec<_>>(),
                &mut PartGroups::new(),
                &mut RelationPartGroups::new(),
            )
        };

        let (outline, mut nodes) = square_way(100, 1000, 1.0);
        let (parts, part_nodes) = stack(0.6);
        nodes.extend(part_nodes);
        let mut members = vec![member("way", 100, "outline")];
        members.extend((200..203).map(|id| member("way", id, "part")));
        let ways: Vec<&OsmElement> = std::iter::once(&outline).chain(&parts).collect();
        assert!(suppressed(&[&building_relation(members)], &ways, &nodes).is_empty());

        let outline = tagged(outline, "building", "yes");
        let ways: Vec<&OsmElement> = std::iter::once(&outline).chain(&parts).collect();
        assert!(suppressed(&[], &ways, &nodes).is_empty());

        let (mut ways, mut nodes) = split_square([100, 101, 102, 103], [10, 11, 12, 13], 0.002);
        let (parts, part_nodes) = stack(0.0012);
        ways.extend(parts);
        nodes.extend(part_nodes);
        let outline = relation_el(
            1,
            &[("building", "civic")],
            outer_members(&[100, 101, 102, 103]),
        );
        assert!(suppressed(&[&outline], &ways.iter().collect::<Vec<_>>(), &nodes).is_empty());

        // One part over 64% of it still stands in for the outline.
        let (big, big_nodes) = square_way(300, 3000, 0.0016);
        ways.push(tagged(big, "building:part", "yes"));
        nodes.extend(big_nodes);
        let s = suppressed(&[&outline], &ways.iter().collect::<Vec<_>>(), &nodes);
        assert!(s.contains(&("relation", 1)));
    }

    // A part way standing in the block's courtyard, or underground, is not the block: it
    // neither covers the outline nor joins its group.
    #[test]
    fn courtyard_and_underground_part_ways_leave_the_outline() {
        let (outline_ways, outline_nodes) =
            split_square([100, 101, 102, 103], [10, 11, 12, 13], 0.002);
        let (court, court_nodes) = square_way(300, 3000, 0.0018);
        let (hall, hall_nodes) = square_way(200, 2000, 0.0016);
        let mut members = outer_members(&[100, 101, 102, 103]);
        members.push(member("way", 300, "inner"));
        let outline = relation_el(1, &[("building", "yes")], members);
        let mut ways = outline_ways;
        ways.push(court);
        ways.push(tagged(hall, "building:part", "yes"));
        let nodes: Vec<OsmElement> = outline_nodes
            .into_iter()
            .chain(court_nodes)
            .chain(hall_nodes)
            .collect();
        let mut groups = PartGroups::new();
        let s = spatial_relation_part_suppression(
            std::slice::from_ref(&outline),
            &ways,
            &nodes,
            &mut groups,
            &mut RelationPartGroups::new(),
        );
        assert!(s.is_empty());
        assert!(groups.is_empty());

        let (cellar, cellar_nodes) = square_way(400, 4000, 0.0016);
        let mut cellar = tagged(cellar, "building:part", "yes");
        if let Some(t) = cellar.tags.as_mut() {
            t.insert("location".to_string(), "underground".to_string());
        }
        let (outline_ways, outline_nodes) =
            split_square([100, 101, 102, 103], [10, 11, 12, 13], 0.002);
        let outline = relation_el(
            1,
            &[("building", "yes")],
            outer_members(&[100, 101, 102, 103]),
        );
        let mut ways = outline_ways;
        ways.push(cellar);
        let nodes: Vec<OsmElement> = outline_nodes.into_iter().chain(cellar_nodes).collect();
        let s = spatial_relation_part_suppression(
            &[outline],
            &ways,
            &nodes,
            &mut groups,
            &mut RelationPartGroups::new(),
        );
        assert!(s.is_empty());
    }

    // parse_osm_data only turns type=multipolygon / type=building relations into renderable
    // elements. A part of any other type is never drawn, so letting it count toward coverage
    // would suppress the outline and leave nothing at all in its place.
    #[test]
    fn part_relation_the_parser_never_renders_cannot_suppress_the_outline() {
        for part_type in ["site", "group", "boundary"] {
            let (outline_ways, outline_nodes) =
                split_square([100, 101, 102, 103], [10, 11, 12, 13], 0.002);
            let (part_way, part_nodes) = square_way(200, 2000, 0.0016);
            // Geometry alone would clear the threshold; only the type must stop it.
            assert!((0.0016_f64 / 0.002).powi(2) >= MIN_PART_COVERAGE);

            let outline = relation_el(
                1,
                &[("building", "amphitheatre"), ("building:part", "no")],
                outer_members(&[100, 101, 102, 103]),
            );
            let part = relation_el(
                2,
                &[("type", part_type), ("building:part", "yes")],
                outer_members(&[200]),
            );

            let mut ways = outline_ways;
            ways.push(part_way);
            let nodes: Vec<OsmElement> = outline_nodes.into_iter().chain(part_nodes).collect();

            let s = compute_spatial_relation_part_suppression(&[outline, part], &ways, &nodes);
            assert!(
                !s.contains(&("relation", 1)),
                "outline suppressed by a type={part_type} part that never renders"
            );
        }
    }

    // Same stitched multi-way outline, but the only part covers ~36% (< MIN_PART_COVERAGE),
    // so the outline relation must survive.
    #[test]
    fn does_not_suppress_outline_with_insufficient_part_coverage() {
        let (outline_ways, outline_nodes) =
            split_square([100, 101, 102, 103], [10, 11, 12, 13], 0.002);
        let (part_way, part_nodes) = square_way(200, 2000, 0.0012); // 0.0012^2 / 0.002^2 = 0.36
        assert!((0.0012_f64 / 0.002).powi(2) < MIN_PART_COVERAGE);

        let outline = relation_el(
            1,
            &[("building", "amphitheatre")],
            outer_members(&[100, 101, 102, 103]),
        );
        let part = relation_el(2, &[("building:part", "yes")], outer_members(&[200]));

        let mut ways = outline_ways;
        ways.push(part_way);
        let nodes: Vec<OsmElement> = outline_nodes.into_iter().chain(part_nodes).collect();

        let s = compute_spatial_relation_part_suppression(&[outline, part], &ways, &nodes);
        assert!(!s.contains(&("relation", 1)));
    }

    // A plain building outline relation with NO building:part relations is never suppressed.
    #[test]
    fn plain_outline_relation_without_parts_is_kept() {
        let (outline_ways, outline_nodes) =
            split_square([100, 101, 102, 103], [10, 11, 12, 13], 0.002);
        let outline = relation_el(
            1,
            &[("building", "amphitheatre")],
            outer_members(&[100, 101, 102, 103]),
        );

        let s =
            compute_spatial_relation_part_suppression(&[outline], &outline_ways, &outline_nodes);
        assert!(s.is_empty());
    }

    // An amphitheatre whose only cover is an ELEVATED part relation (min_height > 0): that raised
    // volume floats above the ground, so it can't stand in for the footprint. The outline is kept
    // even though the part's geometric coverage (~64%) clears MIN_PART_COVERAGE.
    #[test]
    fn relation_outline_covered_only_by_elevated_part_is_kept() {
        let (outline_ways, outline_nodes) =
            split_square([100, 101, 102, 103], [10, 11, 12, 13], 0.002);
        let (part_way, part_nodes) = square_way(200, 2000, 0.0016); // 0.0016^2 / 0.002^2 = 0.64
        assert!((0.0016_f64 / 0.002).powi(2) >= MIN_PART_COVERAGE);

        let outline = relation_el(
            1,
            &[("building", "amphitheatre"), ("building:part", "no")],
            outer_members(&[100, 101, 102, 103]),
        );
        // min_height marks the part as elevated, so part_covers_ground() returns false.
        let part = relation_el(
            2,
            &[("building:part", "yes"), ("min_height", "54")],
            outer_members(&[200]),
        );

        let mut ways = outline_ways;
        ways.push(part_way);
        let nodes: Vec<OsmElement> = outline_nodes.into_iter().chain(part_nodes).collect();

        let s = compute_spatial_relation_part_suppression(&[outline, part], &ways, &nodes);
        assert!(!s.contains(&("relation", 1)));
    }

    // A box from (lat0, lon0) to (lat1, lon1) with the given tags, and its corner nodes.
    fn boxed(id: u64, corners: [f64; 4], tags: &[(&str, &str)]) -> (OsmElement, Vec<OsmElement>) {
        let [lat0, lon0, lat1, lon1] = corners;
        let first = id * 10;
        let nodes: Vec<OsmElement> = [(lat0, lon0), (lat0, lon1), (lat1, lon1), (lat1, lon0)]
            .iter()
            .enumerate()
            .map(|(i, &(lat, lon))| node(first + i as u64, lat, lon))
            .collect();
        let mut ids: Vec<u64> = nodes.iter().map(|n| n.id).collect();
        ids.push(first);
        let way = OsmElement {
            r#type: "way".into(),
            id,
            lat: None,
            lon: None,
            nodes: Some(ids),
            tags: Some(
                tags.iter()
                    .map(|(k, v)| (k.to_string(), v.to_string()))
                    .collect(),
            ),
            members: Vec::new(),
        };
        (way, nodes)
    }

    /// A building or part's corners and tags.
    type PartSpec<'a> = ([f64; 4], &'a [(&'a str, &'a str)]);

    // Every way's tags after the outlines are lowered, parts grouped as parsing groups them.
    fn lower_all(specs: &[PartSpec]) -> Vec<HashMap<String, String>> {
        let mut ways = Vec::new();
        let mut nodes = Vec::new();
        for (i, (corners, tags)) in specs.iter().enumerate() {
            let (w, n) = boxed(1 + i as u64, *corners, tags);
            ways.push(w);
            nodes.extend(n);
        }
        let mut groups = PartGroups::new();
        let suppressed = suppress_outlines(
            &[] as &[OsmElement],
            &ways,
            &nodes,
            &mut groups,
            &mut RelationPartGroups::new(),
        );
        let tops = lower_outlines_under_parts(&mut ways, &nodes, &[], &suppressed, &groups);
        ways.into_iter()
            .map(|w| {
                let mut tags = w.tags.unwrap();
                if let Some(top) = tops.get(&w.id) {
                    tags.insert(PARTS_TOP_TAG.to_string(), top.clone());
                }
                tags
            })
            .collect()
    }

    // The outline's tags after the outlines are lowered under the given parts.
    fn lowered(outline: &[(&str, &str)], parts: &[PartSpec]) -> HashMap<String, String> {
        let mut specs = vec![([0.0, 0.0, 0.001, 0.001], outline)];
        specs.extend_from_slice(parts);
        lower_all(&specs).swap_remove(0)
    }

    #[test]
    fn only_storeys_raised_above_the_ground_make_a_podium() {
        // A part from storey 0 stands on the ground beside the raised one.
        let tags = lowered(
            &[("building", "office"), ("height", "60")],
            &[
                (
                    [0.0, 0.0, 0.001, 0.0004],
                    &[
                        ("building:part", "yes"),
                        ("building:min_level", "0"),
                        ("height", "60"),
                    ],
                ),
                (
                    [0.0, 0.0004, 0.001, 0.0007],
                    &[
                        ("building:part", "yes"),
                        ("building:min_level", "5"),
                        ("height", "60"),
                    ],
                ),
            ],
        );
        assert_eq!(tags.get("height").map(String::as_str), Some("60"));
        // A station's roof on posts leaves its hall as it is.
        let hall = lowered(
            &[("building", "train_station")],
            &[(
                [0.0, 0.0, 0.001, 0.001],
                &[("building:part", "roof"), ("min_height", "8")],
            )],
        );
        assert!(!hall.contains_key("height"));
    }

    #[test]
    fn a_part_lowers_only_the_building_it_belongs_to() {
        // A canopy over a kiosk, centred on it and far larger.
        let kiosk = lower_all(&[
            (TOWER, &[("building", "kiosk")]),
            (
                [0.0, 0.0, 0.001, 0.001],
                &[("building:part", "yes"), ("min_height", "8")],
            ),
        ]);
        assert!(!kiosk[0].contains_key("height"));
        // A hall's raised part belongs to the small tower it is centred on, which its own
        // ground parts replace, and not to the block around both.
        let block = lower_all(&[
            (
                [0.0, 0.0, 0.001, 0.001],
                &[("building", "yes"), ("height", "40")],
            ),
            (
                [0.0002, 0.0002, 0.0008, 0.0008],
                &[("building", "yes"), ("height", "10")],
            ),
            (
                [0.0002, 0.0002, 0.0008, 0.0008],
                &[("building:part", "yes"), ("height", "10")],
            ),
            (
                [0.0001, 0.0001, 0.0009, 0.0009],
                &[("building:part", "yes"), ("min_height", "6")],
            ),
        ]);
        assert_eq!(block[0].get("height").map(String::as_str), Some("40"));
    }

    const TOWER: [f64; 4] = [0.0004, 0.0004, 0.0006, 0.0006];

    #[test]
    fn an_outline_under_raised_parts_fills_the_storeys_below_them() {
        // The Empire State Building: its stack starts on storey five, its mast is mapped from the ground.
        let tags = lowered(
            &[
                ("building", "office"),
                ("height", "443.2"),
                ("building:levels", "102"),
            ],
            &[
                (
                    [0.0, 0.0, 0.001, 0.001],
                    &[
                        ("building:part", "yes"),
                        ("building:min_level", "5"),
                        ("height", "75"),
                    ],
                ),
                (TOWER, &[("building:part", "yes"), ("height", "443.2")]),
            ],
        );
        assert_eq!(tags.get("height").map(String::as_str), Some("22.0"));
        assert_eq!(tags.get("roof:shape").map(String::as_str), Some("flat"));
        assert!(!tags.contains_key("building:levels"));
    }

    #[test]
    fn a_housing_block_stands_on_housing_storeys_under_its_parts() {
        // Its parts are lifted three metres a storey, so the podium ends where they start.
        let tags = lowered(
            &[("building", "apartments"), ("building:levels", "12")],
            &[(
                [0.0, 0.0, 0.001, 0.001],
                &[
                    ("building:part", "yes"),
                    ("building:min_level", "5"),
                    ("building:levels", "12"),
                ],
            )],
        );
        assert_eq!(tags.get("height").map(String::as_str), Some("17.0"));
    }

    #[test]
    fn outlines_their_parts_rise_out_of_or_stay_under_keep_their_height() {
        // A canopy raised over a corner of the ground floor.
        let canopy = lowered(
            &[("building", "yes"), ("height", "30")],
            &[(TOWER, &[("building:part", "yes"), ("min_height", "3")])],
        );
        assert_eq!(canopy.get("height").map(String::as_str), Some("30"));
        // A rooftop bulkhead mapped from the ground pokes out of a New York block.
        let roof = lowered(
            &[("building", "yes"), ("height", "47.3")],
            &[(TOWER, &[("building:part", "yes"), ("height", "50")])],
        );
        assert_eq!(roof.get("height").map(String::as_str), Some("47.3"));
        // A low wing mapped as a part of a taller hall.
        let wing = lowered(
            &[("building", "museum"), ("building:levels", "3")],
            &[(TOWER, &[("building:part", "yes"), ("building:levels", "2")])],
        );
        assert_eq!(wing.get("building:levels").map(String::as_str), Some("3"));
        assert!(!roof.contains_key(PARTS_TOP_TAG) && !wing.contains_key(PARTS_TOP_TAG));
    }

    #[test]
    fn an_outline_without_height_marks_how_tall_its_parts_stand() {
        // The Westin Bonaventure: the outline gives no height, its towers 117 m.
        let tags = lowered(
            &[("building", "hotel")],
            &[(
                [0.0, 0.0, 0.0006, 0.0007],
                &[("building:part", "yes"), ("height", "117.4")],
            )],
        );
        assert_eq!(tags.get(PARTS_TOP_TAG).map(String::as_str), Some("117.4"));
        assert!(!tags.contains_key("height"));
    }
}

#[cfg(test)]
mod osm_xml_tests {
    use super::*;
    use std::io::Cursor;

    fn parse(xml: &str) -> (OsmData, Option<LLBBox>) {
        parse_osm_xml(Cursor::new(xml.as_bytes())).expect("valid OSM XML")
    }

    fn find<'a>(data: &'a OsmData, kind: &str, id: u64) -> &'a OsmElement {
        data.elements
            .iter()
            .find(|e| e.r#type == kind && e.id == id)
            .unwrap_or_else(|| panic!("missing {kind} {id}"))
    }

    // Testing every element kind: tagged node, bare node, way (nd refs + tags),
    // relation (member + tags), and a <bounds> element.
    const SAMPLE: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<osm version="0.6" generator="test">
  <bounds minlat="1.0" minlon="2.0" maxlat="3.0" maxlon="4.0"/>
  <node id="10" lat="1.5" lon="2.5"><tag k="amenity" v="cafe"/></node>
  <node id="11" lat="1.6" lon="2.6"/>
  <way id="20">
    <nd ref="10"/>
    <nd ref="11"/>
    <tag k="building" v="yes"/>
    <tag k="name" v="Ben &amp; Jerry"/>
  </way>
  <relation id="30">
    <member type="way" ref="20" role="outer"/>
    <tag k="type" v="multipolygon"/>
  </relation>
</osm>"#;

    // A beach mapped as a multipolygon whose outer ring is split over two ways, with one of
    // the joins outside the bbox, as the Baltic beaches are.
    const SPLIT_BEACH: &str = r#"<osm version="0.6">
  <bounds minlat="54.800" minlon="18.370" maxlat="54.810" maxlon="18.390"/>
  <node id="1" lat="54.802" lon="18.385"/>
  <node id="2" lat="54.802" lon="18.395"/>
  <node id="3" lat="54.804" lon="18.395"/>
  <node id="4" lat="54.804" lon="18.385"/>
  <way id="20"><nd ref="1"/><nd ref="2"/><nd ref="3"/></way>
  <way id="21"><nd ref="3"/><nd ref="4"/><nd ref="1"/></way>
  <relation id="30">
    <member type="way" ref="20" role="outer"/>
    <member type="way" ref="21" role="outer"/>
    <tag k="type" v="multipolygon"/>
    <tag k="natural" v="beach"/>
    <tag k="surface" v="sand"/>
  </relation>
</osm>"#;

    #[test]
    fn a_split_area_relation_arrives_as_one_closed_ring() {
        let (data, bounds) = parse(SPLIT_BEACH);
        let (elements, _, _, _, _) = parse_osm_data(
            data,
            bounds.unwrap(),
            false,
            &crate::projection::ProjectionSpec::local(1.0),
        );
        let rel = elements
            .iter()
            .find_map(|e| match e {
                ProcessedElement::Relation(r) if r.id == 30 => Some(r),
                _ => None,
            })
            .expect("the beach relation is kept");
        assert_eq!(rel.members.len(), 1, "two open ways make one ring");
        assert_eq!(rel.members[0].role, ProcessedMemberRole::Outer);
        let ring = &rel.members[0].way.nodes;
        let (first, last) = (&ring[0], ring.last().unwrap());
        assert_eq!((first.x, first.z), (last.x, last.z), "the ring is closed");
        assert!(rel.members[0].way.id >= 1 << 61, "the ring has its own id");
        let coords: Vec<(i32, i32)> = ring.iter().map(|n| (n.x, n.z)).collect();
        assert!(
            !crate::floodfill::flood_fill_area(&coords, None).is_empty(),
            "the ring fills, instead of leaving an outline"
        );
    }

    #[test]
    fn only_a_skylight_of_no_building_is_marked() {
        let marked = |tags: &str, more: &str| {
            let xml = format!(
                r#"<osm version="0.6">
  <bounds minlat="54.800" minlon="18.370" maxlat="54.803" maxlon="18.375"/>
  <node id="1" lat="54.8010" lon="18.3710"/><node id="2" lat="54.8010" lon="18.3720"/>
  <node id="3" lat="54.8015" lon="18.3720"/><node id="4" lat="54.8015" lon="18.3710"/>
  <node id="5" lat="54.8005" lon="18.3705"/><node id="6" lat="54.8005" lon="18.3725"/>
  <node id="7" lat="54.8020" lon="18.3725"/><node id="8" lat="54.8020" lon="18.3705"/>
  <way id="20"><nd ref="1"/><nd ref="2"/><nd ref="3"/><nd ref="4"/><nd ref="1"/>
    <tag k="building:part" v="yes"/><tag k="window" v="skylight"/>{tags}</way>
  {more}
</osm>"#
            );
            let elements = parse_local(&xml);
            let way = elements.iter().find(|e| e.id() == 20).expect("the part");
            way.tags().contains_key(skylights::TAG)
        };
        let member = |role: &str| {
            format!(
                r#"<relation id="30"><member type="way" ref="20" role="{role}"/>
                <tag k="type" v="building"/></relation>"#
            )
        };
        assert!(marked("", ""));
        assert!(!marked(r#"<tag k="height" v="99999"/>"#, ""));
        for role in ["part", "outline", "roof", ""] {
            assert!(!marked("", &member(role)), "role {role:?}");
        }
        let around = r#"<way id="21"><nd ref="5"/><nd ref="6"/><nd ref="7"/><nd ref="8"/>
            <nd ref="5"/><tag k="building" v="yes"/></way>"#;
        assert!(!marked("", around));
    }

    /// A pier or a square relation split over open ways gets the same assembled ring.
    #[test]
    fn a_split_pier_relation_arrives_as_one_closed_ring() {
        for tag in [
            r#"<tag k="man_made" v="pier"/>"#,
            r#"<tag k="highway" v="pedestrian"/>"#,
            r#"<tag k="highway" v="footway"/>"#,
            r#"<tag k="area:highway" v="footway"/>"#,
            r#"<tag k="place" v="square"/>"#,
        ] {
            split_relation_closes(&SPLIT_BEACH.replace(r#"<tag k="natural" v="beach"/>"#, tag));
        }
    }

    fn split_relation_closes(xml: &str) {
        let (data, bounds) = parse(xml);
        let (elements, _, _, _, _) = parse_osm_data(
            data,
            bounds.unwrap(),
            false,
            &crate::projection::ProjectionSpec::local(1.0),
        );
        let rel = elements
            .iter()
            .find_map(|e| match e {
                ProcessedElement::Relation(r) if r.id == 30 => Some(r),
                _ => None,
            })
            .expect("the relation is kept");
        assert_eq!(rel.members.len(), 1, "two open ways make one ring");
        let ring = &rel.members[0].way.nodes;
        let (first, last) = (&ring[0], ring.last().unwrap());
        assert_eq!((first.x, first.z), (last.x, last.z), "the ring is closed");
    }

    fn relation(elements: &[ProcessedElement], id: u64) -> &ProcessedRelation {
        elements
            .iter()
            .find_map(|e| match e {
                ProcessedElement::Relation(r) if r.id == id => Some(r),
                _ => None,
            })
            .expect("the relation is kept")
    }

    // A wood with a clearing, rings closed, roles as given.
    fn wood(outer: &str, clearing: &str, way_tags: &str) -> String {
        wood_tagged(
            outer,
            clearing,
            way_tags,
            r#"<tag k="landuse" v="forest"/>"#,
        )
    }

    fn wood_tagged(outer: &str, clearing: &str, way_tags: &str, rel_tags: &str) -> String {
        format!(
            r#"<osm version="0.6">
  <bounds minlat="54.800" minlon="18.370" maxlat="54.810" maxlon="18.390"/>
  <node id="1" lat="54.801" lon="18.371"/>
  <node id="2" lat="54.801" lon="18.389"/>
  <node id="3" lat="54.809" lon="18.389"/>
  <node id="4" lat="54.809" lon="18.371"/>
  <node id="5" lat="54.803" lon="18.375"/>
  <node id="6" lat="54.803" lon="18.385"/>
  <node id="7" lat="54.807" lon="18.385"/>
  <node id="8" lat="54.807" lon="18.375"/>
  <way id="20"><nd ref="1"/><nd ref="2"/><nd ref="3"/><nd ref="4"/><nd ref="1"/>{way_tags}</way>
  <way id="21"><nd ref="5"/><nd ref="6"/><nd ref="7"/><nd ref="8"/><nd ref="5"/></way>
  <relation id="30">
    <member type="way" ref="20" role="{outer}"/>
    <member type="way" ref="21" role="{clearing}"/>
    <tag k="type" v="multipolygon"/>
    {rel_tags}
  </relation>
</osm>"#
        )
    }

    // The same wood with its outer ring split over two ways, and more members as given.
    fn split_wood(members: &str, ways: &str) -> String {
        format!(
            r#"<osm version="0.6">
  <bounds minlat="54.800" minlon="18.370" maxlat="54.810" maxlon="18.390"/>
  <node id="1" lat="54.801" lon="18.371"/>
  <node id="2" lat="54.801" lon="18.389"/>
  <node id="3" lat="54.809" lon="18.389"/>
  <node id="4" lat="54.809" lon="18.371"/>
  <node id="5" lat="54.803" lon="18.375"/>
  <node id="6" lat="54.803" lon="18.385"/>
  <node id="7" lat="54.807" lon="18.385"/>
  <node id="8" lat="54.807" lon="18.375"/>
  <node id="9" lat="54.805" lon="18.380"/>
  <way id="21"><nd ref="5"/><nd ref="6"/><nd ref="7"/><nd ref="8"/><nd ref="5"/></way>
  <way id="22"><nd ref="1"/><nd ref="2"/><nd ref="3"/></way>
  <way id="23"><nd ref="3"/><nd ref="4"/><nd ref="1"/></way>
  {ways}
  <relation id="31">
    <member type="way" ref="22" role="outer"/>
    <member type="way" ref="23" role="outer"/>
    {members}
    <tag k="type" v="multipolygon"/>
    <tag k="landuse" v="forest"/>
  </relation>
</osm>"#
        )
    }

    fn roles_of(rel: &ProcessedRelation) -> Vec<ProcessedMemberRole> {
        rel.members.iter().map(|m| m.role.clone()).collect()
    }

    #[test]
    fn a_blank_ring_in_a_split_outer_is_its_hole() {
        let elements = parse_local(&split_wood(r#"<member type="way" ref="21" role=""/>"#, ""));
        assert_eq!(
            roles_of(relation(&elements, 31)),
            vec![ProcessedMemberRole::Outer, ProcessedMemberRole::Inner]
        );
    }

    #[test]
    fn a_stray_blank_way_does_not_break_the_ring() {
        let elements = parse_local(&split_wood(
            r#"<member type="way" ref="24" role=""/>"#,
            r#"<way id="24"><nd ref="1"/><nd ref="9"/></way>"#,
        ));
        let rel = relation(&elements, 31);
        assert_eq!(roles_of(rel), vec![ProcessedMemberRole::Outer]);
        let ring = &rel.members[0].way.nodes;
        assert_eq!(
            (ring[0].x, ring[0].z),
            (ring[ring.len() - 1].x, ring[ring.len() - 1].z)
        );
    }

    fn parse_local(xml: &str) -> Vec<ProcessedElement> {
        let (data, bounds) = parse(xml);
        let spec = crate::projection::ProjectionSpec::local(1.0);
        parse_osm_data(data, bounds.unwrap(), false, &spec).0
    }

    // Parts mapped beside a building's outline, a building relation and an outline kept
    // beside a small part, for what parsing hands the parts and the outline.
    const PARTS_AND_OUTLINES: &str = r##"<?xml version="1.0" encoding="UTF-8"?>
<osm version="0.6" generator="test">
  <bounds minlat="54.6280" minlon="9.9290" maxlat="54.6340" maxlon="9.9330"/>
  <node id="1" lat="54.629" lon="9.93"/>
  <node id="2" lat="54.629" lon="9.932"/>
  <node id="3" lat="54.63" lon="9.932"/>
  <node id="4" lat="54.63" lon="9.93"/>
  <node id="5" lat="54.629" lon="9.93"/>
  <node id="6" lat="54.629" lon="9.9314"/>
  <node id="7" lat="54.63" lon="9.9314"/>
  <node id="8" lat="54.63" lon="9.93"/>
  <node id="9" lat="54.6291" lon="9.9315"/>
  <node id="10" lat="54.6291" lon="9.9318"/>
  <node id="11" lat="54.6294" lon="9.9318"/>
  <node id="12" lat="54.6294" lon="9.9315"/>
  <node id="21" lat="54.631" lon="9.93"/>
  <node id="22" lat="54.631" lon="9.932"/>
  <node id="23" lat="54.632" lon="9.932"/>
  <node id="24" lat="54.632" lon="9.93"/>
  <node id="25" lat="54.6311" lon="9.9301"/>
  <node id="26" lat="54.6311" lon="9.9307"/>
  <node id="27" lat="54.6315" lon="9.9307"/>
  <node id="28" lat="54.6315" lon="9.9301"/>
  <node id="31" lat="54.6325" lon="9.93"/>
  <node id="32" lat="54.6325" lon="9.932"/>
  <node id="33" lat="54.6335" lon="9.932"/>
  <node id="34" lat="54.6335" lon="9.93"/>
  <node id="35" lat="54.6326" lon="9.9301"/>
  <node id="36" lat="54.6326" lon="9.9319"/>
  <node id="37" lat="54.6334" lon="9.9319"/>
  <node id="38" lat="54.6334" lon="9.9301"/>
  <way id="100"><nd ref="1"/><nd ref="2"/><nd ref="3"/><nd ref="4"/><nd ref="1"/><tag k="building" v="cathedral"/><tag k="amenity" v="place_of_worship"/><tag k="wikidata" v="Q1"/><tag k="roof:colour" v="#d0d0d0"/><tag k="building:architecture" v="gothic"/><tag k="building:material" v="stone"/></way>
  <way id="200"><nd ref="5"/><nd ref="6"/><nd ref="7"/><nd ref="8"/><nd ref="5"/><tag k="building:part" v="yes"/><tag k="height" v="33"/></way>
  <way id="201"><nd ref="9"/><nd ref="10"/><nd ref="11"/><nd ref="12"/><nd ref="9"/><tag k="building:part" v="tower"/><tag k="man_made" v="tower"/><tag k="height" v="60"/><tag k="roof:colour" v="#ff0000"/></way>
  <way id="110"><nd ref="21"/><nd ref="22"/><nd ref="23"/><nd ref="24"/><nd ref="21"/><tag k="building" v="hotel"/></way>
  <way id="210"><nd ref="25"/><nd ref="26"/><nd ref="27"/><nd ref="28"/><nd ref="25"/><tag k="building:part" v="yes"/><tag k="height" v="117.4"/></way>
  <way id="120"><nd ref="31"/><nd ref="32"/><nd ref="33"/><nd ref="34"/><nd ref="31"/><tag k="building" v="church"/></way>
  <way id="121"><nd ref="35"/><nd ref="36"/><nd ref="37"/><nd ref="38"/><nd ref="35"/></way>
  <relation id="300"><member type="way" ref="120" role="outline"/><member type="relation" ref="301" role="part"/><tag k="type" v="building"/></relation>
  <relation id="301"><member type="way" ref="121" role="outer"/><tag k="type" v="multipolygon"/><tag k="building:part" v="yes"/><tag k="height" v="20"/></relation>
</osm>"##;

    fn way_tags(elements: &[ProcessedElement], id: u64) -> &HashMap<String, String> {
        elements
            .iter()
            .find_map(|e| match e {
                ProcessedElement::Way(w) if w.id == id => Some(&w.tags),
                _ => None,
            })
            .unwrap_or_else(|| panic!("way {id} is kept"))
    }

    #[test]
    fn facade_colours_follow_the_same_inheritance_as_materials() {
        let xml = PARTS_AND_OUTLINES
            .replace(
                r#"<tag k="building" v="cathedral"/>"#,
                r#"<tag k="building" v="cathedral"/><tag k="building:facade:colour" v="sandybrown"/>"#,
            )
            .replace(
                r#"<tag k="building:part" v="tower"/>"#,
                r#"<tag k="building:part" v="tower"/><tag k="building:facade:colour" v="grey"/>"#,
            );
        let elements = parse_local(&xml);
        assert_eq!(way_tags(&elements, 200)["building:colour"], "sandybrown");
        assert_eq!(way_tags(&elements, 201)["building:colour"], "grey");
        let own = xml.replace(
            r#"<tag k="building" v="cathedral"/>"#,
            r#"<tag k="building" v="cathedral"/><tag k="building:colour" v="white"/>"#,
        );
        assert_eq!(
            way_tags(&parse_local(&own), 200)["building:colour"],
            "white"
        );
    }

    #[test]
    fn parts_are_built_as_the_building_they_belong_to() {
        let elements = parse_local(PARTS_AND_OUTLINES);
        let get = |id: u64, k: &str| way_tags(&elements, id).get(k).map(String::as_str);
        // An untyped part is the cathedral, of its stone, roof and style.
        assert_eq!(get(200, "building:part"), Some("cathedral"));
        assert_eq!(get(200, "building:material"), Some("stone"));
        assert_eq!(get(200, "roof:colour"), Some("#d0d0d0"));
        assert_eq!(get(200, "building:architecture"), Some("gothic"));
        // What other features read stays off the part, under the outline's namespace.
        assert_eq!(get(200, "amenity"), None);
        assert_eq!(get(200, "wikidata"), None);
        assert_eq!(get(200, "arnis:outline:amenity"), Some("place_of_worship"));
        assert_eq!(get(200, "arnis:outline:wikidata"), Some("Q1"));
        // A typed part keeps its type and its own roof, and knows its building.
        assert_eq!(get(201, "building:part"), Some("tower"));
        assert_eq!(get(201, "roof:colour"), Some("#ff0000"));
        assert_eq!(get(201, "arnis:outline:building"), Some("cathedral"));
        // A part relation of a building relation is the church its outline is.
        assert_eq!(
            relation(&elements, 301)
                .tags
                .get("building:part")
                .map(String::as_str),
            Some("church")
        );
        // An outline kept beside its small part knows how tall the part stands.
        assert_eq!(get(110, PARTS_TOP_TAG), Some("117.4"));
        assert_eq!(get(210, "building:part"), Some("hotel"));
    }

    #[test]
    fn blank_roles_are_read_from_the_rings() {
        let elements = parse_local(&wood("", "", ""));
        let roles: Vec<_> = relation(&elements, 30)
            .members
            .iter()
            .map(|m| (m.way.id, m.role.clone()))
            .collect();
        assert_eq!(
            roles,
            vec![
                (20, ProcessedMemberRole::Outer),
                (21, ProcessedMemberRole::Inner)
            ],
            "the ring inside the other is its hole"
        );
        let elements = parse_local(&wood("outer", "", ""));
        assert_eq!(
            relation(&elements, 30).members[1].role,
            ProcessedMemberRole::Inner
        );
    }

    #[test]
    fn an_outer_way_repeating_its_relation_leaves_the_hole_to_it() {
        let way_kept = |xml: String| {
            parse_local(&xml)
                .iter()
                .any(|e| matches!(e, ProcessedElement::Way(w) if w.id == 20))
        };
        let forest = r#"<tag k="landuse" v="forest"/><tag k="name" v="Hart"/><tag k="wikipedia" v="pl:Hart"/>"#;
        assert!(
            !way_kept(wood("outer", "inner", forest)),
            "the relation draws it"
        );
        assert!(
            !way_kept(wood("outer", "", forest)),
            "a blank-role clearing is a hole too"
        );
        assert!(way_kept(wood(
            "outer",
            "",
            r#"<tag k="landuse" v="meadow"/>"#
        )));
        let fenced = r#"<tag k="landuse" v="forest"/><tag k="barrier" v="fence"/>"#;
        assert!(
            way_kept(wood("outer", "inner", fenced)),
            "the fence is its own"
        );
        // A relation that draws no area leaves its ways alone.
        let tank = r#"<tag k="man_made" v="storage_tank"/>"#;
        assert!(way_kept(wood_tagged("outer", "inner", tank, tank)));
        let elements = parse_local(&wood("outer", "inner", forest));
        assert_eq!(relation(&elements, 30).members[0].way.id, 20);
    }

    #[test]
    fn split_rings_keep_the_clip_margin() {
        let (data, bounds) = parse(SPLIT_BEACH);
        let spec = crate::projection::ProjectionSpec {
            clip_pad: 64,
            ..crate::projection::ProjectionSpec::local(1.0)
        };
        let (elements, xzbbox, _, _, _) = parse_osm_data(data, bounds.unwrap(), false, &spec);
        let ring = &relation(&elements, 30).members[0].way.nodes;
        let max_x = ring.iter().map(|n| n.x).max().unwrap();
        assert_eq!(
            max_x,
            xzbbox.max_x() + 64,
            "the beach runs on into the margin"
        );
    }

    // Across x = 0: a tilted field 900 m long, a Parthenon 280 m long, two fields mapped as
    // multipolygons, one ring closed and one in two ways, a castle mapped as one, and a
    // plain building 270 m long.
    const ACROSS_THE_SEAM: &str = r#"<osm version="0.6">
  <node id="1" lat="47.9975" lon="10.9940"/>
  <node id="2" lat="47.9990" lon="11.0060"/>
  <node id="3" lat="48.0025" lon="11.0058"/>
  <node id="4" lat="48.0010" lon="10.9938"/>
  <node id="5" lat="47.9995" lon="10.9970"/>
  <node id="6" lat="47.9995" lon="11.0008"/>
  <node id="7" lat="48.0003" lon="11.0008"/>
  <node id="8" lat="48.0003" lon="10.9970"/>
  <way id="40"><nd ref="1"/><nd ref="2"/><nd ref="3"/><nd ref="4"/><nd ref="1"/>
    <tag k="landuse" v="farmland"/></way>
  <way id="41"><nd ref="5"/><nd ref="6"/><nd ref="7"/><nd ref="8"/><nd ref="5"/>
    <tag k="building" v="yes"/><tag k="wikidata" v="Q35525"/></way>
  <node id="11" lat="48.0030" lon="10.9950"/>
  <node id="12" lat="48.0030" lon="11.0050"/>
  <node id="13" lat="48.0045" lon="11.0052"/>
  <node id="14" lat="48.0045" lon="10.9948"/>
  <way id="42"><nd ref="11"/><nd ref="12"/><nd ref="13"/><nd ref="14"/><nd ref="11"/></way>
  <relation id="50">
    <member type="way" ref="42" role="outer"/>
    <tag k="type" v="multipolygon"/><tag k="landuse" v="farmland"/>
  </relation>
  <node id="21" lat="47.9960" lon="10.9950"/>
  <node id="22" lat="47.9960" lon="11.0050"/>
  <node id="23" lat="47.9970" lon="11.0052"/>
  <node id="24" lat="47.9970" lon="10.9948"/>
  <way id="43"><nd ref="21"/><nd ref="22"/><nd ref="23"/></way>
  <way id="44"><nd ref="23"/><nd ref="24"/><nd ref="21"/></way>
  <relation id="51">
    <member type="way" ref="43" role="outer"/>
    <member type="way" ref="44" role="outer"/>
    <tag k="type" v="multipolygon"/><tag k="landuse" v="farmland"/>
  </relation>
  <node id="31" lat="48.0012" lon="10.9960"/>
  <node id="32" lat="48.0012" lon="11.0005"/>
  <node id="33" lat="48.0018" lon="11.0005"/>
  <node id="34" lat="48.0018" lon="10.9960"/>
  <way id="45"><nd ref="31"/><nd ref="32"/><nd ref="33"/><nd ref="34"/><nd ref="31"/></way>
  <relation id="52">
    <member type="way" ref="45" role="outer"/>
    <tag k="type" v="multipolygon"/><tag k="historic" v="castle"/>
    <tag k="wikidata" v="Q2206135"/>
  </relation>
  <node id="35" lat="48.0004" lon="10.9965"/>
  <node id="36" lat="48.0004" lon="11.0002"/>
  <node id="37" lat="48.0008" lon="11.0002"/>
  <node id="38" lat="48.0008" lon="10.9965"/>
  <way id="46"><nd ref="35"/><nd ref="36"/><nd ref="37"/><nd ref="38"/><nd ref="35"/>
    <tag k="building" v="yes"/></way>
</osm>"#;

    #[test]
    fn two_one_world_areas_lay_out_a_field_and_place_a_model_alike() {
        use crate::element_processing::field_texture::{FieldLayout, FieldPreset, FRAME_TAG};
        let spec = crate::projection::ProjectionSpec {
            kind: crate::projection::ProjectionKind::WebMercator,
            origin: Some((48.0, 11.0)),
            scale: 1.0,
            clip_pad: crate::one_world::CLIP_PAD_BLOCKS,
            model_footprints: true,
        };
        let area = |bbox: LLBBox| parse_osm_data(parse(ACROSS_THE_SEAM).0, bbox, false, &spec).0;
        let west = area(LLBBox::new(47.995, 10.99, 48.005, 11.0).unwrap());
        let east = area(LLBBox::new(47.995, 11.0, 48.005, 11.01).unwrap());
        let way = |elements: &[ProcessedElement], id: u64| {
            elements
                .iter()
                .find_map(|e| match e {
                    ProcessedElement::Way(w) if w.id == id => Some(w.clone()),
                    _ => None,
                })
                .unwrap()
        };

        let (a, b) = (way(&west, 40), way(&east, 40));
        assert_ne!(
            a.nodes, b.nodes,
            "each area keeps its own part of the field"
        );
        assert!(a.tags.contains_key(FRAME_TAG));
        let (a, b) = (
            FieldLayout::of_way(FieldPreset::Patchwork, 1.0, &a).unwrap(),
            FieldLayout::of_way(FieldPreset::Patchwork, 1.0, &b).unwrap(),
        );
        for x in (-128..=128).step_by(2) {
            for z in (-250..=250).step_by(2) {
                assert_eq!(a.plot_at(x, z), b.plot_at(x, z), "({x}, {z})");
            }
        }

        let (a, b) = (way(&west, 41), way(&east, 41));
        assert_ne!(a.nodes, b.nodes, "the east area cuts the building");
        let whole = crate::models_3d::whole_footprint(&a.tags);
        assert!(whole.is_some());
        assert_eq!(whole, crate::models_3d::whole_footprint(&b.tags));

        let relation = |elements: &[ProcessedElement], id: u64| {
            elements
                .iter()
                .find_map(|e| match e {
                    ProcessedElement::Relation(r) if r.id == id => Some(r.clone()),
                    _ => None,
                })
                .unwrap()
        };
        // A multipolygon field's outer ring is laid out as landuse lays it out: under its own
        // id, with the relation's tags and the ring's frame.
        for (id, ring) in [(50, 42), (51, assembled_ring_id(51, false, 0))] {
            let field = |elements: &[ProcessedElement]| {
                let r = relation(elements, id);
                assert_eq!(r.members.len(), 1, "{id}");
                let member = &r.members[0].way;
                assert_eq!(member.id, ring, "{id}");
                let mut tags = r.tags.clone();
                tags.extend(
                    member
                        .tags
                        .get_key_value(FRAME_TAG)
                        .map(|(k, v)| (k.clone(), v.clone())),
                );
                assert!(tags.contains_key(FRAME_TAG), "{id}");
                let way = ProcessedWay {
                    id: member.id,
                    nodes: member.nodes.clone(),
                    tags,
                };
                let zs = member.nodes.iter().map(|n| n.z);
                let span = zs.clone().min().unwrap()..=zs.max().unwrap();
                (
                    FieldLayout::of_way(FieldPreset::Patchwork, 1.0, &way).unwrap(),
                    span,
                )
            };
            let ((a, span), (b, _)) = (field(&west), field(&east));
            for x in (-120..=120).step_by(4) {
                for z in span.clone().step_by(4) {
                    assert_eq!(a.plot_at(x, z), b.plot_at(x, z), "{id} ({x}, {z})");
                }
            }
        }
        let (a, b) = (relation(&west, 52), relation(&east, 52));
        assert_ne!(a.members[0].way.nodes, b.members[0].way.nodes);
        let whole = crate::models_3d::whole_footprint(&a.tags);
        assert!(whole.is_some());
        assert_eq!(whole, crate::models_3d::whole_footprint(&b.tags));

        // A building the east area cuts is weighed against a model's footprint as mapped.
        let (a, b) = (way(&west, 46), way(&east, 46));
        assert_ne!(a.nodes, b.nodes);
        assert_eq!(crate::models_3d::whole_footprint(&a.tags), None, "not cut");
        let whole = crate::models_3d::whole_footprint(&b.tags);
        assert_eq!(whole.map(|(_, b)| b[2]), a.nodes.iter().map(|n| n.x).max());

        // A plain run places models from what it holds, as before.
        let plain = parse_osm_data(
            parse(ACROSS_THE_SEAM).0,
            LLBBox::new(47.995, 11.0, 48.005, 11.01).unwrap(),
            false,
            &crate::projection::ProjectionSpec::local(1.0),
        )
        .0;
        assert!(plain
            .iter()
            .all(|e| crate::models_3d::whole_footprint(e.tags()).is_none()));
    }

    #[test]
    fn two_one_world_areas_hide_the_same_buildings_under_a_turned_landmark() {
        const TURNED: &str = r#"<osm version="0.6">
  <node id="1" lat="48.0030" lon="11.0020"/>
  <node id="2" lat="48.0000" lon="11.0065"/>
  <node id="3" lat="47.9970" lon="11.0020"/>
  <node id="4" lat="48.0000" lon="10.9975"/>
  <way id="10"><nd ref="1"/><nd ref="2"/><nd ref="3"/></way>
  <way id="11"><nd ref="1"/><nd ref="4"/><nd ref="3"/></way>
  <relation id="20">
    <member type="way" ref="10" role="outline"/>
    <member type="way" ref="11" role="outline"/>
    <tag k="type" v="building"/><tag k="building" v="yes"/><tag k="wikidata" v="Q35525"/>
  </relation>
  <node id="31" lat="47.9995" lon="10.9985"/>
  <node id="32" lat="47.9995" lon="11.0035"/>
  <node id="33" lat="48.0005" lon="11.0035"/>
  <node id="34" lat="48.0005" lon="10.9985"/>
  <way id="12"><nd ref="31"/><nd ref="32"/><nd ref="33"/><nd ref="34"/><nd ref="31"/>
    <tag k="building:part" v="yes"/></way>
  <node id="41" lat="48.0022" lon="10.9978"/>
  <node id="42" lat="48.0022" lon="11.0002"/>
  <node id="43" lat="48.0026" lon="11.0002"/>
  <node id="44" lat="48.0026" lon="10.9978"/>
  <way id="13"><nd ref="41"/><nd ref="42"/><nd ref="43"/><nd ref="44"/><nd ref="41"/>
    <tag k="building" v="yes"/></way>
</osm>"#;
        let spec = crate::projection::ProjectionSpec {
            kind: crate::projection::ProjectionKind::WebMercator,
            origin: Some((48.0, 11.0)),
            scale: 1.0,
            clip_pad: crate::one_world::CLIP_PAD_BLOCKS,
            model_footprints: true,
        };
        for (west, east) in [(10.99, 11.0), (11.0, 11.01)] {
            let bbox = LLBBox::new(47.995, west, 48.005, east).unwrap();
            let elements = parse_osm_data(parse(TURNED).0, bbox, false, &spec).0;
            assert!(
                elements.iter().any(|e| e.id() == 13),
                "both hold the neighbour"
            );
            let found = crate::models_3d::wikidata::prescan_stubbed(&elements, &HashSet::new());
            assert_eq!(found.suppressed_ids, [("relation", 20), ("way", 12)].into());
        }
    }

    /// Id, corners as (lat, lon) in hundred-thousandths of a degree, and tags.
    type MappedWay<'a> = (u64, &'a [(i32, i32)], &'a str);

    fn landmark_map(ways: &[MappedWay], relations: &str) -> OsmData {
        let (mut nodes, mut lines) = (String::new(), String::new());
        for (id, corners, tags) in ways {
            lines += &format!("<way id=\"{id}\">");
            for (i, (lat, lon)) in corners.iter().enumerate() {
                let node = id * 100 + i as u64;
                let (lat, lon) = (f64::from(*lat) / 1e5, f64::from(*lon) / 1e5);
                nodes += &format!("<node id=\"{node}\" lat=\"{lat}\" lon=\"{lon}\"/>");
                lines += &format!("<nd ref=\"{node}\"/>");
            }
            lines += &format!("<nd ref=\"{}\"/>{tags}</way>", id * 100);
        }
        parse(&format!(
            "<osm version=\"0.6\">{nodes}{lines}{relations}</osm>"
        ))
        .0
    }

    const PART_TAG: &str = r#"<tag k="building:part" v="yes"/>"#;
    const HOUSE_TAG: &str = r#"<tag k="building" v="yes"/>"#;

    fn hidden_ids(data: OsmData, bbox: LLBBox, one_world: bool) -> Vec<(&'static str, u64)> {
        let spec = crate::projection::ProjectionSpec {
            kind: crate::projection::ProjectionKind::WebMercator,
            origin: Some((0.0, 0.0)),
            scale: 1.0,
            clip_pad: if one_world {
                crate::one_world::CLIP_PAD_BLOCKS
            } else {
                0
            },
            model_footprints: one_world,
        };
        let elements = parse_osm_data(data, bbox, false, &spec).0;
        let found = crate::models_3d::wikidata::prescan_stubbed(&elements, &HashSet::new());
        let mut ids: Vec<_> = found.suppressed_ids.into_iter().collect();
        ids.sort_unstable();
        ids
    }

    #[test]
    fn a_landmarks_own_parts_are_hidden_however_far_they_overhang() {
        // The landmark is turned; parts 2 and 3 lie mostly over its edge, house 4 as they do.
        let turned = [(200, 100), (300, 200), (200, 300), (100, 200)];
        let over = |lat: i32, lon: i32| {
            [
                (lat, lon),
                (lat, lon + 50),
                (lat + 50, lon + 50),
                (lat + 50, lon),
            ]
        };
        let landmark = r#"<tag k="building" v="yes"/><tag k="wikidata" v="Q35525"/>"#;
        let ways: [MappedWay; 4] = [
            (1, &turned, landmark),
            (2, &over(110, 110), PART_TAG),
            (3, &over(240, 110), ""),
            (4, &over(110, 240), HOUSE_TAG),
        ];
        let relations = r#"
          <relation id="9"><member type="way" ref="3" role="outer"/>
            <tag k="type" v="multipolygon"/><tag k="building:part" v="yes"/></relation>
          <relation id="10"><member type="way" ref="1" role="outline"/>
            <member type="way" ref="2" role="part"/><member type="relation" ref="9" role="part"/>
            <tag k="type" v="building"/></relation>"#;
        let bbox = LLBBox::new(0.0, 0.0, 0.004, 0.004).unwrap();
        let hidden = hidden_ids(landmark_map(&ways, relations), bbox, false);
        assert_eq!(hidden, [("relation", 9), ("way", 1), ("way", 2)]);
    }

    #[test]
    fn two_one_world_areas_weigh_a_cut_building_relation_alike() {
        // Neighbour relation 9 reaches far west; what the east area keeps of it is mostly on
        // the landmark, the whole is not.
        let ways: [MappedWay; 2] = [
            (
                1,
                &[(200, -115), (300, -10), (200, 100), (100, -10)],
                r#"<tag k="building" v="yes"/><tag k="wikidata" v="Q35525"/>"#,
            ),
            (
                2,
                &[
                    (190, -250),
                    (190, -60),
                    (200, -60),
                    (201, -60),
                    (202, -60),
                    (203, -60),
                    (204, -60),
                    (205, -60),
                    (206, -60),
                    (210, -60),
                    (210, -250),
                ],
                "",
            ),
        ];
        let relations = r#"<relation id="9"><member type="way" ref="2" role="outline"/>
            <tag k="type" v="building"/><tag k="building" v="yes"/></relation>"#;
        for (west, east) in [(-0.01, 0.0), (0.0, 0.01)] {
            let bbox = LLBBox::new(0.0, west, 0.004, east).unwrap();
            let hidden = hidden_ids(landmark_map(&ways, relations), bbox, true);
            assert_eq!(hidden, [("way", 1)], "{west}");
        }
    }

    #[test]
    fn parses_bounds_into_llbbox() {
        let (_, bounds) = parse(SAMPLE);
        assert_eq!(bounds, Some(LLBBox::new(1.0, 2.0, 3.0, 4.0).unwrap()));
    }

    #[test]
    fn parses_expected_element_count() {
        let (data, _) = parse(SAMPLE);
        // 2 nodes + 1 way + 1 relation; <bounds> is not an element.
        assert_eq!(data.elements.len(), 4);
    }

    #[test]
    fn parses_node_with_and_without_tags() {
        let (data, _) = parse(SAMPLE);

        let tagged = find(&data, "node", 10);
        assert_eq!(tagged.lat, Some(1.5));
        assert_eq!(tagged.lon, Some(2.5));
        assert_eq!(
            tagged.tags.as_ref().unwrap().get("amenity"),
            Some(&"cafe".to_string())
        );

        // A node with no <tag> children mirrors Overpass JSON: tags is None, not an empty map.
        let bare = find(&data, "node", 11);
        assert_eq!(bare.lat, Some(1.6));
        assert!(bare.tags.is_none());
    }

    #[test]
    fn parses_way_node_refs_and_tags() {
        let (data, _) = parse(SAMPLE);
        let way = find(&data, "way", 20);
        assert_eq!(way.nodes, Some(vec![10, 11]));
        let tags = way.tags.as_ref().unwrap();
        assert_eq!(tags.get("building"), Some(&"yes".to_string()));
        // XML entities in attribute values are unescaped.
        assert_eq!(tags.get("name"), Some(&"Ben & Jerry".to_string()));
    }

    #[test]
    fn parses_relation_members_and_tags() {
        let (data, _) = parse(SAMPLE);
        let relation = find(&data, "relation", 30);
        assert_eq!(relation.members.len(), 1);
        let member = &relation.members[0];
        assert_eq!(member.r#type, "way");
        assert_eq!(member.r#ref, 20);
        assert_eq!(member.r#role, "outer");
        assert_eq!(
            relation.tags.as_ref().unwrap().get("type"),
            Some(&"multipolygon".to_string())
        );
    }

    // Without a <bounds> element, the parser returns None and OsmData::bounds() derives the
    // node-coordinate extent instead.
    const NO_BOUNDS: &str = r#"<osm version="0.6">
  <node id="1" lat="10.0" lon="20.0"/>
  <node id="2" lat="12.0" lon="24.0"/>
  <node id="3" lat="11.0" lon="22.0"/>
</osm>"#;

    #[test]
    fn missing_bounds_falls_back_to_node_extent() {
        let (data, bounds) = parse(NO_BOUNDS);
        assert!(bounds.is_none());
        assert_eq!(
            data.bounds(),
            Some(LLBBox::new(10.0, 20.0, 12.0, 24.0).unwrap())
        );
    }

    #[test]
    fn bounds_is_none_without_located_nodes() {
        let data = OsmData::empty();
        assert!(data.bounds().is_none());
    }

    #[test]
    fn resolve_bbox_precedence() {
        let explicit = LLBBox::new(0.0, 0.0, 1.0, 1.0).unwrap();
        let file = LLBBox::new(5.0, 5.0, 6.0, 6.0).unwrap();
        let (data_with_bounds, _) = parse(SAMPLE);
        let (data_no_bounds, _) = parse(NO_BOUNDS);
        let node_extent = data_no_bounds.bounds().unwrap();

        // 1--bbox wins over a file <bounds>
        assert_eq!(
            resolve_bbox(Some(explicit), Some(file), &data_with_bounds),
            Some(explicit)
        );
        // file <bounds> used when --bbox is absent
        assert_eq!(
            resolve_bbox(None, Some(file), &data_with_bounds),
            Some(file)
        );
        // node-extent fallback when neither --bbox nor <bounds> is present
        assert_eq!(resolve_bbox(None, None, &data_no_bounds), Some(node_extent));
        // nothing resolvable -> None
        assert_eq!(resolve_bbox(None, None, &OsmData::empty()), None);
    }
}

#[cfg(test)]
mod arch_era_tests {
    use super::*;

    fn tags(pairs: &[(&str, &str)]) -> HashMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    #[test]
    fn era_derivation_table() {
        use ArchEra::*;
        let cases: &[(&[(&str, &str)], ArchEra)] = &[
            (&[("historic", "yes")], HistoricOrnate),
            (&[("heritage", "2")], HistoricOrnate),
            (&[("historic", "no")], Unknown),
            (&[("building:architecture", "art_deco")], HistoricOrnate),
            (&[("building:architecture", "brutalist")], PostWarPanel),
            (
                &[
                    ("building:architecture", "stalinist_neoclassicism"),
                    ("start_date", "1952"),
                ],
                HistoricOrnate,
            ),
            (&[("building:architecture", "bauhaus")], Contemporary),
            (&[("start_date", "1890")], TraditionalPreWar),
            (&[("start_date", "1965")], PostWarPanel),
            (&[("start_date", "2003-05")], Contemporary),
            (&[("building:material", "panel")], PostWarPanel),
            (&[("building:material", "brick")], TraditionalPreWar),
            (&[("building:material", "concrete")], Contemporary),
            (&[("building:cladding", "plaster")], TraditionalPreWar),
            (&[("building", "house")], Unknown),
            // a listing makes an old or undated building ornate
            (&[("heritage", "1"), ("start_date", "1902")], HistoricOrnate),
            // but not one put up after the war, nor one of the modern movement
            (&[("heritage", "1"), ("start_date", "1995")], Contemporary),
            (
                &[
                    ("heritage", "yes"),
                    ("building:architecture", "modernism"),
                    ("start_date", "1969"),
                ],
                PostWarPanel,
            ),
            (
                &[
                    ("heritage", "4"),
                    ("building:architecture", "modern"),
                    ("start_date", "1932"),
                ],
                TraditionalPreWar,
            ),
            // an ornate style wins over a later date, the first of a list too
            (
                &[("building:architecture", "baroque"), ("start_date", "1995")],
                HistoricOrnate,
            ),
            (
                &[
                    ("building:architecture", "gothic;baroque"),
                    ("start_date", "1954"),
                ],
                HistoricOrnate,
            ),
            // a listed church dated after the war was rebuilt in its old form
            (
                &[
                    ("building", "church"),
                    ("heritage", "4"),
                    ("start_date", "1954-06-27"),
                ],
                HistoricOrnate,
            ),
        ];
        for (pairs, expected) in cases {
            assert_eq!(building_arch_era(&tags(pairs)), *expected, "tags {pairs:?}");
        }
    }

    #[test]
    fn a_part_takes_the_year_of_its_building() {
        // An undated part of a 1962 tower is postwar, its own date still wins.
        assert_eq!(
            building_arch_era_dated(&tags(&[("building:part", "yes")]), Some(1962)),
            ArchEra::PostWarPanel
        );
        assert_eq!(
            building_arch_era_dated(&tags(&[("building:part", "yes")]), None),
            ArchEra::Unknown
        );
        let seed = seed_with_year(seed_with_hint(4242, StyleHint::Glass), Some(1962));
        assert_eq!(year_from_seed(seed), Some(1962));
        assert_eq!(style_hint_from_seed(seed), StyleHint::Glass);
        assert_eq!(group_key(seed), 4242);
        assert_eq!(
            seed_without_year(seed),
            seed_with_hint(4242, StyleHint::Glass)
        );
        assert_eq!(year_from_seed(seed_with_year(4242, None)), None);
        assert_eq!(year_from_seed(4242), None);
    }

    #[test]
    fn part_hint_fallback_mapping() {
        assert_eq!(
            arch_era_from_hint(StyleHint::Masonry),
            ArchEra::TraditionalPreWar
        );
        assert_eq!(arch_era_from_hint(StyleHint::Glass), ArchEra::Contemporary);
        assert_eq!(arch_era_from_hint(StyleHint::None), ArchEra::Unknown);
    }
}

#[cfg(test)]
mod priority_sort_tests {
    use super::*;

    fn way(id: u64, pairs: &[(&str, &str)]) -> ProcessedElement {
        ProcessedElement::Way(ProcessedWay {
            id,
            nodes: Vec::new(),
            tags: pairs
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
        })
    }

    #[test]
    fn rooftop_fixtures_follow_parts_and_masts() {
        let mut elements = vec![
            way(
                1,
                &[
                    ("power", "generator"),
                    ("generator:source", "solar"),
                    ("location", "roof"),
                ],
            ),
            way(2, &[("aeroway", "helipad")]),
            way(3, &[("man_made", "mast")]),
            way(4, &[("building:part", "yes")]),
            way(5, &[("building", "yes")]),
        ];
        sort_by_priority(&mut elements);
        let order: Vec<_> = elements.iter().map(ProcessedElement::id).collect();
        assert_eq!(order, vec![5, 4, 3, 2, 1]);
    }

    #[test]
    fn landuse_renders_after_everything_it_surrounds() {
        let mut elements = vec![
            way(1, &[("landuse", "meadow")]),
            way(2, &[("man_made", "mast")]),
            way(3, &[("amenity", "parking")]),
            way(4, &[("building:part", "yes")]),
            way(5, &[("highway", "service")]),
            way(6, &[("building", "yes")]),
        ];
        sort_by_priority(&mut elements);
        let order: Vec<u64> = elements.iter().map(ProcessedElement::id).collect();
        assert_eq!(order, vec![6, 5, 3, 4, 2, 1]);
    }

    #[test]
    fn a_building_or_reservoir_with_a_landuse_tag_keeps_its_place() {
        let mut elements = vec![
            way(1, &[("landuse", "meadow")]),
            way(2, &[("building", "retail"), ("landuse", "retail")]),
            way(3, &[("building:part", "yes")]),
            way(4, &[("water", "reservoir"), ("landuse", "reservoir")]),
            way(5, &[("man_made", "pier")]),
        ];
        sort_by_priority(&mut elements);
        let order: Vec<u64> = elements.iter().map(ProcessedElement::id).collect();
        assert_eq!(order, vec![2, 4, 3, 5, 1]);
    }
}

#[cfg(test)]
mod lifecycle_tests {
    use super::*;

    fn tags(pairs: &[(&str, &str)]) -> HashMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    #[test]
    fn buildings_keep_the_source_of_their_outline() {
        let kept = filter_tags(tags(&[
            ("building", "yes"),
            ("source", "cadastre-dgi-fr"),
            ("ref:bag", "363100012345678"),
            ("source:date", "2015"),
        ]));
        assert_eq!(
            kept.get("source").map(String::as_str),
            Some("cadastre-dgi-fr")
        );
        assert!(kept.contains_key("ref:bag"));
        assert!(!kept.contains_key("source:date"));
        // Cadastre building numbers keep their key alone, a GRB reference its
        // prefix alone, and neither survives off a building.
        let prague = filter_tags(tags(&[
            ("building", "yes"),
            ("ref:ruian:building", "21642028"),
            ("ref:ruian:addr", "123"),
        ]));
        assert_eq!(
            prague.get("ref:ruian:building").map(String::as_str),
            Some("")
        );
        assert!(!prague.contains_key("ref:ruian:addr"));
        let oslo = filter_tags(tags(&[
            ("building", "house"),
            ("ref:bygningsnr", "80012345"),
        ]));
        assert_eq!(oslo.get("ref:bygningsnr").map(String::as_str), Some(""));
        let ghent = filter_tags(tags(&[
            ("building", "house"),
            ("source:geometry:ref", "Gbg/1234567"),
            ("source:geometry:date", "2015-10-01"),
        ]));
        assert_eq!(
            ghent.get("source:geometry:ref").map(String::as_str),
            Some("Gbg/")
        );
        assert!(!ghent.contains_key("source:geometry:date"));
        let other = filter_tags(tags(&[("building", "yes"), ("source:geometry:ref", "abc")]));
        assert!(!other.contains_key("source:geometry:ref"));
        let road = filter_tags(tags(&[("highway", "service"), ("ref:bygningsnr", "1")]));
        assert!(!road.contains_key("ref:bygningsnr"));
        let road = filter_tags(tags(&[("highway", "residential"), ("source", "Bing")]));
        assert!(!road.contains_key("source"));
    }

    #[test]
    fn roads_and_places_keep_their_english_name_only() {
        let english = |pairs: &[(&str, &str)]| filter_tags(tags(pairs)).get("name:en").cloned();
        let en = ("name:en", "Tokyo");
        assert_eq!(english(&[("place", "city"), en]).as_deref(), Some("Tokyo"));
        assert_eq!(
            english(&[("highway", "primary"), en]).as_deref(),
            Some("Tokyo")
        );
        assert!(english(&[("traffic_sign", "city_limit"), en]).is_some());
        assert!(english(&[("amenity", "cafe"), en]).is_none());
        assert!(english(&[("building", "yes"), en]).is_none());
        assert!(
            !filter_tags(tags(&[("place", "city"), ("name:fr", "Tokyo")])).contains_key("name:fr")
        );
    }

    #[test]
    fn route_piste_members_take_the_route_tags_they_lack() {
        let member = |id| OsmMember {
            r#type: "way".into(),
            r#ref: id,
            r#role: String::new(),
        };
        let route = OsmElement {
            r#type: "relation".into(),
            id: 9,
            lat: None,
            lon: None,
            nodes: None,
            tags: Some(tags(&[
                ("type", "route"),
                ("route", "piste"),
                ("piste:type", "nordic"),
                ("piste:grooming", "classic+skating"),
                ("name", "Wildmoosloipe"),
                ("ref", "W1"),
            ])),
            members: vec![member(1), member(2)],
        };
        let routes = piste_route_tags(&[route]);
        let of = |id| routes[&id].iter().cloned().collect::<HashMap<_, _>>();
        assert_eq!(of(1)["piste:type"], "nordic");
        assert_eq!(of(2)["piste:name"], "Wildmoosloipe");
        assert_eq!(of(2)["piste:ref"], "W1");
        assert!(!routes.contains_key(&3));
        let bus = OsmElement {
            tags: Some(tags(&[("type", "route"), ("route", "bus")])),
            ..OsmElement {
                r#type: "relation".into(),
                id: 10,
                lat: None,
                lon: None,
                nodes: None,
                tags: None,
                members: vec![member(4)],
            }
        };
        assert!(piste_route_tags(&[bus]).is_empty());
    }

    #[test]
    fn a_pool_tagged_as_water_is_only_a_pool() {
        let kept = filter_tags(tags(&[
            ("leisure", "swimming_pool"),
            ("natural", "water"),
            ("water", "pool"),
        ]));
        assert_eq!(kept, tags(&[("leisure", "swimming_pool")]));
        let lake = filter_tags(tags(&[("natural", "water"), ("water", "lake")]));
        assert_eq!(lake.len(), 2, "a lake lost its tags");
    }

    #[test]
    fn a_building_mapped_as_not_there_is_none() {
        let parking = ("amenity", "parking");
        for value in ["demolished", "Razed", "razed;yes"] {
            let kept = filter_tags(tags(&[("building", value), parking]));
            let gone = tags(&[parking, (BUILDING_GONE_TAG, "yes")]);
            assert_eq!(kept, gone, "building={value}");
        }
        // Something else may stand inside an outline that is no building, or not one yet.
        for value in [
            "no",
            "No",
            "proposed",
            "Proposed",
            "proposed;yes",
            "planned",
        ] {
            let kept = filter_tags(tags(&[("building", value), parking]));
            assert_eq!(kept, tags(&[parking]), "building={value}");
        }
        let marked =
            |pairs: &[(&str, &str)]| filter_tags(tags(pairs)).contains_key(BUILDING_GONE_TAG);
        assert!(marked(&[("demolished:building", "yes")]));
        assert!(marked(&[("razed:building", "church")]));
        assert!(!marked(&[("demolished:building", "no")]));
        assert!(!marked(&[
            ("demolished:building", "yes"),
            ("building", "house")
        ]));
        for value in ["ruins", "construction", "collapsed"] {
            assert!(filter_tags(tags(&[("building", value)])).contains_key("building"));
        }
        let part = filter_tags(tags(&[("building", "hotel"), ("building:part", "no")]));
        assert_eq!(part, tags(&[("building", "hotel")]));
        let first = filter_tags(tags(&[("building", "office;retail")]));
        assert_eq!(first["building"], "office");
    }

    #[test]
    fn a_plain_building_takes_the_type_of_the_use_that_fills_it() {
        let kind = |use_: (&str, &str), m2: f64| {
            let mut t = tags(&[("building", "yes"), use_]);
            type_by_use(&mut t, || m2);
            let sized_as_yes = t.contains_key(KIND_FROM_USE_TAG);
            (t["building"].clone(), sized_as_yes)
        };
        for (use_, m2, expected) in [
            (("tourism", "hotel"), 400.0, "hotel"),
            (("tourism", "hostel"), 100.0, "yes"),
            // A motel is a low row of rooms, no hotel block.
            (("tourism", "motel"), 900.0, "yes"),
            (("amenity", "school"), 700.0, "school"),
            (("amenity", "hospital"), 80.0, "yes"),
            (("amenity", "hospital"), 2000.0, "hospital"),
            (("leisure", "sports_centre"), 60.0, "yes"),
            (("shop", "supermarket"), 300.0, "yes"),
            (("shop", "supermarket"), 1200.0, "retail"),
            // A bakery or an office may be one tenant.
            (("shop", "bakery"), 1200.0, "yes"),
            (("office", "lawyer"), 1200.0, "yes"),
        ] {
            assert_eq!(
                kind(use_, m2),
                (expected.into(), expected != "yes"),
                "{use_:?} {m2}"
            );
        }
        assert_eq!(
            kind(("power", "substation"), 20.0),
            ("service".into(), true)
        );
        let mut castle = tags(&[("building", "castle"), ("tourism", "hotel")]);
        type_by_use(&mut castle, || 900.0);
        assert_eq!(castle["building"], "castle");
    }

    #[test]
    fn parts_take_a_settled_type_and_go_with_a_building_that_is_gone() {
        let part = |outline: &[(&str, &str)]| {
            let mut t = tags(&[("building:part", "yes")]);
            Inherited::of(&[&tags(outline)]).apply(&mut t);
            t.get("building:part").cloned()
        };
        assert_eq!(
            part(&[("building", "office;retail")]).as_deref(),
            Some("office")
        );
        assert_eq!(part(&[("building", "demolished")]), None);
        assert_eq!(part(&[("building", "yes")]).as_deref(), Some("yes"));
        assert_eq!(part(&[("building", "no")]).as_deref(), Some("yes"));
        let relation = tags(&[("building", "no")]);
        let outline = tags(&[("building", "church")]);
        let mut t = tags(&[("building:part", "yes")]);
        Inherited::of(&[&relation, &outline]).apply(&mut t);
        assert_eq!(t["building:part"], "church");
    }

    #[test]
    fn roads_that_are_not_built_lose_their_highway_tag() {
        for value in ["proposed", "razed"] {
            let kept = filter_tags(tags(&[
                ("highway", value),
                ("bridge", "yes"),
                ("layer", "1"),
            ]));
            assert!(kept.is_empty(), "highway={value} kept {kept:?}");
        }
        // A railway on the same bridge keeps it.
        let kept = filter_tags(tags(&[
            ("highway", "proposed"),
            ("railway", "rail"),
            ("bridge", "yes"),
        ]));
        assert_eq!(kept.get("bridge").map(String::as_str), Some("yes"));
        let kept = filter_tags(tags(&[("highway", "construction")]));
        assert_eq!(
            kept.get("highway").map(String::as_str),
            Some("construction")
        );
    }

    #[test]
    fn wikipedia_is_kept_without_its_article() {
        let kept = filter_tags(tags(&[
            ("historic", "memorial"),
            ("wikipedia", "de:Anti-Kriegs-Museum"),
            ("wikimedia_commons", "File:Plaque.jpg"),
        ]));
        assert_eq!(kept.get("wikipedia").map(String::as_str), Some(""));
        assert!(!kept.contains_key("wikimedia_commons"));
    }

    #[test]
    fn a_landform_is_no_natural_area_but_its_other_tags_stay() {
        for landform in ["peninsula", "mountain_range", "valley", "coastline"] {
            let kept = filter_tags(tags(&[("natural", landform), ("barrier", "wall")]));
            assert!(!kept.contains_key("natural"), "natural={landform} kept");
            assert_eq!(kept.get("barrier").map(String::as_str), Some("wall"));
        }
        let kept = filter_tags(tags(&[("natural", "wood")]));
        assert_eq!(kept.get("natural").map(String::as_str), Some("wood"));
    }
}

#[cfg(test)]
mod node_tags_tests {
    use super::*;

    fn tagged(pairs: &[(&str, &str)]) -> NodeTags {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    #[test]
    fn absurd_measures_read_as_unmapped() {
        let kept = filter_tags(
            [
                ("building", "yes"),
                ("height", "2147483647"),
                ("min_height", "1e300 m"),
                ("roof:height", "inf"),
                ("building:levels", "-2147483648"),
                ("roof:levels", "NaN"),
                ("layer", "101"),
                ("lanes", "4"),
                ("level", "0;1"),
                ("est_height", "828 m"),
                ("building:min_level", "-3"),
                ("building:height", "10001 m"),
                ("building:levels:underground", "1001"),
                ("levels", "1000"),
                ("lanes:forward", "-Infinity"),
                ("lanes:backward", "inf m"),
                ("tracks", "100"),
            ]
            .into_iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect(),
        );
        let mut keys: Vec<_> = kept.keys().map(String::as_str).collect();
        keys.sort_unstable();
        assert_eq!(
            keys,
            [
                "building",
                "building:min_level",
                "est_height",
                "lanes",
                "level",
                "levels",
                "tracks"
            ]
        );
        assert!(!is_absurd_measure("height", "10000"));
        assert!(!is_absurd_measure("name", "inf"));
    }

    #[test]
    fn a_changed_copy_leaves_the_shared_original_alone() {
        let original = tagged(&[("highway", "crossing")]);
        let mut copy = original.clone();
        assert!(Arc::ptr_eq(
            original.0.as_ref().unwrap(),
            copy.0.as_ref().unwrap()
        ));
        copy.insert("crossing".into(), "zebra".into());
        copy.remove("highway");
        assert_eq!(original.len(), 1);
        assert_eq!(
            original.get("highway").map(String::as_str),
            Some("crossing")
        );
        assert_eq!(copy.get("crossing").map(String::as_str), Some("zebra"));
        assert!(!copy.contains_key("highway"));
    }

    #[test]
    fn a_tagless_node_reads_as_an_empty_map() {
        let none = NodeTags::default();
        assert!(none.is_empty());
        assert_eq!(none.get("highway"), None);
        assert_eq!(none.iter().count(), 0);
        let empty: NodeTags = HashMap::new().into();
        assert_eq!(none, empty);
        let mut emptied = tagged(&[("barrier", "gate")]);
        emptied.clear();
        assert_eq!(none, emptied);
        assert_ne!(none, tagged(&[("barrier", "gate")]));
    }
}
