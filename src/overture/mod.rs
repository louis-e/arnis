//! Overture Maps building data integration.
//!
//! Fetches ML-derived building footprints from Overture Maps to complement
//! OpenStreetMap data. Only buildings NOT sourced from OSM are included,
//! filling gaps in areas with sparse OSM coverage (e.g., rural Africa,
//! parts of Asia).
//!
//! OSM-sourced rows are not discarded outright: Overture conflates heights and
//! floor counts from Microsoft, Esri and USGS 3DEP lidar onto them, so their
//! `sources[].record_id` back-reference is used to fill `height` /
//! `building:levels` on OSM buildings that carry neither tag. That enrichment
//! is strictly additive - an existing OSM tag is never overwritten.
//!
//! Two transports carry the same data, both over HTTP range requests:
//!
//! * **Tiles** ([`tiles`]) read the release's PMTiles archive, fetching only the
//!   z14 tiles the bounding box covers. Cheapest for anything up to a large
//!   metropolitan area, and cached on disk.
//! * **Parquet** read the release's GeoParquet partitions, pulling a catalogue,
//!   a footer per partition and then the matching row groups. Cheaper once an
//!   area is continental, and the fallback whenever the archive cannot be read.
//!
//! Both are keyed by an Overture release. Releases are immutable and only the
//! newest two stay online under a 60-day retention rule, so everything either
//! transport downloads is cached under the release it came from (see [`cache`])
//! and never needs revalidating.

mod cache;
mod mvt;
pub(crate) mod pmtiles;
mod tiles;
pub(crate) use tiles::cache_files as tile_cache_files;

pub use cache::{cache_root, clear_overture_cache};

/// What a fetch actually cost, so the two transports can be compared on
/// measurement rather than on the docstrings above.
mod stats {
    use std::sync::atomic::{AtomicU64, Ordering};

    static NETWORK_BYTES: AtomicU64 = AtomicU64::new(0);
    static CACHED_BYTES: AtomicU64 = AtomicU64::new(0);
    static REQUESTS: AtomicU64 = AtomicU64::new(0);

    pub(super) fn record_network(bytes: u64) {
        NETWORK_BYTES.fetch_add(bytes, Ordering::Relaxed);
    }

    pub(super) fn record_cached(bytes: u64) {
        CACHED_BYTES.fetch_add(bytes, Ordering::Relaxed);
    }

    pub(super) fn record_request() {
        REQUESTS.fetch_add(1, Ordering::Relaxed);
    }

    /// `(network bytes, cached bytes, http requests)` since process start.
    pub(super) fn snapshot() -> (u64, u64, u64) {
        (
            NETWORK_BYTES.load(Ordering::Relaxed),
            CACHED_BYTES.load(Ordering::Relaxed),
            REQUESTS.load(Ordering::Relaxed),
        )
    }
}

use crate::args::OvertureSource;
use crate::bresenham::bresenham_line;
use crate::clipping::clip_way_to_bbox;
use crate::coordinate_system::cartesian::{XZBBox, XZPoint};
use crate::coordinate_system::geographic::{LLBBox, LLPoint};
use crate::coordinate_system::transformation::CoordTransformer;
use crate::mapillary::geometry::parse_length_m;
use crate::osm_parser::{
    point_in_ring, ProcessedElement, ProcessedMemberRole, ProcessedNode, ProcessedWay,
};
use crate::progress::emit_gui_progress_update;
use colored::Colorize;
use parquet::file::metadata::ParquetMetaData;
use parquet::file::reader::{ChunkReader, FileReader, Length};
use parquet::file::serialized_reader::SerializedFileReader;
use parquet::record::Row;
use reqwest::blocking::Client;
use std::collections::{HashMap, HashSet};
use std::time::Duration;

// ─── Constants ────────────────────────────────────────────────────────────

/// Overture STAC catalog root; releases live at /<release>/collections.parquet.
const OVERTURE_STAC_ROOT: &str = "https://stac.overturemaps.org";

/// Bucket listing used to discover release names; only the newest few stay online.
const OVERTURE_RELEASE_LIST_URL: &str =
    "https://overturemaps-us-west-2.s3.amazonaws.com/?list-type=2&prefix=release/&delimiter=/";

/// Last resort when release discovery fails and this machine has never
/// succeeded before. Overture retires a release 60 days after publishing it, so
/// this constant rots: it is tried *after* the release that last worked here
/// (see [`cache::last_good_release`]) precisely so a stale value costs nothing
/// on a machine that has fetched before. Bump it when cutting a release.
const OVERTURE_STAC_RELEASE_FALLBACK: &str = "2026-08-19.0";

/// How many releases to request before giving up, so a broken host cannot stall
/// the fetch. Spent on at most two discovered releases plus the two fallbacks
/// below, deduplicated - and since only two releases are ever online, the
/// fallbacks usually collapse into the discovered ones and cost nothing.
const OVERTURE_MAX_RELEASE_ATTEMPTS: usize = 4;

/// Slots [`OVERTURE_MAX_RELEASE_ATTEMPTS`] reserves for the two fallbacks: the
/// release that last worked on this machine, and the bundled constant.
const RELEASE_FALLBACK_SLOTS: usize = 2;

/// High bit marker for Overture IDs to avoid collision with OSM IDs.
/// OSM IDs are sequential positive u64 (currently up to ~12 billion, well under 2^34).
/// Setting bit 63 guarantees no collision.
const OVERTURE_ID_HIGH_BIT: u64 = 0x8000_0000_0000_0000;

/// Whether an element came from Overture rather than OSM.
pub(crate) fn is_overture_id(id: u64) -> bool {
    id & OVERTURE_ID_HIGH_BIT != 0
}

/// Overture footprints known to be false positives of the ML building
/// extraction: temporary structures caught by one imagery pass that OSM
/// never mapped, so the dedupe against OSM cannot catch them. Keyed on the
/// GERS id, which Overture keeps stable across releases.
const OVERTURE_SKIP_IDS: &[&str] = &[
    // Königsplatz, Munich: a 17 x 25 m stage/tent footprint on the square in
    // front of the Propyläen (Microsoft ML Buildings, imagery of 2019-07).
    "f8c0757e-c059-49e4-9757-7e278751926f",
    // Corcovado, Rio: two 7 x 4 m boxes on the terrace by the summit station
    // (Google Open Buildings), where OSM already maps every building.
    "300e8ad6-8834-4704-9f3c-f0f082439da5",
    "e1286a9a-92bb-4d99-9f66-61d383c399f4",
    // Metropolitan Cathedral, Mexico City: six on the open paved forecourt.
    "095ca171-08e8-4625-bc42-66c7fa532958",
    "17cc93cd-a223-43fd-9d7c-2ba16ed18161",
    "385bd1f6-195c-483c-89ab-d8b3847388b1",
    "9410b56b-7ba6-4ee0-b4f7-18df2bc8f444",
    "a75861a0-ad9e-4ba8-9dc5-f38c3eecf410",
    "ec7e62b0-7e86-4c24-b361-83ac585baaa2",
];

/// Whether a footprint is a known false positive. Both transports ask this,
/// each before its own budget cap, so a skipped footprint never reaches the
/// world and never costs a real building its slot.
pub(super) fn is_skipped_footprint(id: &str) -> bool {
    OVERTURE_SKIP_IDS.contains(&id)
}

/// Budget of Overture footprints, as a rate per km² of the requested area plus a
/// floor and a ceiling. The cap exists so a large request cannot exhaust memory.
///
/// It scales with area only so that the cap stops binding on ordinary requests: a
/// flat 100k was already spent before a mid-size city was finished. It does NOT fix
/// how the overflow is distributed. Rows arrive in spatial order and the budget is a
/// running total, so whatever exceeds it is still a contiguous block of districts
/// with no footprints. Raising the number moves that threshold; it does not remove
/// it, which is why hitting the cap is now reported rather than passed over.
const OVERTURE_BUILDINGS_PER_KM2: f64 = 1_000.0;
const MIN_OVERTURE_BUILDINGS: usize = 100_000;
/// Roughly the supported area ceiling at the rate above. Past this the memory held
/// by the raw rows and their expanded ways is the binding constraint, not coverage.
const MAX_OVERTURE_BUILDINGS: usize = 500_000;

/// Attempts per HTTP range read before a row group is given up on. One partition
/// is hundreds of range requests, and a dropped row group takes a contiguous block
/// of the map's footprints with it, so a transient failure must not settle it.
const OVERTURE_RANGE_ATTEMPTS: u32 = 3;

/// Once a partition has lost this many row groups the host is not having a bad
/// moment, it is unhealthy. Retrying the rest only multiplies the wall clock by
/// the attempt count, so the remaining reads get a single try.
const OVERTURE_UNHEALTHY_FAILURES: usize = 3;

/// HTTP client timeout for Overture data fetching
const HTTP_TIMEOUT_SECS: u64 = 120;

/// Cap on how many OSM buildings can receive Overture attribute hints. Hints are
/// a few bytes each, so this only guards against a runaway area.
const MAX_OSM_HINTS: usize = 500_000;

/// Plausibility window for an Overture height (metres) before it may be written
/// onto an OSM building. ML-derived heights occasionally emit sub-metre slivers
/// or absurd towers; those are dropped rather than turned into blocks.
const HINT_MIN_HEIGHT_M: f64 = 2.5;
const HINT_MAX_HEIGHT_M: f64 = 500.0;

// ─── Internal data types ─────────────────────────────────────────────────

/// Back-reference from an Overture row to the OSM element it was conflated from,
/// parsed out of `sources[].record_id` (e.g. `"w519166507@9"`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct OsmRef {
    /// "way" or "relation" - matches `ProcessedElement::kind()`.
    kind: &'static str,
    id: u64,
}

impl OsmRef {
    #[cfg(test)]
    fn way(id: u64) -> Self {
        Self { kind: "way", id }
    }

    #[cfg(test)]
    fn relation(id: u64) -> Self {
        Self {
            kind: "relation",
            id,
        }
    }
}

/// Attributes Overture holds for an OSM building that OSM itself does not.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct OsmAttributeHint {
    height_m: Option<f64>,
    num_floors: Option<i32>,
}

impl OsmAttributeHint {
    /// Drop values the generator would refuse to use, so the hint budget is
    /// spent only on attributes that can actually reach a building. This is the
    /// single place those rules live; `apply` trusts what it is given.
    fn usable(self) -> Self {
        Self {
            // ML-derived heights occasionally emit sub-metre slivers or absurd
            // towers; neither should become blocks.
            height_m: self
                .height_m
                .filter(|h| (HINT_MIN_HEIGHT_M..=HINT_MAX_HEIGHT_M).contains(h)),
            // A single floor adds nothing over the generator's own inference,
            // and the upper bound guards against parse noise.
            num_floors: self.num_floors.filter(|f| (2..200).contains(f)),
        }
    }

    fn is_empty(&self) -> bool {
        self.height_m.is_none() && self.num_floors.is_none()
    }
}

/// `OsmRef` -> attributes, built from the OSM-sourced Overture rows that the
/// footprint pass discards.
#[derive(Debug, Default)]
pub struct OvertureHints {
    hints: HashMap<OsmRef, OsmAttributeHint>,
}

impl OvertureHints {
    pub fn len(&self) -> usize {
        self.hints.len()
    }

    fn insert(&mut self, key: OsmRef, hint: OsmAttributeHint) {
        self.insert_capped(key, hint, MAX_OSM_HINTS);
    }

    fn insert_capped(&mut self, key: OsmRef, hint: OsmAttributeHint, cap: usize) {
        // Most Overture rows carry no height at all; storing those would spend
        // the budget on entries that could never enrich anything.
        let hint = hint.usable();
        if hint.is_empty() {
            return;
        }

        // Only a new key costs budget. An already-tracked building must stay
        // completable, otherwise a full map would freeze half-filled entries.
        let at_capacity = self.hints.len() >= cap;
        match self.hints.entry(key) {
            std::collections::hash_map::Entry::Occupied(mut slot) => {
                // Overture is one row per building, but a partition boundary can
                // repeat a row; keep the first, richer entry rather than letting
                // a later partial one clobber it.
                let slot = slot.get_mut();
                if slot.height_m.is_none() {
                    slot.height_m = hint.height_m;
                }
                if slot.num_floors.is_none() {
                    slot.num_floors = hint.num_floors;
                }
            }
            std::collections::hash_map::Entry::Vacant(slot) => {
                if !at_capacity {
                    slot.insert(hint);
                }
            }
        }
    }

    /// Fill `height` / `building:levels` on OSM buildings that carry neither.
    ///
    /// Strictly additive: an element that already has either tag is left alone,
    /// so OSM mappers always win over Overture's conflated values. Returns the
    /// number of elements that were enriched.
    pub fn apply(&self, elements: &mut [ProcessedElement]) -> usize {
        if self.hints.is_empty() {
            return 0;
        }

        let mut enriched = 0;
        for element in elements.iter_mut() {
            let key = OsmRef {
                kind: match element {
                    ProcessedElement::Way(_) => "way",
                    ProcessedElement::Relation(_) => "relation",
                    // Overture buildings are areas; a node reference cannot be a footprint.
                    ProcessedElement::Node(_) => continue,
                },
                id: element.id(),
            };
            let Some(hint) = self.hints.get(&key) else {
                continue;
            };

            let tags: &mut HashMap<String, String> = match element {
                ProcessedElement::Way(way) => &mut way.tags,
                ProcessedElement::Relation(relation) => &mut relation.tags,
                ProcessedElement::Node(_) => continue,
            };
            if fill_tags(hint, tags) {
                enriched += 1;
            }
        }
        enriched
    }

    /// What `apply` will write onto a raw OSM `kind` ("way" or "relation") building with
    /// these `tags`, or None when it leaves it alone.
    pub(crate) fn hint_for(
        &self,
        kind: &'static str,
        id: u64,
        tags: &HashMap<String, String>,
    ) -> Option<crate::element_processing::buildings::HeightHint> {
        if !takes_hint(tags) {
            return None;
        }
        let hint = self.hints.get(&OsmRef { kind, id })?;
        Some(crate::element_processing::buildings::HeightHint {
            height_m: hint.height_m,
            levels: hint.num_floors.map(f64::from),
        })
    }
}

/// A building without a vertical tag of its own.
fn takes_hint(tags: &HashMap<String, String>) -> bool {
    // Only buildings; Overture's building theme has no other feature type.
    // Any existing vertical tag means OSM already knows better. A bridge support
    // stands up to its deck instead: a height read off the top would be the road's.
    (tags.contains_key("building") || tags.contains_key("building:part"))
        && !tags.contains_key("height")
        && !tags.contains_key("building:levels")
        && !crate::element_processing::bridge_supports::is_bridge_support(tags)
}

/// Whether `hint` would stand an outline kept beside its parts about as tall as them.
fn hides_parts(hint: &OsmAttributeHint, tags: &HashMap<String, String>) -> bool {
    let Some(parts) = tags
        .get(crate::osm_parser::PARTS_TOP_TAG)
        .and_then(|t| t.parse::<f64>().ok())
    else {
        return false;
    };
    // As tall as the generator would stand it on the hint.
    let built = crate::element_processing::buildings::mapped_walls_m(
        tags,
        crate::element_processing::buildings::HeightHint {
            height_m: hint.height_m,
            levels: hint.num_floors.map(f64::from),
        },
    );
    built.is_some_and(|(walls, _)| walls >= 0.9 * parts)
}

/// Writes `hint` onto a building's tags unless OSM already has a vertical tag.
fn fill_tags(hint: &OsmAttributeHint, tags: &mut HashMap<String, String>) -> bool {
    if !takes_hint(tags) || hides_parts(hint, tags) {
        return false;
    }

    // Every stored hint holds at least one validated value (see `insert`).
    if let Some(floors) = hint.num_floors {
        tags.insert("building:levels".to_string(), floors.to_string());
    }
    if let Some(h) = hint.height_m {
        tags.insert("height".to_string(), format!("{h:.1}"));
    }
    // Marks the provenance for debugging and for the licence notice.
    tags.insert(
        "arnis:height_source".to_string(),
        "overture_maps".to_string(),
    );
    true
}

/// Pull the OSM back-reference out of an Overture `sources` value.
///
/// The column is `list<struct<property, dataset, record_id, update_time, ...>>`.
/// Walks the nested value rather than pattern-matching a formatted string, and
/// returns `None` for any shape it does not recognise so a schema change can
/// only cost the enrichment, never the footprint pass.
fn parse_osm_ref(field: &parquet::record::Field) -> Option<OsmRef> {
    fn walk(field: &parquet::record::Field, out: &mut Option<OsmRef>) {
        if out.is_some() {
            return;
        }
        match field {
            parquet::record::Field::ListInternal(list) => {
                for element in list.elements() {
                    walk(element, out);
                    if out.is_some() {
                        return;
                    }
                }
            }
            parquet::record::Field::Group(row) => {
                let mut dataset: Option<&str> = None;
                let mut record_id: Option<&str> = None;
                for (name, sub) in row.get_column_iter() {
                    match (name.as_str(), sub) {
                        ("dataset", parquet::record::Field::Str(v)) => dataset = Some(v),
                        ("record_id", parquet::record::Field::Str(v)) => record_id = Some(v),
                        // A nested group/list (some writers wrap the list element)
                        _ => walk(sub, out),
                    }
                    if out.is_some() {
                        return;
                    }
                }
                if dataset.is_some_and(|d| d.eq_ignore_ascii_case("OpenStreetMap")) {
                    if let Some(parsed) = record_id.and_then(parse_record_id) {
                        *out = Some(parsed);
                    }
                }
            }
            _ => {}
        }
    }

    let mut out = None;
    walk(field, &mut out);
    out
}

/// Whether OSM supplied a row's geometry, going by the `sources` entry with an
/// empty `property`. The other entries only name the source of one attribute,
/// and the licence of other datasets can mention OpenStreetMap too, as Esri's
/// does. `None` when the value holds no entry with a dataset.
fn geometry_is_osm(field: &parquet::record::Field) -> Option<bool> {
    fn collect<'a>(field: &'a parquet::record::Field, out: &mut Vec<(bool, &'a str)>) {
        match field {
            parquet::record::Field::ListInternal(list) => {
                for element in list.elements() {
                    collect(element, out);
                }
            }
            parquet::record::Field::Group(row) => {
                let mut dataset = None;
                let mut covers_geometry = true;
                for (name, sub) in row.get_column_iter() {
                    match (name.as_str(), sub) {
                        ("dataset", parquet::record::Field::Str(v)) => dataset = Some(v.as_str()),
                        ("property", parquet::record::Field::Str(v)) => {
                            covers_geometry = v.is_empty()
                        }
                        ("dataset" | "property", _) => {}
                        _ => collect(sub, out),
                    }
                }
                if let Some(dataset) = dataset {
                    out.push((covers_geometry, dataset));
                }
            }
            _ => {}
        }
    }

    let mut entries = Vec::new();
    collect(field, &mut entries);
    let (_, dataset) = entries
        .iter()
        .find(|(covers_geometry, _)| *covers_geometry)
        .or(entries.first())?;
    Some(dataset.eq_ignore_ascii_case("OpenStreetMap"))
}

/// `"w519166507@9"` -> way 519166507. Also accepts `r`/`n` prefixes and a
/// missing `@version` suffix.
fn parse_record_id(record_id: &str) -> Option<OsmRef> {
    let record_id = record_id.trim();
    let mut chars = record_id.chars();
    let kind = match chars.next()? {
        'w' | 'W' => "way",
        'r' | 'R' => "relation",
        // Nodes cannot carry a building footprint; ignore rather than mismatch.
        'n' | 'N' => return None,
        _ => return None,
    };
    let rest = chars.as_str();
    let digits = rest.split('@').next()?;
    let id: u64 = digits.parse().ok()?;
    Some(OsmRef { kind, id })
}

/// A building parsed from Overture Maps GeoParquet data.
pub(crate) struct OvertureBuilding {
    /// GERS ID (UUID string)
    id: String,
    /// Exterior ring coordinates as (longitude, latitude) pairs
    pub(crate) exterior_ring: Vec<(f64, f64)>,
    /// Whether the primary source is OpenStreetMap
    is_osm_sourced: bool,
    /// The OSM element this row was conflated from, when it could be parsed.
    osm_ref: Option<OsmRef>,
    /// Building height in meters (if available)
    pub(crate) height: Option<f64>,
    /// Minimum height in meters (bottom of building, for elevated parts)
    pub(crate) min_height: Option<f64>,
    /// Number of above-ground floors (if available)
    pub(crate) num_floors: Option<i32>,
    /// Overture subtype (e.g., "residential", "commercial")
    subtype: Option<String>,
    /// Overture class (e.g., "house", "apartments")
    class: Option<String>,
    /// Roof shape, interned and already mapped to its OSM spelling.
    roof_shape: Option<&'static str>,
    /// Roof material (e.g., "metal", "glass", "roof_tiles"), interned.
    roof_material: Option<&'static str>,
    /// Roof orientation relative to longest axis ("along" or "across").
    roof_orientation: Option<&'static str>,
    /// Facade color (hex or name)
    facade_color: Option<String>,
    /// Roof color (hex or name)
    roof_color: Option<String>,
    /// Roof rise in metres, i.e. the part of `height` the roof occupies.
    roof_height: Option<f64>,
    /// Facade material, interned from Overture's closed enum.
    facade_material: Option<&'static str>,
}

// ─── Shared attribute interning ──────────────────────────────────────────
//
// Overture's schema is the same whether a row arrives as a Parquet record or as
// a vector-tile attribute, so both providers intern through these tables. A
// value outside the enum is dropped rather than carried as a heap string, and
// keeping one definition is what stops the two paths drifting into rendering
// the same building differently.

/// Roof shape, mapped to its OSM spelling.
///
/// Both spellings of the three renamed values are accepted: the GeoParquet
/// schema and the tile build do not always agree on `gable`/`gabled`.
fn intern_roof_shape(value: &str) -> Option<&'static str> {
    Some(match value {
        "gabled" | "gable" => "gabled",
        "hipped" | "hip" => "hipped",
        "flat" => "flat",
        "pyramidal" => "pyramidal",
        "dome" | "onion" => "dome",
        "skillion" | "shed" => "skillion",
        "gambrel" => "gambrel",
        "mansard" => "mansard",
        "round" => "round",
        "half_hipped" => "half_hipped",
        "saltbox" => "saltbox",
        "sawtooth" => "sawtooth",
        "spherical" => "spherical",
        _ => return None,
    })
}

fn intern_roof_material(value: &str) -> Option<&'static str> {
    Some(match value {
        "concrete" => "concrete",
        "copper" => "copper",
        "eternit" => "eternit",
        "glass" => "glass",
        "grass" => "grass",
        "gravel" => "gravel",
        "metal" => "metal",
        "plastic" => "plastic",
        "roof_tiles" => "roof_tiles",
        "slate" => "slate",
        "solar_panels" => "solar_panels",
        "thatch" => "thatch",
        "tar_paper" => "tar_paper",
        "wood" => "wood",
        _ => return None,
    })
}

fn intern_roof_orientation(value: &str) -> Option<&'static str> {
    Some(match value {
        "along" => "along",
        "across" => "across",
        _ => return None,
    })
}

fn intern_facade_material(value: &str) -> Option<&'static str> {
    Some(match value {
        "brick" => "brick",
        "cement_block" => "cement_block",
        "clay" => "clay",
        "concrete" => "concrete",
        "glass" => "glass",
        "metal" => "metal",
        "plaster" => "plaster",
        "plastic" => "plastic",
        "stone" => "stone",
        "timber_framing" => "timber_framing",
        "wood" => "wood",
        _ => return None,
    })
}

// ─── Public API ──────────────────────────────────────────────────────────

/// What a generation-path Overture fetch produces.
#[derive(Default)]
pub struct OvertureData {
    /// Non-OSM footprints, ready to merge into the element list.
    pub elements: Vec<ProcessedElement>,
    /// Attributes for OSM buildings that OSM itself leaves untagged.
    pub hints: OvertureHints,
    /// Every vertex of the footprints above whose height may reach past the vanilla build
    /// height, for the terrain fit to check.
    pub tall_structures: Vec<crate::elevation::TallModel>,
}

/// Fetch Overture Maps building data for the given bbox.
///
/// Returns `ProcessedWay` elements with OSM-compatible tags, ready to merge
/// with the main element list, plus attribute hints keyed on the OSM elements
/// Overture conflated. Returns empty data on any failure (non-fatal).
///
/// Buildings whose primary source is "OpenStreetMap" are excluded from
/// `elements` to avoid duplicates with the existing OSM data pipeline; their
/// conflated heights survive in `hints`.
pub fn fetch_overture_buildings(
    bbox: &LLBBox,
    projection: &crate::projection::ProjectionSpec,
    source: OvertureSource,
    debug: bool,
) -> OvertureData {
    match fetch_overture_buildings_inner(bbox, projection, source, debug) {
        Ok(data) => data,
        Err(e) => {
            crate::net::note_uncached("Overture Maps buildings");
            eprintln!(
                "{} Failed to fetch Overture Maps data: {e}",
                "Warning:".yellow().bold()
            );
            OvertureData::default()
        }
    }
}

/// Keep neighbours in the recesses and courtyards of mapped buildings. A centre
/// inside both footprints indicates a duplicate. Compare area too, since an L's
/// centre can lie outside its own walls.
pub fn deduplicate_against_osm(
    overture_elements: Vec<ProcessedElement>,
    osm_elements: &[ProcessedElement],
) -> Vec<ProcessedElement> {
    if overture_elements.is_empty() {
        return overture_elements;
    }
    let mut outlines = Vec::new();
    for el in osm_elements {
        let tags = el.tags();
        let gone = tags.contains_key(crate::osm_parser::BUILDING_GONE_TAG);
        if !gone
            && !["building", "building:part"]
                .iter()
                .any(|key| tags.get(*key).is_some_and(|v| v != "no"))
        {
            continue;
        }
        match el {
            ProcessedElement::Way(way) => outlines.extend(Outline::new(&way.nodes, gone)),
            ProcessedElement::Relation(rel) => relation_outlines(rel, gone, &mut outlines),
            ProcessedElement::Node(_) => {}
        }
    }
    if outlines.is_empty() {
        return overture_elements;
    }

    // Keep the 64-block grid, but don't index a very large or malformed
    // polygon once for every cell in its bounding box.
    let mut grid: fnv::FnvHashMap<_, Vec<usize>> = fnv::FnvHashMap::default();
    let mut large = Vec::new();
    for (i, outline) in outlines.iter().enumerate() {
        if let Some(cells) = outline.cells() {
            for cell in cells {
                grid.entry(cell).or_default().push(i);
            }
        } else {
            large.push(i);
        }
    }
    let mut candidates = Vec::new();
    let mut nearby = Vec::new();
    overture_elements
        .into_iter()
        .filter(|el| {
            let ProcessedElement::Way(way) = el else {
                return true;
            };
            let Some(own) = Outline::new(&way.nodes, false) else {
                return !way.nodes.is_empty();
            };
            candidates.clear();
            if let Some(cells) = own.cells() {
                for cell in cells {
                    if let Some(indices) = grid.get(&cell) {
                        candidates.extend_from_slice(indices);
                    }
                }
                candidates.extend_from_slice(&large);
            } else {
                candidates.extend(0..outlines.len());
            }
            nearby.clear();
            let mut centre = None;
            for &i in &candidates {
                let other = &outlines[i];
                // Merely sharing a wall does not count. A multi-cell overlap
                // should only enter the polygon union once.
                if own.box_overlap(other) == 0.0 {
                    continue;
                }
                let point = centre.get_or_insert_with(|| own.centre());
                if point.as_ref().is_some_and(|p| other.contains(p)) {
                    return false;
                }
                // A demolition tag can cover a whole plot. Do not reject a
                // neighbour for partial overlap alone. If the centroid lies
                // outside a concave footprint, check for full containment.
                if !other.gone {
                    nearby.push(i);
                } else if point.is_none() {
                    use geo::Contains;
                    if other.shape.contains(&own.shape) {
                        return false;
                    }
                }
            }
            if nearby.len() > 1 {
                nearby.sort_unstable();
                nearby.dedup();
            }
            !own.covered_by(&nearby, &outlines)
        })
        .collect()
}

const DUPLICATE_PERCENT: f64 = 30.0;

struct Outline {
    bounds: geo::Rect,
    rectangular: bool,
    shape: geo::Polygon,
    gone: bool,
}

fn closed(nodes: &[ProcessedNode]) -> bool {
    nodes.len() >= 4
        && (nodes[0].x, nodes[0].z) == (nodes[nodes.len() - 1].x, nodes[nodes.len() - 1].z)
}

impl Outline {
    fn new(nodes: &[ProcessedNode], gone: bool) -> Option<Self> {
        use geo::{Area, BoundingRect};
        // Polygon::new would silently join the two ends of an incomplete way.
        if !closed(nodes) {
            return None;
        }
        let ring = nodes
            .iter()
            .map(|n| (f64::from(n.x), f64::from(n.z)))
            .collect();
        let shape = geo::Polygon::new(ring, vec![]);
        let area = shape.unsigned_area();
        if area == 0.0 {
            return None;
        }
        let rect = shape.bounding_rect()?;
        let rectangular = area == rect.unsigned_area();
        Some(Self {
            bounds: rect,
            rectangular,
            shape,
            gone,
        })
    }

    fn cells(&self) -> Option<impl Iterator<Item = (i32, i32)>> {
        let lo = self.bounds.min();
        let hi = self.bounds.max();
        // Half-open ranges avoid neighbours that only touch at a cell edge.
        let range = |a: f64, b: f64| (a as i32).div_euclid(64)..=((b as i32) - 1).div_euclid(64);
        let xs = range(lo.x, hi.x);
        let zs = range(lo.y, hi.y);
        if (i64::from(*xs.end()) - i64::from(*xs.start()) + 1)
            * (i64::from(*zs.end()) - i64::from(*zs.start()) + 1)
            > 256
        {
            return None;
        }
        Some(xs.flat_map(move |x| zs.clone().map(move |z| (x, z))))
    }

    fn box_overlap(&self, other: &Self) -> f64 {
        let (a, b) = (self.bounds, other.bounds);
        let w = a.max().x.min(b.max().x) - a.min().x.max(b.min().x);
        let h = a.max().y.min(b.max().y) - a.min().y.max(b.min().y);
        w.max(0.) * h.max(0.)
    }

    fn contains(&self, p: &geo::Point) -> bool {
        use geo::Contains;
        if self.rectangular {
            self.bounds.contains(p)
        } else {
            self.shape.contains(p)
        }
    }

    fn centre(&self) -> Option<geo::Point> {
        use geo::{Centroid, Contains};
        if self.rectangular {
            return Some(self.bounds.centroid());
        }
        self.shape.centroid().filter(|p| self.shape.contains(p))
    }

    /// Avoid sampling a bounding box: a narrow wing can fall between every
    /// sample. Use the box overlap as a cheap upper bound before clipping.
    fn covered_by(&self, nearby: &[usize], outlines: &[Outline]) -> bool {
        use geo::orient::{Direction, Orient};
        use geo::{Area, BooleanOps};

        if nearby.is_empty() {
            return false;
        }
        let area = self.shape.unsigned_area();
        let threshold = area * DUPLICATE_PERCENT / 100.;
        let upper: f64 = nearby.iter().map(|&i| self.box_overlap(&outlines[i])).sum();
        if upper < threshold {
            return false;
        }
        let covered = if let [i] = nearby {
            let other = &outlines[*i];
            if self.rectangular && other.rectangular {
                return true; // Both fill their boxes, so the bound is exact.
            }
            self.shape.intersection(&other.shape).unsigned_area()
        } else {
            // A building and its parts may overlap. Union them first with consistent winding.
            let parts: Vec<_> = nearby
                .iter()
                .map(|&i| outlines[i].shape.orient(Direction::Default))
                .collect();
            let union = geo::algorithm::bool_ops::unary_union(&parts);
            self.shape.intersection(&union).unsigned_area()
        };
        covered >= threshold
    }
}

fn relation_outlines(
    rel: &crate::osm_parser::ProcessedRelation,
    gone: bool,
    out: &mut Vec<Outline>,
) {
    use geo::{Area, Contains};
    // Most members are already rings. Only copy and join the split ways.
    let rings = |role| {
        let mut ready = Vec::new();
        let mut pieces = Vec::new();
        for m in rel.members.iter().filter(|m| m.role == role) {
            if closed(&m.way.nodes) {
                ready.extend(Outline::new(&m.way.nodes, gone));
            } else if m.way.nodes.len() >= 2 {
                pieces.push(m.way.nodes.clone());
            }
        }
        if pieces.len() > 1 {
            crate::element_processing::merge_way_segments(&mut pieces);
            ready.extend(pieces.iter().filter_map(|nodes| Outline::new(nodes, gone)));
        }
        ready
    };
    let mut outers = rings(ProcessedMemberRole::Outer);
    for hole in rings(ProcessedMemberRole::Inner) {
        // Ignore orphan inner rings. For nested courtyards use the smallest enclosing shell.
        if let Some(outer) = outers
            .iter_mut()
            .filter(|o| o.shape.contains(hole.shape.exterior()))
            .min_by(|a, b| a.shape.unsigned_area().total_cmp(&b.shape.unsigned_area()))
        {
            outer.rectangular = false;
            outer.shape.interiors_push(hole.shape.into_inner().0);
        }
    }
    out.extend(outers);
}

/// Drops the footprints Overture added that stand out on open water, once the land
/// cover knows OSM's water, and returns how many. ML extraction reads moored barges
/// and bridge shadows on a river as roofs, as on the Schuylkill by 30th Street
/// Station. OSM's own buildings over water stay, as does all that stands on a pier.
pub fn drop_footprints_in_water(
    elements: &mut Vec<ProcessedElement>,
    ground: &crate::ground::Ground,
    xzbbox: &XZBBox,
    scale: f64,
) -> usize {
    use crate::land_cover::{osm_land_override::SHORE_BAND_M, LC_WATER};
    let overture = |el: &ProcessedElement| el.id() & OVERTURE_ID_HIGH_BIT != 0;
    if !elements.iter().any(overture) {
        return 0;
    }
    // The land cover is laid out from the corner of the area.
    let (min_x, min_z) = (xzbbox.min_x(), xzbbox.min_z());
    let wet = |x: i32, z: i32| ground.cover_class(XZPoint::new(x - min_x, z - min_z)) == LC_WATER;
    // ESA reads the shore's first pixel and a half as water, which the land override
    // gives back to the buildings on it, so open water starts that far out.
    let r = (SHORE_BAND_M * scale).ceil().max(1.0) as i32;
    let around = [
        (r, 0),
        (-r, 0),
        (0, r),
        (0, -r),
        (r, r),
        (r, -r),
        (-r, r),
        (-r, -r),
    ];
    let decks = Decks::of(elements, scale);
    drop_where_wet(elements, |x, z| {
        wet(x, z) && around.iter().all(|&(dx, dz)| wet(x + dx, z + dz)) && !decks.hold(x, z)
    })
}

/// Ground OSM maps out over water to stand on, piers, wharves and pontoons, under which
/// the land cover keeps the water. A shed out on one is not afloat. Bridges are left
/// out: their shadows on the water are what the ML extraction mistakes for roofs.
struct Decks {
    /// Outlines as (z, x) rings, for `point_in_ring`.
    areas: Vec<Vec<(f64, f64)>>,
    /// Cells of those mapped as a line, as wide as they are built and a block more.
    lines: HashSet<(i32, i32)>,
}

impl Decks {
    fn of(elements: &[ProcessedElement], scale: f64) -> Self {
        use crate::land_cover::osm_land_override::{
            is_over_water_structure, over_water_half_width,
        };
        let mut decks = Decks {
            areas: Vec::new(),
            lines: HashSet::new(),
        };
        for el in elements {
            match el {
                ProcessedElement::Way(way)
                    if way.id & OVERTURE_ID_HIGH_BIT == 0 && is_over_water_structure(&way.tags) =>
                {
                    let area = way.tags.get("area").map(String::as_str) != Some("no");
                    if !(area && decks.add_area(&way.nodes)) {
                        // As wide as its `width`, as the waterfront builds the deck.
                        let tagged = way
                            .tags
                            .get("width")
                            .and_then(|w| parse_length_m(w))
                            .filter(|w| (0.0..200.0).contains(w))
                            .map_or(0, |w| (w * scale / 2.0).ceil() as i32);
                        let half = over_water_half_width(way, scale).unwrap_or(2).max(tagged) + 1;
                        decks.add_line(&way.nodes, half);
                    }
                }
                ProcessedElement::Relation(rel) if is_over_water_structure(&rel.tags) => {
                    for m in &rel.members {
                        if m.role == ProcessedMemberRole::Outer {
                            decks.add_area(&m.way.nodes);
                        }
                    }
                }
                _ => {}
            }
        }
        decks
    }

    /// Adds a closed ring; false when `nodes` do not close.
    fn add_area(&mut self, nodes: &[ProcessedNode]) -> bool {
        let corner = |n: Option<&ProcessedNode>| n.map(|n| (n.x, n.z));
        let closed = nodes.len() >= 4 && corner(nodes.first()) == corner(nodes.last());
        if closed {
            self.areas
                .push(nodes.iter().map(|n| (n.z as f64, n.x as f64)).collect());
        }
        closed
    }

    fn add_line(&mut self, nodes: &[ProcessedNode], half: i32) {
        for pair in nodes.windows(2) {
            let (a, b) = (&pair[0], &pair[1]);
            for (x, _, z) in bresenham_line(a.x, 0, a.z, b.x, 0, b.z) {
                for dz in -half..=half {
                    for dx in -half..=half {
                        self.lines.insert((x + dx, z + dz));
                    }
                }
            }
        }
    }

    fn hold(&self, x: i32, z: i32) -> bool {
        self.lines.contains(&(x, z))
            || self
                .areas
                .iter()
                .any(|r| point_in_ring(z as f64, x as f64, r))
    }
}

/// Drops the Overture footprints whose middle and most of whose corners `is_water`.
fn drop_where_wet(
    elements: &mut Vec<ProcessedElement>,
    is_water: impl Fn(i32, i32) -> bool,
) -> usize {
    let before = elements.len();
    elements.retain(|el| {
        let ProcessedElement::Way(way) = el else {
            return true;
        };
        // A closed ring repeats its first corner last; that corner votes once.
        let corners = match way.nodes.as_slice() {
            [first, rest @ .., last] if first.x == last.x && first.z == last.z => {
                &way.nodes[..=rest.len()]
            }
            all => all,
        };
        if way.id & OVERTURE_ID_HIGH_BIT == 0 || corners.is_empty() {
            return true;
        }
        let n = corners.len() as i64;
        let cx = corners.iter().map(|p| p.x as i64).sum::<i64>() / n;
        let cz = corners.iter().map(|p| p.z as i64).sum::<i64>() / n;
        let wet = corners.iter().filter(|p| is_water(p.x, p.z)).count();
        !(is_water(cx as i32, cz as i32) && wet * 2 > corners.len())
    });
    before - elements.len()
}

// ─── Inner implementation ────────────────────────────────────────────────

/// Shared HTTP client for Overture fetches.
pub(crate) fn overture_client() -> Result<Client, Box<dyn std::error::Error>> {
    client_waiting(HTTP_TIMEOUT_SECS)
}

fn client_waiting(secs: u64) -> Result<Client, Box<dyn std::error::Error>> {
    Ok(Client::builder()
        .timeout(Duration::from_secs(secs))
        .user_agent(concat!(
            "Arnis/",
            env!("CARGO_PKG_VERSION"),
            " (+https://github.com/louis-e/arnis)"
        ))
        .build()?)
}

/// Everything one Overture pass yields: the footprints to add, plus the
/// attribute hints harvested from the OSM-sourced rows that are not added.
#[derive(Default)]
pub(crate) struct OvertureCollection {
    pub(crate) buildings: Vec<OvertureBuilding>,
    pub(crate) hints: OvertureHints,
}

/// How many Overture footprints this bbox is allowed to contribute.
fn overture_building_budget(bbox: &LLBBox) -> usize {
    ((bbox.area_km2() * OVERTURE_BUILDINGS_PER_KM2) as usize)
        .clamp(MIN_OVERTURE_BUILDINGS, MAX_OVERTURE_BUILDINGS)
}

/// Collects raw Overture buildings overlapping the bbox. OSM-sourced entries
/// are dropped (duplicates of the Overpass data), but mined for `height` /
/// `num_floors` hints first, so the enrichment costs no extra requests. Hints
/// never count towards `max_buildings` - that cap governs added footprints only.
///
/// Warns about coverage it did not get: skipped partitions, unreadable row
/// groups, and a spent budget.
pub(crate) fn collect_overture_buildings(
    client: &Client,
    bbox: &LLBBox,
    source: OvertureSource,
    max_buildings: usize,
    debug: bool,
) -> Result<OvertureCollection, Box<dyn std::error::Error>> {
    let started = std::time::Instant::now();
    let before = stats::snapshot();
    let result = collect_by_transport(client, bbox, source, max_buildings, debug);
    if debug {
        let after = stats::snapshot();
        println!(
            "Overture fetch: {:.2} MB over the network, {:.2} MB from cache, \
             {} request(s), {:.1}s",
            (after.0 - before.0) as f64 / 1_048_576.0,
            (after.1 - before.1) as f64 / 1_048_576.0,
            after.2 - before.2,
            started.elapsed().as_secs_f64(),
        );
    }
    result
}

fn collect_by_transport(
    client: &Client,
    bbox: &LLBBox,
    source: OvertureSource,
    max_buildings: usize,
    debug: bool,
) -> Result<OvertureCollection, Box<dyn std::error::Error>> {
    let candidates = release_candidates(client, debug);

    // Tiles first, unless the caller pinned Parquet or the area is large enough
    // that whole row groups beat one request per square kilometre.
    let try_tiles = source != OvertureSource::Parquet && tiles::covers_area(bbox);
    if source == OvertureSource::Tiles && !tiles::covers_area(bbox) {
        return Err(format!(
            "--overture-source tiles was requested, but this area needs more than the \
             {} tiles that path is cheaper for. Use auto or parquet.",
            tiles::MAX_TILES
        )
        .into());
    }

    let mut tile_errors: Vec<String> = Vec::new();
    if try_tiles {
        for release in &candidates {
            match tiles::collect_from_tiles(client, bbox, release, max_buildings, debug) {
                Ok(collection) => {
                    if debug {
                        println!("Using Overture release {release} (vector tiles)");
                    }
                    accept_release(release);
                    return Ok(collection);
                }
                Err(e) => {
                    if debug {
                        println!("Overture tiles unavailable for release {release}: {e}");
                    }
                    tile_errors.push(format!("{release}: {e}"));
                }
            }
        }
        if source == OvertureSource::Tiles {
            return Err(format!(
                "no Overture tile archive could be read ({})",
                tile_errors.join("; ")
            )
            .into());
        }
        // Auto: the archive is the faster path, not the only one. Said once,
        // because a silent switch hides a bucket that has stopped answering.
        eprintln!(
            "{} Overture vector tiles unavailable ({}); falling back to the Parquet \
             partitions, which is slower but carries the same data.",
            "Warning:".yellow().bold(),
            tile_errors
                .first()
                .map(String::as_str)
                .unwrap_or("no releases to try")
        );
    }

    collect_from_parquet(client, bbox, &candidates, max_buildings, debug)
}

/// The GeoParquet transport: a catalogue, then a footer and the matching row
/// groups per overlapping partition.
fn collect_from_parquet(
    client: &Client,
    bbox: &LLBBox,
    candidates: &[String],
    max_buildings: usize,
    debug: bool,
) -> Result<OvertureCollection, Box<dyn std::error::Error>> {
    // List partition files whose geographic bounds overlap our bbox
    // (single ~230 KB STAC download instead of 512 HTTP requests)
    let mut last_error: Box<dyn std::error::Error> =
        "no Overture release candidates".to_string().into();
    let mut resolved: Option<(&str, Vec<String>)> = None;
    for release in candidates {
        match list_partition_files(client, bbox, release, debug) {
            Ok(urls) => {
                if debug {
                    println!("Using Overture release {release} (Parquet partitions)");
                }
                accept_release(release);
                resolved = Some((release, urls));
                break;
            }
            Err(e) => {
                if debug {
                    println!("Overture release {release} unavailable: {e}");
                }
                last_error = e;
            }
        }
    }
    // An empty list from a release that answered means the bbox covers no
    // partitions - open ocean, say. Every release failing is a different thing
    // entirely, and must not be reported as "no buildings here".
    let Some((release, partition_urls)) = resolved else {
        return Err(last_error);
    };
    if partition_urls.is_empty() {
        if debug {
            println!("No Overture partitions overlap the bbox");
        }
        return Ok(OvertureCollection::default());
    }

    if debug {
        println!(
            "Found {} Overture partition(s) for this area",
            partition_urls.len()
        );
    }

    // Process each partition file: read footer, check for bbox overlap, fetch matching rows
    let mut all_buildings: Vec<OvertureBuilding> = Vec::new();
    let mut hints = OvertureHints::default();
    // Rows are stored in spatial order, so anything skipped here is a contiguous
    // block of the map with no ML footprints. Reported below rather than only
    // under --debug, since the world itself gives no hint that it happened.
    let mut lost_partitions = 0usize;
    let mut lost_row_groups = 0usize;
    let mut capped = false;

    for (i, url) in partition_urls.iter().enumerate() {
        if all_buildings.len() >= max_buildings {
            capped = true;
            break;
        }

        if debug && i % 10 == 0 {
            println!(
                "Processing partition {}/{} ...",
                i + 1,
                partition_urls.len()
            );
        }

        match process_partition_file(client, url, release, bbox, debug) {
            Ok((buildings, failed_row_groups)) => {
                lost_row_groups += failed_row_groups;
                for building in buildings {
                    // Harvest first: an OSM-sourced row is a duplicate footprint
                    // but still carries conflated Microsoft / Esri / 3DEP values.
                    if building.is_osm_sourced {
                        if let Some(key) = building.osm_ref {
                            hints.insert(
                                key,
                                OsmAttributeHint {
                                    height_m: building.height,
                                    num_floors: building.num_floors,
                                },
                            );
                        }
                        continue;
                    }
                    if is_skipped_footprint(&building.id) {
                        continue;
                    }
                    all_buildings.push(building);
                }
            }
            Err(e) => {
                lost_partitions += 1;
                if debug {
                    eprintln!("Warning: Failed to process partition {url}: {e}");
                }
                // Continue with other partitions
            }
        }
    }

    // The loop only checks the cap between partitions; a single dense
    // partition can overshoot it, so enforce the exact cap here.
    capped |= all_buildings.len() > max_buildings;
    all_buildings.truncate(max_buildings);

    if lost_partitions > 0 || lost_row_groups > 0 {
        eprintln!(
            "{} Overture Maps data incomplete: {lost_partitions} partition(s) and \
             {lost_row_groups} row group(s) could not be read. Buildings are missing \
             from the areas they cover.",
            "Warning:".yellow().bold()
        );
    }
    if capped {
        eprintln!(
            "{} Reached the Overture Maps building limit ({max_buildings}); footprints \
             beyond it were dropped, which leaves whole districts without them. \
             Use a smaller area for full coverage.",
            "Warning:".yellow().bold()
        );
    }

    Ok(OvertureCollection {
        buildings: all_buildings,
        hints,
    })
}

fn fetch_overture_buildings_inner(
    bbox: &LLBBox,
    projection: &crate::projection::ProjectionSpec,
    source: OvertureSource,
    debug: bool,
) -> Result<OvertureData, Box<dyn std::error::Error>> {
    let client = overture_client()?;

    emit_gui_progress_update(6.0, "Downloading data...");

    let budget = overture_building_budget(bbox);
    let OvertureCollection {
        buildings: all_buildings,
        hints,
    } = collect_overture_buildings(&client, bbox, source, budget, debug)?;

    if debug {
        println!(
            "Overture: {} non-OSM buildings found, {} attribute hints for OSM buildings",
            all_buildings.len(),
            hints.len()
        );
    }

    // Convert to ProcessedElements and clip to xzbbox (matching OSM clipping)
    let (coord_transformer, xzbbox) = projection.transformer(bbox)?;
    let clip_bbox = projection.clip_bbox(&xzbbox);

    let mut tall_structures = Vec::new();
    let elements: Vec<ProcessedElement> = all_buildings
        .into_iter()
        .take(budget)
        .filter_map(|building| {
            if debug {
                // One line per footprint, so a stray one can be found and listed above.
                let n = building.exterior_ring.len().max(1) as f64;
                let (lng, lat) = building
                    .exterior_ring
                    .iter()
                    .fold((0.0, 0.0), |(x, y), &(lng, lat)| (x + lng / n, y + lat / n));
                println!(
                    "Overture building {} {}/{} h={:?} at {lat:.6},{lng:.6}",
                    building.id,
                    building.subtype.as_deref().unwrap_or("-"),
                    building.class.as_deref().unwrap_or("-"),
                    building.height,
                );
            }
            let mut way = building_to_processed_way(&building, &coord_transformer, bbox)?;
            let clipped = clip_way_to_bbox(&way.nodes, &clip_bbox);
            if clipped.len() < 3 {
                return None;
            }
            if projection.clip_pad > 0 {
                let min_x = clipped.iter().map(|n| n.x).min().unwrap_or(0);
                let max_x = clipped.iter().map(|n| n.x).max().unwrap_or(0);
                let min_z = clipped.iter().map(|n| n.z).min().unwrap_or(0);
                let max_z = clipped.iter().map(|n| n.z).max().unwrap_or(0);
                if max_x < xzbbox.min_x()
                    || min_x > xzbbox.max_x()
                    || max_z < xzbbox.min_z()
                    || min_z > xzbbox.max_z()
                {
                    return None;
                }
            }
            way.nodes = clipped;
            let (w_m, l_m) = crate::elevation::peaks::extent_m(
                building.exterior_ring.iter().map(|&(lon, lat)| (lat, lon)),
            );
            if let Some(height_m) = crate::element_processing::buildings::mapped_top_m(
                &way.tags,
                Default::default(),
                w_m,
                l_m,
            )
            .filter(|&h| crate::elevation::peaks::may_pass_vanilla(h, projection.scale))
            {
                tall_structures.extend(
                    building
                        .exterior_ring
                        .iter()
                        .map(|&(lon, lat)| crate::elevation::TallModel { lat, lon, height_m }),
                );
            }
            Some(ProcessedElement::Way(way))
        })
        .collect();

    Ok(OvertureData {
        elements,
        hints,
        tall_structures,
    })
}

/// Sorts `YYYY-MM-DD.N` release names, comparing the revision numerically.
fn release_sort_key(release: &str) -> (&str, u32) {
    match release.split_once('.') {
        Some((date, rev)) => (date, rev.parse().unwrap_or(0)),
        None => (release, 0),
    }
}

/// Extract release names from an S3 `ListObjectsV2` response, newest first.
fn parse_release_listing(body: &str) -> Result<Vec<String>, Box<dyn std::error::Error>> {
    use quick_xml::events::Event;
    use quick_xml::reader::Reader;

    // Releases arrive as <Prefix>release/2026-07-22.0/</Prefix>; the echoed request prefix strips to empty.
    let mut xml = Reader::from_str(body);
    let mut releases: Vec<String> = Vec::new();
    let mut in_prefix = false;
    loop {
        match xml.read_event()? {
            Event::Start(e) if e.local_name().as_ref() == "Prefix" => in_prefix = true,
            Event::End(e) if e.local_name().as_ref() == "Prefix" => in_prefix = false,
            Event::Text(e) if in_prefix => {
                let text = e.xml10_content();
                if let Some(name) = text.trim().strip_prefix("release/") {
                    let name = name.trim_end_matches('/');
                    if !name.is_empty() {
                        releases.push(name.to_string());
                    }
                }
            }
            Event::Eof => break,
            _ => {}
        }
    }

    releases.sort_by(|a, b| release_sort_key(b).cmp(&release_sort_key(a)));
    releases.dedup();
    Ok(releases)
}

/// Release names currently published in the bucket, newest first.
fn discover_releases(client: &Client) -> Result<Vec<String>, Box<dyn std::error::Error>> {
    // Offline the remembered release is the answer; not data the run is missing.
    if crate::net::offline() {
        return Err("offline".into());
    }
    if let Some(releases) = shared_listing(std::env::var(SHARED_RELEASES_ENV).ok().as_deref()) {
        return Ok(releases);
    }
    stats::record_request();
    let body = client
        .get(OVERTURE_RELEASE_LIST_URL)
        .send()?
        .error_for_status()?
        .text()?;
    stats::record_network(body.len() as u64);
    parse_release_listing(&body)
}

/// Set by a One World coordinator so its pieces skip the listing request.
const SHARED_RELEASES_ENV: &str = "ARNIS_OVERTURE_RELEASES";

/// The listing a coordinator handed down, or `None` to discover as usual.
fn shared_listing(value: Option<&str>) -> Option<Vec<String>> {
    let releases: Vec<String> = value?
        .split(',')
        .filter(|r| !r.is_empty())
        .map(str::to_string)
        .collect();
    (!releases.is_empty()).then_some(releases)
}

/// Discovers the releases once for a job's pieces, as an environment entry.
/// `None` when discovery fails, which leaves each piece to discover for itself. It waits
/// 10 s at most, since nothing shows while the job's start waits on it.
pub(crate) fn shared_releases_env() -> Option<(&'static str, String)> {
    let releases = discover_releases(&client_waiting(10).ok()?).ok()?;
    (!releases.is_empty()).then(|| (SHARED_RELEASES_ENV, releases.join(",")))
}

/// Releases to try, in order, newest first.
///
/// Discovery answers what is published right now. Behind it sit two fallbacks
/// that matter only when discovery fails: the release that last actually served
/// data on this machine, and finally the compile-time constant. That ordering is
/// the point - the constant is a date, dates rot, and a machine that has fetched
/// before already knows a better answer than a constant baked in months ago.
fn release_candidates(client: &Client, debug: bool) -> Vec<String> {
    let discovered = match discover_releases(client) {
        Ok(releases) => releases,
        Err(e) => {
            if debug {
                println!("Overture release discovery failed ({e}), using remembered release");
            }
            Vec::new()
        }
    };

    let candidates = build_release_candidates(discovered, cache::last_good_release());
    if debug {
        println!("Overture releases to try: {}", candidates.join(", "));
    }
    candidates
}

/// Order the releases to try, bounded by [`OVERTURE_MAX_RELEASE_ATTEMPTS`].
///
/// Split out from the network call so the bound itself is testable: the whole
/// point of the constant is that a host answering slowly cannot stall a fetch
/// indefinitely, and that guarantee is easy to lose when fallbacks are appended
/// after a `take`.
fn build_release_candidates(discovered: Vec<String>, last_good: Option<String>) -> Vec<String> {
    // The two fallbacks get reserved slots so a long listing cannot push them
    // out, and so appending them cannot push the total past the bound.
    let discovered_slots = OVERTURE_MAX_RELEASE_ATTEMPTS.saturating_sub(RELEASE_FALLBACK_SLOTS);
    let mut candidates: Vec<String> = discovered
        .into_iter()
        .filter(|r| cache::is_valid_release(r))
        .take(discovered_slots)
        .collect();

    for fallback in last_good
        .into_iter()
        .chain(std::iter::once(OVERTURE_STAC_RELEASE_FALLBACK.to_string()))
    {
        if cache::is_valid_release(&fallback) && !candidates.contains(&fallback) {
            candidates.push(fallback);
        }
    }

    debug_assert!(candidates.len() <= OVERTURE_MAX_RELEASE_ATTEMPTS);
    candidates
}

/// Record `release` as usable and drop cached data from older ones.
fn accept_release(release: &str) {
    cache::set_last_good_release(release);
    if !crate::net::offline() {
        cache::prune_releases_older_than(release);
    }
}

/// The STAC index for one release, from disk if it has been read before.
///
/// A release is immutable, so a cached index for it can never be stale and is
/// returned without so much as a revalidation request. That matters because the
/// index is ~233 KB and every Parquet fetch begins by reading all of it.
fn stac_index_for(
    client: &Client,
    release: &str,
    debug: bool,
) -> Result<bytes::Bytes, Box<dyn std::error::Error>> {
    let path = cache::release_dir(release).map(|d| d.join("stac_index.parquet"));
    if let Some(cached) = path.as_ref().and_then(|p| cache::read(p)) {
        stats::record_cached(cached.len() as u64);
        if debug {
            println!(
                "Overture release {release}: STAC index served from cache ({} KB)",
                cached.len() / 1024
            );
        }
        return Ok(bytes::Bytes::from(cached));
    }

    let url = format!("{OVERTURE_STAC_ROOT}/{release}/collections.parquet");
    crate::net::ensure_online("Overture STAC index")?;
    stats::record_request();
    let response = client.get(&url).send()?;
    if !response.status().is_success() {
        return Err(format!(
            "STAC catalog download failed with status {} (url: {url})",
            response.status()
        )
        .into());
    }
    let body = response.bytes()?;
    stats::record_network(body.len() as u64);
    if let Some(path) = &path {
        cache::write_atomic(path, &body);
    }
    Ok(body)
}

/// List partition file URLs that overlap the target bbox.
///
/// Downloads the STAC `collections.parquet` index (~230 KB) and filters
/// by collection="building" + geographic bbox overlap. This replaces
/// the old approach of listing all 512 files from Azure and checking
/// each one individually (512+ HTTP requests → 1 request).
fn list_partition_files(
    client: &Client,
    bbox: &LLBBox,
    release: &str,
    debug: bool,
) -> Result<Vec<String>, Box<dyn std::error::Error>> {
    let reader = SerializedFileReader::new(stac_index_for(client, release, debug)?)?;

    let target_min_lng = bbox.min().lng();
    let target_max_lng = bbox.max().lng();
    let target_min_lat = bbox.min().lat();
    let target_max_lat = bbox.max().lat();

    let mut urls: Vec<String> = Vec::new();

    let num_rg = reader.metadata().num_row_groups();
    for rg_idx in 0..num_rg {
        let rg_reader = reader.get_row_group(rg_idx)?;
        let row_iter = rg_reader.get_row_iter(None)?;

        for row in row_iter {
            let row = row?;
            // Each row is a STAC item. We need:
            //   - collection (string) == "building"
            //   - bbox.xmin, bbox.ymin, bbox.xmax, bbox.ymax (f64)
            //   - assets.azure.href (string) — the parquet file URL
            let mut collection: Option<String> = None;
            let mut item_xmin = f64::NAN;
            let mut item_ymin = f64::NAN;
            let mut item_xmax = f64::NAN;
            let mut item_ymax = f64::NAN;
            let mut azure_href: Option<String> = None;
            let mut aws_href: Option<String> = None;

            for (name, field) in row.get_column_iter() {
                match name.as_str() {
                    "collection" => {
                        if let parquet::record::Field::Str(s) = field {
                            collection = Some(s.clone());
                        }
                    }
                    "bbox" => {
                        if let parquet::record::Field::Group(group) = field {
                            for (key, val) in group.get_column_iter() {
                                if let parquet::record::Field::Double(v) = val {
                                    match key.as_str() {
                                        "xmin" => item_xmin = *v,
                                        "ymin" => item_ymin = *v,
                                        "xmax" => item_xmax = *v,
                                        "ymax" => item_ymax = *v,
                                        _ => {}
                                    }
                                } else if let parquet::record::Field::Float(v) = val {
                                    match key.as_str() {
                                        "xmin" => item_xmin = *v as f64,
                                        "ymin" => item_ymin = *v as f64,
                                        "xmax" => item_xmax = *v as f64,
                                        "ymax" => item_ymax = *v as f64,
                                        _ => {}
                                    }
                                }
                            }
                        }
                    }
                    "assets" => {
                        // Nested struct: assets.{azure,aws}.href
                        if let parquet::record::Field::Group(assets) = field {
                            for (provider, provider_field) in assets.get_column_iter() {
                                if let parquet::record::Field::Group(inner) = provider_field {
                                    for (key, val) in inner.get_column_iter() {
                                        if key == "href" {
                                            if let parquet::record::Field::Str(s) = val {
                                                match provider.as_str() {
                                                    "azure" => azure_href = Some(s.clone()),
                                                    "aws" => aws_href = Some(s.clone()),
                                                    _ => {}
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                    _ => {}
                }
            }

            // Filter: only "building" collection items that overlap our bbox
            if collection.as_deref() != Some("building") {
                continue;
            }

            if item_xmin.is_nan() || item_ymin.is_nan() || item_xmax.is_nan() || item_ymax.is_nan()
            {
                continue;
            }

            // Standard bbox overlap test
            let overlaps = item_xmin <= target_max_lng
                && item_xmax >= target_min_lng
                && item_ymin <= target_max_lat
                && item_ymax >= target_min_lat;

            if overlaps {
                if let Some(href) = azure_href.or(aws_href) {
                    urls.push(href);
                }
            }
        }
    }

    if debug {
        println!(
            "STAC catalog: found {} partitions overlapping bbox",
            urls.len()
        );
    }

    Ok(urls)
}

/// Process a single Parquet partition file.
///
/// 1. Read the Parquet file footer via HTTP Range request
/// 2. Check row group statistics for bbox overlap
/// 3. Download and parse matching row groups
///
/// Returns the buildings plus the number of row groups that could not be read,
/// so the caller can report the coverage that was lost rather than hide it.
fn process_partition_file(
    client: &Client,
    url: &str,
    release: &str,
    bbox: &LLBBox,
    debug: bool,
) -> Result<(Vec<OvertureBuilding>, usize), Box<dyn std::error::Error>> {
    let partition_cache = partition_cache_dir(release, url);

    // Step 1: file size. Cached with the rest of the partition, because a
    // release is immutable and so is the size of a file inside it.
    let file_size: u64 = partition_size_cached(client, url, partition_cache.as_deref())?;

    if file_size < 12 {
        return Err("File too small to be valid Parquet".into());
    }

    // Step 2: Read the Parquet footer.
    // Parquet files end with: [footer bytes] [4-byte footer length (LE)] [4-byte magic "PAR1"]
    // First, read the last 8 bytes to get the footer length.
    let tail = fetch_partition_range(client, url, partition_cache.as_deref(), file_size - 8, 8)?;
    if tail.len() < 8 {
        return Err(format!(
            "Truncated Parquet tail: expected 8 bytes, got {}",
            tail.len()
        )
        .into());
    }
    if &tail[4..8] != b"PAR1" {
        return Err("Not a valid Parquet file (missing PAR1 magic)".into());
    }

    let footer_len = u32::from_le_bytes([tail[0], tail[1], tail[2], tail[3]]) as u64;
    if footer_len > file_size - 8 {
        return Err("Invalid footer length".into());
    }

    // Read the footer bytes
    let footer_start = file_size - 8 - footer_len;
    let footer_bytes = fetch_partition_range(
        client,
        url,
        partition_cache.as_deref(),
        footer_start,
        footer_len,
    )?;

    // Parse the footer using the parquet crate
    let metadata = parquet::file::metadata::ParquetMetaDataReader::decode_metadata(&footer_bytes)?;

    // Step 3: Filter row groups by bbox overlap
    let matching_groups = filter_row_groups_by_bbox(&metadata, bbox);
    if matching_groups.is_empty() {
        return Ok((Vec::new(), 0));
    }

    if debug {
        println!(
            "  Partition has {} row groups, {} match bbox",
            metadata.num_row_groups(),
            matching_groups.len()
        );
    }

    // Step 4: Download only matching row groups via HTTP Range requests.
    // Each row group is typically ~4-5 MB. Partition files are ~580 MB each,
    // so this avoids downloading hundreds of MB for a small bbox.
    let mut sparse = SparseBytes::new(file_size);

    // Add footer + tail so SerializedFileReader::new() can parse metadata
    let mut footer_and_tail = Vec::with_capacity(footer_len as usize + 8);
    footer_and_tail.extend_from_slice(&footer_bytes);
    footer_and_tail.extend_from_slice(&tail);
    sparse.add_range(footer_start, bytes::Bytes::from(footer_and_tail));

    // Pre-fetch each matching row group's byte range
    let mut downloaded_bytes: u64 = footer_len + 8;
    let mut failed_row_groups = 0usize;
    let mut downloaded: std::collections::HashSet<usize> = std::collections::HashSet::new();
    for &rg_idx in &matching_groups {
        let (rg_offset, rg_len) = row_group_byte_range(&metadata, rg_idx);
        // Each attempt can burn the full HTTP timeout, and there are hundreds of
        // these, so stop paying for retries once the host has proved unhealthy.
        let attempts = if failed_row_groups >= OVERTURE_UNHEALTHY_FAILURES {
            1
        } else {
            OVERTURE_RANGE_ATTEMPTS
        };
        match fetch_partition_range_with_attempts(
            client,
            url,
            partition_cache.as_deref(),
            rg_offset,
            rg_len,
            attempts,
        ) {
            Ok(rg_data) => {
                downloaded_bytes += rg_len;
                downloaded.insert(rg_idx);
                sparse.add_range(rg_offset, bytes::Bytes::from(rg_data));
            }
            Err(e) => {
                failed_row_groups += 1;
                if debug {
                    eprintln!("Warning: Failed to download row group {rg_idx}: {e}");
                }
            }
        }
    }

    if debug {
        println!(
            "  Downloaded {:.1} MB (of {:.0} MB total file) for {} row groups",
            downloaded_bytes as f64 / 1_048_576.0,
            file_size as f64 / 1_048_576.0,
            matching_groups.len()
        );
    }

    sparse.finalize();
    let reader = SerializedFileReader::new(sparse)?;

    let target_min_lng = bbox.min().lng();
    let target_max_lng = bbox.max().lng();
    let target_min_lat = bbox.min().lat();
    let target_max_lat = bbox.max().lat();

    let mut buildings: Vec<OvertureBuilding> = Vec::new();

    for &rg_idx in &matching_groups {
        match parse_row_group(
            &reader,
            rg_idx,
            target_min_lng,
            target_max_lng,
            target_min_lat,
            target_max_lat,
        ) {
            Ok(rg_buildings) => buildings.extend(rg_buildings),
            Err(e) => {
                // A row group whose bytes never arrived fails here too; count it
                // once by only charging the groups that did download.
                if !downloaded.contains(&rg_idx) {
                    continue;
                }
                failed_row_groups += 1;
                if debug {
                    eprintln!("Warning: Failed to parse row group {rg_idx}: {e}");
                }
            }
        }
    }

    Ok((buildings, failed_row_groups))
}

/// Filter row groups whose bbox statistics overlap the target area.
///
/// Overture Parquet files have a struct column `bbox` with sub-columns
/// `xmin`, `ymin`, `xmax`, `ymax`. Row group statistics on these columns
/// tell us the min/max geographic extent of each row group.
fn filter_row_groups_by_bbox(metadata: &ParquetMetaData, bbox: &LLBBox) -> Vec<usize> {
    let target_min_lng = bbox.min().lng();
    let target_max_lng = bbox.max().lng();
    let target_min_lat = bbox.min().lat();
    let target_max_lat = bbox.max().lat();

    // Find column indices for bbox sub-columns
    let schema = metadata.file_metadata().schema_descr();
    let mut bbox_xmin_idx: Option<usize> = None;
    let mut bbox_ymin_idx: Option<usize> = None;
    let mut bbox_xmax_idx: Option<usize> = None;
    let mut bbox_ymax_idx: Option<usize> = None;

    for (i, col) in schema.columns().iter().enumerate() {
        let path = col.path().string();
        match path.as_str() {
            "bbox.xmin" => bbox_xmin_idx = Some(i),
            "bbox.ymin" => bbox_ymin_idx = Some(i),
            "bbox.xmax" => bbox_xmax_idx = Some(i),
            "bbox.ymax" => bbox_ymax_idx = Some(i),
            _ => {}
        }
    }

    // If we can't find bbox columns, include all row groups (fall back to row-level filtering)
    let (Some(xmin_idx), Some(ymin_idx), Some(xmax_idx), Some(ymax_idx)) =
        (bbox_xmin_idx, bbox_ymin_idx, bbox_xmax_idx, bbox_ymax_idx)
    else {
        return (0..metadata.num_row_groups()).collect();
    };

    let mut matching: Vec<usize> = Vec::new();

    for rg_idx in 0..metadata.num_row_groups() {
        let rg_meta = metadata.row_group(rg_idx);

        // Get statistics for each bbox column.
        // A row group matches if its geographic extent overlaps the target bbox.
        // We check: max(xmin_col) >= target_min_lng (there exist buildings east of our west edge)
        //           min(xmax_col) <= target_max_lng (there exist buildings west of our east edge)
        //           max(ymin_col) >= target_min_lat (there exist buildings north of our south edge)
        //           min(ymax_col) <= target_max_lat (there exist buildings south of our north edge)
        //
        // But actually, for row group statistics:
        // - The row group's min(xmin) is the westernmost building's west edge
        // - The row group's max(xmax) is the easternmost building's east edge
        // We need: row_group's geographic extent overlaps target bbox.
        //
        // Row group extent: [min(xmin), max(xmax)] x [min(ymin), max(ymax)]
        // Overlap condition:
        //   max(xmax) >= target_min_lng AND min(xmin) <= target_max_lng
        //   max(ymax) >= target_min_lat AND min(ymin) <= target_max_lat

        let overlaps = check_rg_overlap(
            rg_meta,
            xmin_idx,
            ymin_idx,
            xmax_idx,
            ymax_idx,
            target_min_lng,
            target_max_lng,
            target_min_lat,
            target_max_lat,
        );

        if overlaps {
            matching.push(rg_idx);
        }
    }

    matching
}

/// Check if a row group's bbox statistics overlap the target area.
#[allow(clippy::too_many_arguments)]
fn check_rg_overlap(
    rg_meta: &parquet::file::metadata::RowGroupMetaData,
    xmin_idx: usize,
    ymin_idx: usize,
    xmax_idx: usize,
    ymax_idx: usize,
    target_min_lng: f64,
    target_max_lng: f64,
    target_min_lat: f64,
    target_max_lat: f64,
) -> bool {
    // Helper to extract f64 min from column statistics
    let get_stat_min = |col_idx: usize| -> Option<f64> {
        let col = rg_meta.column(col_idx);
        if let Some(stats) = col.statistics() {
            if let parquet::file::statistics::Statistics::Float(s) = stats {
                return s.min_opt().map(|v| *v as f64);
            }
            if let parquet::file::statistics::Statistics::Double(s) = stats {
                return s.min_opt().copied();
            }
        }
        None
    };

    let get_stat_max = |col_idx: usize| -> Option<f64> {
        let col = rg_meta.column(col_idx);
        if let Some(stats) = col.statistics() {
            if let parquet::file::statistics::Statistics::Float(s) = stats {
                return s.max_opt().map(|v| *v as f64);
            }
            if let parquet::file::statistics::Statistics::Double(s) = stats {
                return s.max_opt().copied();
            }
        }
        None
    };

    // If we can't read statistics, include the row group (safe fallback)
    let Some(min_xmin) = get_stat_min(xmin_idx) else {
        return true;
    };
    let Some(max_xmax) = get_stat_max(xmax_idx) else {
        return true;
    };
    let Some(min_ymin) = get_stat_min(ymin_idx) else {
        return true;
    };
    let Some(max_ymax) = get_stat_max(ymax_idx) else {
        return true;
    };

    // Check overlap: row group's geographic extent overlaps target bbox
    max_xmax >= target_min_lng
        && min_xmin <= target_max_lng
        && max_ymax >= target_min_lat
        && min_ymin <= target_max_lat
}

/// Parse buildings from a single row group of an already-loaded Parquet file.
fn parse_row_group<R: ChunkReader + 'static>(
    reader: &SerializedFileReader<R>,
    rg_idx: usize,
    target_min_lng: f64,
    target_max_lng: f64,
    target_min_lat: f64,
    target_max_lat: f64,
) -> Result<Vec<OvertureBuilding>, Box<dyn std::error::Error>> {
    let row_group_reader = reader.get_row_group(rg_idx)?;
    let row_iter = row_group_reader.get_row_iter(None)?;

    let mut buildings: Vec<OvertureBuilding> = Vec::new();

    for row_result in row_iter {
        let row = row_result?;
        if let Some(building) = parse_overture_row(
            &row,
            target_min_lng,
            target_max_lng,
            target_min_lat,
            target_max_lat,
        ) {
            buildings.push(building);
        }
    }

    Ok(buildings)
}

/// Parse a single Parquet row into an OvertureBuilding.
///
/// Returns None if the row doesn't contain a valid building within the bbox,
/// or if required fields are missing.
fn parse_overture_row(
    row: &Row,
    target_min_lng: f64,
    target_max_lng: f64,
    target_min_lat: f64,
    target_max_lat: f64,
) -> Option<OvertureBuilding> {
    let mut id: Option<String> = None;
    let mut geometry_bytes: Option<Vec<u8>> = None;
    let mut is_osm = false;
    let mut osm_ref: Option<OsmRef> = None;
    let mut height: Option<f64> = None;
    let mut min_height: Option<f64> = None;
    let mut num_floors: Option<i32> = None;
    let mut subtype: Option<String> = None;
    let mut class: Option<String> = None;
    let mut roof_shape: Option<&'static str> = None;
    let mut roof_material: Option<&'static str> = None;
    let mut roof_orientation: Option<&'static str> = None;
    let mut facade_color: Option<String> = None;
    let mut roof_color: Option<String> = None;
    let mut roof_height: Option<f64> = None;
    let mut facade_material: Option<&'static str> = None;
    let mut bbox_xmin: Option<f64> = None;
    let mut bbox_ymin: Option<f64> = None;
    let mut bbox_xmax: Option<f64> = None;
    let mut bbox_ymax: Option<f64> = None;

    // Extract fields from the row
    for (name, field) in row.get_column_iter() {
        match name.as_str() {
            "id" => {
                if let parquet::record::Field::Str(s) = field {
                    id = Some(s.clone());
                }
            }
            "geometry" => {
                if let parquet::record::Field::Bytes(b) = field {
                    geometry_bytes = Some(b.data().to_vec());
                }
            }
            "sources" => {
                // The text test only for a `sources` shape the structured read does not know.
                is_osm = geometry_is_osm(field)
                    .unwrap_or_else(|| format!("{field}").contains("OpenStreetMap"));
                osm_ref = parse_osm_ref(field);
            }
            "height" => {
                if let parquet::record::Field::Double(v) = field {
                    height = Some(*v);
                } else if let parquet::record::Field::Float(v) = field {
                    height = Some(*v as f64);
                }
            }
            "min_height" => {
                if let parquet::record::Field::Double(v) = field {
                    min_height = Some(*v);
                } else if let parquet::record::Field::Float(v) = field {
                    min_height = Some(*v as f64);
                }
            }
            "num_floors" => {
                if let parquet::record::Field::Int(v) = field {
                    num_floors = Some(*v);
                }
            }
            "subtype" => {
                if let parquet::record::Field::Str(s) = field {
                    subtype = Some(s.clone());
                }
            }
            "class" => {
                if let parquet::record::Field::Str(s) = field {
                    class = Some(s.clone());
                }
            }
            "roof_shape" => {
                if let parquet::record::Field::Str(s) = field {
                    roof_shape = intern_roof_shape(s);
                }
            }
            "roof_material" => {
                if let parquet::record::Field::Str(s) = field {
                    roof_material = intern_roof_material(s);
                }
            }
            "roof_orientation" => {
                if let parquet::record::Field::Str(s) = field {
                    roof_orientation = intern_roof_orientation(s);
                }
            }
            "facade_color" => {
                if let parquet::record::Field::Str(s) = field {
                    facade_color = Some(s.clone());
                }
            }
            "roof_color" => {
                if let parquet::record::Field::Str(s) = field {
                    roof_color = Some(s.clone());
                }
            }
            "roof_height" => {
                if let parquet::record::Field::Double(v) = field {
                    roof_height = Some(*v);
                } else if let parquet::record::Field::Float(v) = field {
                    roof_height = Some(*v as f64);
                }
            }
            "facade_material" => {
                if let parquet::record::Field::Str(s) = field {
                    facade_material = intern_facade_material(s);
                }
            }
            "bbox" => {
                // bbox is a struct with sub-fields
                if let parquet::record::Field::Group(group) = field {
                    for (sub_name, sub_field) in group.get_column_iter() {
                        let val = match sub_field {
                            parquet::record::Field::Double(v) => Some(*v),
                            parquet::record::Field::Float(v) => Some(*v as f64),
                            _ => None,
                        };
                        if let Some(v) = val {
                            match sub_name.as_str() {
                                "xmin" => bbox_xmin = Some(v),
                                "ymin" => bbox_ymin = Some(v),
                                "xmax" => bbox_xmax = Some(v),
                                "ymax" => bbox_ymax = Some(v),
                                _ => {}
                            }
                        }
                    }
                }
            }
            _ => {} // Ignore other fields
        }
    }

    // Quick bbox check (row-level filtering since row group stats are approximate)
    if let (Some(xmin), Some(ymin), Some(xmax), Some(ymax)) =
        (bbox_xmin, bbox_ymin, bbox_xmax, bbox_ymax)
    {
        if xmax < target_min_lng
            || xmin > target_max_lng
            || ymax < target_min_lat
            || ymin > target_max_lat
        {
            return None; // Building is outside our bbox
        }
    }

    // Parse geometry
    let geometry_bytes = geometry_bytes?;
    let exterior_ring = parse_wkb_polygon(&geometry_bytes)?;
    if exterior_ring.len() < 3 {
        return None;
    }

    let id = id?;

    Some(OvertureBuilding {
        id,
        exterior_ring,
        is_osm_sourced: is_osm,
        osm_ref,
        height,
        min_height,
        num_floors,
        subtype,
        class,
        roof_shape,
        roof_material,
        roof_orientation,
        facade_color,
        roof_color,
        roof_height,
        facade_material,
    })
}

/// Parse WKB (Well-Known Binary) Polygon geometry into coordinate pairs.
///
/// Returns the exterior ring as a sequence of (longitude, latitude) pairs.
/// Supports both little-endian and big-endian byte order.
/// Only handles Polygon type (WKB type 3). MultiPolygon or other types are skipped.
fn parse_wkb_polygon(wkb: &[u8]) -> Option<Vec<(f64, f64)>> {
    if wkb.len() < 13 {
        // Minimum: 1 (byte order) + 4 (type) + 4 (num rings) + 4 (num points in ring)
        return None;
    }

    let byte_order = wkb[0];
    // WKB only defines 0 (big-endian) and 1 (little-endian)
    if byte_order > 1 {
        return None;
    }
    let is_le = byte_order == 1;

    let geom_type = if is_le {
        u32::from_le_bytes([wkb[1], wkb[2], wkb[3], wkb[4]])
    } else {
        u32::from_be_bytes([wkb[1], wkb[2], wkb[3], wkb[4]])
    };

    // Type 3 = Polygon. ISO WKB uses offsets: +1000 for Z, +2000 for M, +3000 for ZM.
    // Use modulo to extract the base type correctly for all dimension variants.
    let base_type = geom_type % 1000;
    if base_type != 3 {
        return None; // Not a Polygon
    }

    let num_rings = if is_le {
        u32::from_le_bytes([wkb[5], wkb[6], wkb[7], wkb[8]])
    } else {
        u32::from_be_bytes([wkb[5], wkb[6], wkb[7], wkb[8]])
    };

    if num_rings == 0 {
        return None;
    }

    // Parse the exterior ring (first ring)
    let mut offset = 9;
    if offset + 4 > wkb.len() {
        return None;
    }

    let num_points = if is_le {
        u32::from_le_bytes([
            wkb[offset],
            wkb[offset + 1],
            wkb[offset + 2],
            wkb[offset + 3],
        ])
    } else {
        u32::from_be_bytes([
            wkb[offset],
            wkb[offset + 1],
            wkb[offset + 2],
            wkb[offset + 3],
        ])
    };
    offset += 4;

    // Determine point stride (2D = 16 bytes, 3D = 24 bytes, etc.)
    let has_z = (geom_type / 1000) == 1 || (geom_type / 1000) == 3;
    let has_m = (geom_type / 1000) == 2 || (geom_type / 1000) == 3;
    let point_size: usize = 16 + if has_z { 8 } else { 0 } + if has_m { 8 } else { 0 };

    let needed = num_points as usize * point_size;
    if offset + needed > wkb.len() {
        return None;
    }

    let mut coords = Vec::with_capacity(num_points as usize);
    for _ in 0..num_points {
        let x = if is_le {
            f64::from_le_bytes([
                wkb[offset],
                wkb[offset + 1],
                wkb[offset + 2],
                wkb[offset + 3],
                wkb[offset + 4],
                wkb[offset + 5],
                wkb[offset + 6],
                wkb[offset + 7],
            ])
        } else {
            f64::from_be_bytes([
                wkb[offset],
                wkb[offset + 1],
                wkb[offset + 2],
                wkb[offset + 3],
                wkb[offset + 4],
                wkb[offset + 5],
                wkb[offset + 6],
                wkb[offset + 7],
            ])
        };
        let y = if is_le {
            f64::from_le_bytes([
                wkb[offset + 8],
                wkb[offset + 9],
                wkb[offset + 10],
                wkb[offset + 11],
                wkb[offset + 12],
                wkb[offset + 13],
                wkb[offset + 14],
                wkb[offset + 15],
            ])
        } else {
            f64::from_be_bytes([
                wkb[offset + 8],
                wkb[offset + 9],
                wkb[offset + 10],
                wkb[offset + 11],
                wkb[offset + 12],
                wkb[offset + 13],
                wkb[offset + 14],
                wkb[offset + 15],
            ])
        };
        offset += point_size;
        coords.push((x, y)); // (longitude, latitude)
    }

    Some(coords)
}

/// Convert an Overture building to a ProcessedWay with OSM-compatible tags.
fn building_to_processed_way(
    building: &OvertureBuilding,
    coord_transformer: &CoordTransformer,
    bbox: &LLBBox,
) -> Option<ProcessedWay> {
    let base_id = gers_id_to_u64(&building.id);

    // Convert coordinates to Minecraft XZ
    let mut nodes: Vec<ProcessedNode> = Vec::with_capacity(building.exterior_ring.len());

    // Track the building polygon's geographic bounding box from its actual vertices
    let mut poly_min_lat = f64::MAX;
    let mut poly_max_lat = f64::MIN;
    let mut poly_min_lng = f64::MAX;
    let mut poly_max_lng = f64::MIN;

    for (i, &(lng, lat)) in building.exterior_ring.iter().enumerate() {
        // Validate coordinate
        if !(-180.0..=180.0).contains(&lng) || !(-90.0..=90.0).contains(&lat) {
            continue;
        }

        // Update polygon bounding box
        poly_min_lat = poly_min_lat.min(lat);
        poly_max_lat = poly_max_lat.max(lat);
        poly_min_lng = poly_min_lng.min(lng);
        poly_max_lng = poly_max_lng.max(lng);

        let llpoint = match LLPoint::new(lat, lng) {
            Ok(p) => p,
            Err(_) => continue,
        };

        let xz = coord_transformer.transform_point(llpoint);

        let node_id = base_id.wrapping_add(i as u64);
        nodes.push(ProcessedNode {
            id: node_id,
            tags: Default::default(),
            x: xz.x,
            z: xz.z,
        });
    }

    // Must have at least 3 nodes
    if nodes.len() < 3 {
        return None;
    }

    // Check that the building polygon's bounding box overlaps the target bbox.
    // This correctly handles buildings that straddle the bbox boundary (edges
    // cross but no vertices fall inside) — unlike a vertex-containment check.
    let bbox_overlaps = poly_max_lng >= bbox.min().lng()
        && poly_min_lng <= bbox.max().lng()
        && poly_max_lat >= bbox.min().lat()
        && poly_min_lat <= bbox.max().lat();
    if !bbox_overlaps {
        return None;
    }

    // Ensure the way is closed (first node == last node position)
    if let (Some(first), Some(last)) = (nodes.first(), nodes.last()) {
        if first.x != last.x || first.z != last.z {
            // Close the ring by duplicating the first node
            let closing_node = ProcessedNode {
                id: base_id.wrapping_add(building.exterior_ring.len() as u64),
                tags: Default::default(),
                x: first.x,
                z: first.z,
            };
            nodes.push(closing_node);
        }
    }

    // Build OSM-compatible tags
    let mut tags = HashMap::new();

    // Building type
    let building_type =
        overture_class_to_osm_building(building.subtype.as_deref(), building.class.as_deref());
    tags.insert("building".to_string(), building_type.to_string());

    // Height: only emit when the Overture value would produce a building at
    // least as tall as the pipeline's default (10 blocks for a generic house).
    // Overture ML heights for single-story houses are often 3-6 m, which maps
    // to 3-6 blocks — noticeably shorter than the 10-block OSM default.
    // Omitting low heights lets the pipeline use its default, keeping Overture
    // buildings visually consistent with OSM buildings.
    // When num_floors is also available, prefer building:levels because the
    // pipeline's `levels * 4 + 2` formula produces proportional Minecraft
    // heights (e.g., 2 floors → 10 blocks).
    let has_useful_floors = building.num_floors.is_some_and(|f| f >= 2);
    if let Some(h) = building.height {
        if h > 0.0 && h < 1000.0 {
            if has_useful_floors {
                // Let building:levels drive height — it produces better
                // proportions than raw meters. Only emit height for tall
                // buildings where the meter value adds precision.
                if h > 28.0 {
                    tags.insert("height".to_string(), format!("{h:.1}"));
                }
            } else if h >= 10.0 {
                // No floor count; only emit height when it exceeds the
                // pipeline default (10 blocks ≈ 10 m).
                tags.insert("height".to_string(), format!("{h:.1}"));
            }
            // Otherwise: omit height, let the pipeline default apply.
        }
    }
    if !tags.contains_key("height") && !has_useful_floors {
        let low = building.height.filter(|h| *h > 0.0 && *h < 10.0);
        let low = low.or(building.num_floors.filter(|f| *f == 1).map(|_| ONE_FLOOR_M));
        if let Some(h) = low {
            tags.insert(MEASURED_LOW_TAG.to_string(), format!("{h:.1}"));
        }
    }

    // Min height (for elevated building parts)
    if let Some(h) = building.min_height {
        if h > 0.0 && h < 1000.0 {
            tags.insert("min_height".to_string(), format!("{h:.1}"));
        }
    }

    // Number of floors — only emit when >= 2 (the pipeline default assumes
    // 2 floors already; emitting 1 would make the building shorter).
    if let Some(floors) = building.num_floors {
        if (2..200).contains(&floors) {
            tags.insert("building:levels".to_string(), floors.to_string());
        }
    }

    // Roof shape, already mapped to its OSM spelling at parse time.
    if let Some(roof) = building.roof_shape {
        tags.insert("roof:shape".to_string(), roof.to_string());
    }

    // Roof material (pipeline checks for "glass" to use glass blocks)
    if let Some(mat) = building.roof_material {
        tags.insert("roof:material".to_string(), mat.to_string());
    }

    // Roof orientation ("along" or "across" relative to longest side)
    if let Some(orient) = building.roof_orientation {
        tags.insert("roof:orientation".to_string(), orient.to_string());
    }

    // Facade color
    if let Some(ref color) = building.facade_color {
        tags.insert("building:colour".to_string(), color.clone());
    }

    // Roof color
    if let Some(ref color) = building.roof_color {
        tags.insert("roof:colour".to_string(), color.clone());
    }

    // Overture's vocabulary matches OSM's, so the value passes through verbatim.
    if let Some(mat) = building.facade_material {
        tags.insert("building:material".to_string(), mat.to_string());
    }

    // A rise near the building height would collapse the walls, so guard relatively.
    if let Some(rh) = building.roof_height {
        let plausible = (0.5..100.0).contains(&rh) && building.height.is_none_or(|h| rh < h * 0.75);
        if plausible {
            tags.insert("roof:height".to_string(), format!("{rh:.1}"));
        }
    }

    // Source tracking
    tags.insert("source".to_string(), "overture_maps".to_string());

    Some(ProcessedWay {
        id: base_id,
        nodes,
        tags,
    })
}

/// A measured height too low to be built to, in metres, which caps what the generator guesses.
pub(crate) const MEASURED_LOW_TAG: &str = "arnis:measured_low";
/// Height of a building Overture gives one floor and no metres.
const ONE_FLOOR_M: f64 = 4.0;

/// Map Overture subtype/class to OSM building tag value.
fn overture_class_to_osm_building<'a>(subtype: Option<&'a str>, class: Option<&'a str>) -> &'a str {
    // Try class first (more specific)
    if let Some(class) = class {
        match class {
            "house" | "detached" => return "house",
            "apartments" | "apartment" => return "apartments",
            "residential" => return "residential",
            "commercial" => return "commercial",
            "retail" => return "retail",
            "office" => return "office",
            "industrial" => return "industrial",
            "warehouse" => return "warehouse",
            "garage" | "garages" => return "garage",
            "shed" => return "shed",
            "school" => return "school",
            "hospital" => return "hospital",
            "church" => return "church",
            "hotel" => return "hotel",
            "agricultural" => return "farm_auxiliary",
            // Classes named as in OpenStreetMap.
            "mosque" | "temple" | "synagogue" | "cathedral" | "chapel" | "farm" | "barn"
            | "farm_auxiliary" | "stable" | "cowshed" | "sty" | "bungalow" | "terrace"
            | "semidetached_house" | "cabin" | "hut" | "dormitory" | "carport" | "greenhouse"
            | "glasshouse" | "hangar" | "factory" | "manufacture" | "supermarket" | "kiosk"
            | "kindergarten" | "college" | "university" | "public" | "civic" | "government"
            | "sports_hall" | "sports_centre" | "service" | "toilets" | "outbuilding"
            | "boathouse" | "transformer_tower" => return class,
            _ => {}
        }
    }

    // Fall back to subtype
    if let Some(subtype) = subtype {
        match subtype {
            "residential" => return "residential",
            "commercial" => return "commercial",
            "industrial" => return "industrial",
            "agricultural" => return "farm_auxiliary",
            "civic" | "government" | "education" => return "public",
            "medical" => return "hospital",
            "religious" => return "church",
            "transportation" => return "transportation",
            "outbuilding" => return "shed",
            _ => {}
        }
    }

    "yes" // Generic building
}

/// Hash a GERS UUID string to a u64 with the high bit set.
///
/// Uses FNV-1a (not `DefaultHasher`) so that IDs are deterministic across
/// Rust compiler versions — `DefaultHasher`'s algorithm is explicitly not
/// a stable API contract.
///
/// Setting bit 63 guarantees no collision with OSM IDs (which are sequential
/// positive u64 currently up to ~12 billion, well under 2^34).
fn gers_id_to_u64(gers_id: &str) -> u64 {
    // FNV-1a parameters for u64
    const FNV_OFFSET: u64 = 0xcbf29ce484222325;
    const FNV_PRIME: u64 = 0x100000001b3;

    let mut hash = FNV_OFFSET;
    for byte in gers_id.as_bytes() {
        hash ^= *byte as u64;
        hash = hash.wrapping_mul(FNV_PRIME);
    }
    hash | OVERTURE_ID_HIGH_BIT
}

// ─── Sparse byte reader for row-group-only downloads ─────────────────────

/// A sparse in-memory file reader for Parquet.
///
/// Only pre-fetched byte ranges are available; attempts to read uncached
/// regions return an error. This lets us download only the footer and
/// matching row groups (~4-5 MB each) instead of entire partition files
/// (~580 MB each).
struct SparseBytes {
    file_size: u64,
    /// Sorted (by offset) byte ranges fetched from the remote file.
    ranges: Vec<(u64, bytes::Bytes)>,
}

impl SparseBytes {
    fn new(file_size: u64) -> Self {
        Self {
            file_size,
            ranges: Vec::new(),
        }
    }

    fn add_range(&mut self, offset: u64, data: bytes::Bytes) {
        self.ranges.push((offset, data));
    }

    /// Sort ranges by offset. Call after all ranges have been added.
    fn finalize(&mut self) {
        self.ranges.sort_by_key(|(off, _)| *off);
    }
}

impl Length for SparseBytes {
    fn len(&self) -> u64 {
        self.file_size
    }
}

impl ChunkReader for SparseBytes {
    type T = std::io::Cursor<bytes::Bytes>;

    fn get_read(&self, start: u64) -> parquet::errors::Result<Self::T> {
        for (offset, data) in &self.ranges {
            let chunk_end = *offset + data.len() as u64;
            if start >= *offset && start < chunk_end {
                let local_start = (start - *offset) as usize;
                return Ok(std::io::Cursor::new(data.slice(local_start..)));
            }
        }
        Err(parquet::errors::ParquetError::General(format!(
            "Byte offset {start} not in pre-fetched ranges"
        )))
    }

    fn get_bytes(&self, start: u64, length: usize) -> parquet::errors::Result<bytes::Bytes> {
        let end = start + length as u64;
        for (offset, data) in &self.ranges {
            let chunk_end = *offset + data.len() as u64;
            if start >= *offset && end <= chunk_end {
                let local_start = (start - *offset) as usize;
                return Ok(data.slice(local_start..local_start + length));
            }
        }
        Err(parquet::errors::ParquetError::General(format!(
            "Byte range [{start}, {end}) not in pre-fetched ranges"
        )))
    }
}

/// Calculate the byte range of a row group from Parquet metadata.
///
/// Returns `(offset, length)` covering all column chunks in the row group.
/// Column chunks within a row group are stored contiguously, so a single
/// HTTP Range request can fetch the entire group.
fn row_group_byte_range(metadata: &ParquetMetaData, rg_idx: usize) -> (u64, u64) {
    let rg_meta = metadata.row_group(rg_idx);
    let mut min_offset = u64::MAX;
    let mut max_end = 0u64;

    for i in 0..rg_meta.num_columns() {
        let col = rg_meta.column(i);
        // Column data starts at dictionary_page_offset (if present) or data_page_offset
        let start = col
            .dictionary_page_offset()
            .unwrap_or_else(|| col.data_page_offset()) as u64;
        let end = start + col.compressed_size() as u64;
        min_offset = min_offset.min(start);
        max_end = max_end.max(end);
    }

    (min_offset, max_end.saturating_sub(min_offset))
}

// ─── Partition byte cache ────────────────────────────────────────────────
//
// A release is immutable, so every byte range read out of one of its partitions
// is too. Row-group ranges are a function of the file rather than of the request,
// so two runs over the same area - and usually two runs over the same city - ask
// for exactly the same ranges. Without this the Parquet transport re-downloads
// its ~1.3 MB footer and every matching row group on every single run.

/// Cache directory for one partition file, or `None` when either the release or
/// the file name is not something we will build a path from.
fn partition_cache_dir(release: &str, url: &str) -> Option<std::path::PathBuf> {
    let name = url.rsplit('/').next().filter(|segment| {
        !segment.is_empty()
            && segment.len() <= 128
            && segment
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
            && !segment.starts_with('.')
    })?;
    cache::release_dir(release).map(|d| d.join("parquet").join(name))
}

/// Size of a partition file, from cache when it has been read before.
fn partition_size_cached(
    client: &Client,
    url: &str,
    cache_dir: Option<&std::path::Path>,
) -> Result<u64, Box<dyn std::error::Error>> {
    let path = cache_dir.map(|d| d.join("size"));
    if let Some(size) = path
        .as_ref()
        .and_then(|p| cache::read(p))
        .and_then(|raw| String::from_utf8(raw).ok())
        .and_then(|text| text.trim().parse::<u64>().ok())
        .filter(|size| *size >= 12)
    {
        return Ok(size);
    }

    crate::net::ensure_online("Overture GeoParquet")?;
    stats::record_request();
    let head_resp = client.head(url).send()?;
    if !head_resp.status().is_success() {
        return Err(format!("HEAD request failed: {}", head_resp.status()).into());
    }
    let file_size: u64 = head_resp
        .headers()
        .get("content-length")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.parse().ok())
        .ok_or("Missing Content-Length header")?;
    if file_size < 12 {
        return Err("File too small to be valid Parquet".into());
    }
    if let Some(path) = &path {
        cache::write_atomic(path, file_size.to_string().as_bytes());
    }
    Ok(file_size)
}

/// Fetch a byte range of a partition, reading from and populating the cache.
fn fetch_partition_range(
    client: &Client,
    url: &str,
    cache_dir: Option<&std::path::Path>,
    start: u64,
    length: u64,
) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    fetch_partition_range_with_attempts(
        client,
        url,
        cache_dir,
        start,
        length,
        OVERTURE_RANGE_ATTEMPTS,
    )
}

fn fetch_partition_range_with_attempts(
    client: &Client,
    url: &str,
    cache_dir: Option<&std::path::Path>,
    start: u64,
    length: u64,
    max_attempts: u32,
) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    let path = cache_dir.map(|d| d.join(format!("{start}_{length}.bin")));
    if let Some(path) = &path {
        if let Some(bytes) = cache::read(path) {
            // A short file is a write that did not finish; refetching costs one
            // request, trusting it would corrupt a row group.
            if bytes.len() as u64 == length {
                stats::record_cached(length);
                return Ok(bytes);
            }
        }
    }
    let bytes = fetch_range_with_attempts(client, url, start, length, max_attempts)?;
    if let Some(path) = &path {
        cache::write_atomic(path, &bytes);
    }
    Ok(bytes)
}

/// As [`fetch_range`], with the retry budget chosen by the caller.
fn fetch_range_with_attempts(
    client: &Client,
    url: &str,
    start: u64,
    length: u64,
    max_attempts: u32,
) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    if length == 0 {
        return Err("fetch_range called with length 0".into());
    }
    crate::net::ensure_online("Overture GeoParquet")?;
    // Row-group offsets and lengths come from the partition footer, which is
    // network data. Wrapping would turn a bad range into a plausible small one.
    let end = start
        .checked_add(length - 1)
        .ok_or_else(|| format!("range {start}+{length} overflows the partition"))?;
    let mut last_error = String::new();

    for attempt in 0..max_attempts.max(1) {
        if attempt > 0 {
            std::thread::sleep(Duration::from_millis(500 << (attempt - 1)));
        }
        stats::record_request();
        let response = match client
            .get(url)
            .header("Range", format!("bytes={start}-{end}"))
            .send()
        {
            Ok(response) => response,
            Err(e) => {
                last_error = format!("range request to {url} failed: {e}");
                continue;
            }
        };

        let status = response.status();
        if status.as_u16() != 206 {
            last_error = format!("HTTP {status} fetching range from {url} (expected 206)");
            // Only an overloaded or rate-limiting host can answer differently next time.
            if !(status.is_server_error() || status.as_u16() == 429) {
                break;
            }
            continue;
        }

        match response.bytes() {
            Ok(body) => {
                stats::record_network(body.len() as u64);
                return Ok(body.to_vec());
            }
            Err(e) => last_error = format!("range body from {url} could not be read: {e}"),
        }
    }

    Err(last_error.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::osm_parser::{ProcessedRelation, ProcessedWay};

    fn hint_way(id: u64, tags: &[(&str, &str)]) -> ProcessedElement {
        ProcessedElement::Way(ProcessedWay {
            id,
            nodes: Vec::new(),
            tags: tags
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
        })
    }

    #[test]
    fn a_hint_as_tall_as_the_parts_beside_it_is_refused() {
        // The Westin Bonaventure: towers of 117 m beside an outline Overture puts at 28 floors.
        let outline = || -> HashMap<String, String> {
            [
                ("building", "office"),
                (crate::osm_parser::PARTS_TOP_TAG, "117.4"),
            ]
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
        };
        let floors = |n| OsmAttributeHint {
            height_m: None,
            num_floors: Some(n),
        };
        // Built at four metres a storey on a raised ground floor, 28 floors make 114 m.
        assert!(!fill_tags(&floors(28), &mut outline()));
        assert!(fill_tags(&floors(20), &mut outline()));
    }

    #[test]
    fn a_bridge_support_takes_no_hint() {
        let hint = OsmAttributeHint {
            height_m: Some(24.0),
            num_floors: None,
        };
        let mut pier: HashMap<String, String> = [("building", "yes"), ("bridge:support", "pier")]
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        assert!(!fill_tags(&hint, &mut pier));
        assert!(!pier.contains_key("height"));
    }

    #[test]
    fn footprints_overture_added_in_water_are_left_out() {
        // A river runs from x = 100 to x = 200.
        let wet = |x: i32, _z: i32| (100..200).contains(&x);
        let square = |id: u64, x: i32| {
            let corners = [(x, 0), (x + 10, 0), (x + 10, 10), (x, 10), (x, 0)];
            ProcessedElement::Way(ProcessedWay {
                id,
                nodes: corners
                    .iter()
                    .map(|&(x, z)| ProcessedNode {
                        id: 0,
                        tags: Default::default(),
                        x,
                        z,
                    })
                    .collect(),
                tags: HashMap::from([("building".to_string(), "yes".to_string())]),
            })
        };
        let mut elements = vec![
            square(gers_id_to_u64("barge"), 140),
            square(gers_id_to_u64("bank"), 40),
            // Half on the bank: a boathouse, not a shadow on the river, whichever
            // corner its ring starts at.
            square(gers_id_to_u64("boathouse"), 95),
            square(gers_id_to_u64("slipway"), 195),
            // OSM's own building on a pier.
            square(7, 150),
        ];
        assert_eq!(drop_where_wet(&mut elements, wet), 1);
        let kept: Vec<u64> = elements.iter().map(|e| e.id()).collect();
        assert_eq!(
            kept,
            [
                gers_id_to_u64("bank"),
                gers_id_to_u64("boathouse"),
                gers_id_to_u64("slipway"),
                7
            ]
        );
    }

    #[test]
    fn footprints_on_the_shore_or_a_pier_stay() {
        // A river from x = 100 to x = 200, flat ground around it. A footprint that ESA
        // half drowned on the quay stays, as do kiosks on a pier mapped as an area and
        // on one mapped as a line, and on a wide one mapped as a line with a width;
        // those out on the river go, the boat moored beside the narrow line too.
        let ground = crate::ground::test_support::ground_with_water(300, 80, 0.0, |x, _| {
            (100..200).contains(&x)
        });
        let bbox = XZBBox::rect_from_min_max(0, 0, 299, 79).unwrap();
        let way = |id: u64, corners: &[(i32, i32)], tag: (&str, &str)| {
            ProcessedElement::Way(ProcessedWay {
                id,
                nodes: corners
                    .iter()
                    .map(|&(x, z)| ProcessedNode {
                        id: 0,
                        tags: Default::default(),
                        x,
                        z,
                    })
                    .collect(),
                tags: HashMap::from([(tag.0.to_string(), tag.1.to_string())]),
            })
        };
        let square = |id: &str, x: i32, z: i32| {
            let corners = [(x, z), (x + 10, z), (x + 10, z + 10), (x, z + 10), (x, z)];
            way(gers_id_to_u64(id), &corners, ("building", "yes"))
        };
        let pier = ("man_made", "pier");
        let mut elements = vec![
            square("quay", 101, 10),
            square("barge", 145, 10),
            square("kiosk", 175, 10),
            way(
                9,
                &[(165, 5), (195, 5), (195, 35), (165, 35), (165, 5)],
                pier,
            ),
            square("pier end", 150, 50),
            square("moored", 150, 62),
            way(10, &[(120, 55), (190, 55)], pier),
            way(11, &[(105, 35), (140, 35)], pier),
            square("wide pier kiosk", 115, 40),
        ];
        if let ProcessedElement::Way(wide) = &mut elements[7] {
            wide.tags.insert("width".to_string(), "20".to_string());
        }
        assert_eq!(
            drop_footprints_in_water(&mut elements, &ground, &bbox, 1.0),
            2
        );
        let kept: Vec<u64> = elements.iter().map(|e| e.id()).collect();
        assert_eq!(
            kept,
            [
                gers_id_to_u64("quay"),
                gers_id_to_u64("kiosk"),
                9,
                gers_id_to_u64("pier end"),
                10,
                11,
                gers_id_to_u64("wide pier kiosk")
            ]
        );
    }

    fn hints_with(key: OsmRef, hint: OsmAttributeHint) -> OvertureHints {
        let mut hints = OvertureHints::default();
        hints.insert(key, hint);
        hints
    }

    #[test]
    fn record_id_parses_way_and_relation_with_and_without_version() {
        assert_eq!(
            parse_record_id("w519166507@9"),
            Some(OsmRef {
                kind: "way",
                id: 519166507
            })
        );
        assert_eq!(
            parse_record_id("r12345"),
            Some(OsmRef {
                kind: "relation",
                id: 12345
            })
        );
        // Nodes cannot be footprints, and junk must not resolve to some way.
        assert_eq!(parse_record_id("n2757802019@1"), None);
        assert_eq!(parse_record_id("519166507"), None);
        assert_eq!(parse_record_id("w"), None);
        assert_eq!(parse_record_id("wabc@1"), None);
        assert_eq!(parse_record_id(""), None);
    }

    #[test]
    fn hint_fills_height_only_when_osm_has_none() {
        let key = OsmRef {
            kind: "way",
            id: 42,
        };
        let hints = hints_with(
            key,
            OsmAttributeHint {
                height_m: Some(18.0),
                num_floors: Some(6),
            },
        );

        let mut elements = vec![hint_way(42, &[("building", "yes")])];
        assert_eq!(hints.apply(&mut elements), 1);
        let tags = elements[0].tags();
        assert_eq!(tags.get("height").map(String::as_str), Some("18.0"));
        assert_eq!(tags.get("building:levels").map(String::as_str), Some("6"));
        assert_eq!(
            tags.get("arnis:height_source").map(String::as_str),
            Some("overture_maps")
        );
    }

    #[test]
    fn existing_osm_height_or_levels_is_never_overwritten() {
        let key = OsmRef {
            kind: "way",
            id: 42,
        };
        let hints = hints_with(
            key,
            OsmAttributeHint {
                height_m: Some(18.0),
                num_floors: Some(6),
            },
        );

        // A height tag blocks the whole hint.
        let mut tagged_height = vec![hint_way(42, &[("building", "yes"), ("height", "7")])];
        assert_eq!(hints.apply(&mut tagged_height), 0);
        assert_eq!(
            tagged_height[0].tags().get("height").map(String::as_str),
            Some("7")
        );

        // So does a levels tag, since it is the other vertical source.
        let mut tagged_levels = vec![hint_way(
            42,
            &[("building", "yes"), ("building:levels", "2")],
        )];
        assert_eq!(hints.apply(&mut tagged_levels), 0);
        assert!(!tagged_levels[0].tags().contains_key("height"));
    }

    #[test]
    fn hints_skip_non_buildings_and_unmatched_ids() {
        let hints = hints_with(
            OsmRef {
                kind: "way",
                id: 42,
            },
            OsmAttributeHint {
                height_m: Some(18.0),
                num_floors: None,
            },
        );

        // Right id, but not a building.
        let mut not_a_building = vec![hint_way(42, &[("highway", "residential")])];
        assert_eq!(hints.apply(&mut not_a_building), 0);

        // Building, but a different id.
        let mut other_id = vec![hint_way(43, &[("building", "yes")])];
        assert_eq!(hints.apply(&mut other_id), 0);

        // Same numeric id on a relation must not collect a way's hint.
        let mut relation = vec![ProcessedElement::Relation(ProcessedRelation {
            id: 42,
            tags: [("building".to_string(), "yes".to_string())]
                .into_iter()
                .collect(),
            members: Vec::new(),
        })];
        assert_eq!(hints.apply(&mut relation), 0);
    }

    #[test]
    fn implausible_heights_are_dropped() {
        let key = OsmRef {
            kind: "way",
            id: 42,
        };

        // Sub-metre ML sliver: rejected, and with no floors nothing is applied.
        let sliver = hints_with(
            key,
            OsmAttributeHint {
                height_m: Some(0.4),
                num_floors: None,
            },
        );
        assert_eq!(sliver.len(), 0, "the sliver must not even be stored");
        let mut elements = vec![hint_way(42, &[("building", "yes")])];
        assert_eq!(sliver.apply(&mut elements), 0);
        assert!(!elements[0].tags().contains_key("height"));

        // Absurd tower: same treatment.
        let absurd = hints_with(
            key,
            OsmAttributeHint {
                height_m: Some(4000.0),
                num_floors: None,
            },
        );
        let mut elements = vec![hint_way(42, &[("building", "yes")])];
        assert_eq!(absurd.apply(&mut elements), 0);

        // A single floor adds nothing over the generator's own inference.
        let one_floor = hints_with(
            key,
            OsmAttributeHint {
                height_m: None,
                num_floors: Some(1),
            },
        );
        let mut elements = vec![hint_way(42, &[("building", "yes")])];
        assert_eq!(one_floor.apply(&mut elements), 0);
    }

    #[test]
    fn hinted_heights_count_for_the_build_height_check() {
        let mut hints = OvertureHints::default();
        for id in [10, 11] {
            hints.insert(
                OsmRef { kind: "way", id },
                OsmAttributeHint {
                    height_m: Some(420.0),
                    num_floors: None,
                },
            );
        }
        let data: crate::osm_parser::OsmData = serde_json::from_str(
            r#"{"elements": [
                {"type": "node", "id": 1, "lat": 40.0, "lon": -74.0},
                {"type": "way", "id": 10, "nodes": [1], "tags": {"building": "yes"}},
                {"type": "way", "id": 11, "nodes": [1], "tags": {"building": "yes", "height": "10"}}
            ]}"#,
        )
        .unwrap();
        // The untagged building takes Overture's height, the tagged one keeps its own 10 m.
        let tall = |hints: Option<&OvertureHints>| {
            crate::elevation::peaks::tall_structures_in(
                &data,
                1.0,
                true,
                hints,
                &Default::default(),
            )
        };
        let found = tall(Some(&hints));
        assert_eq!(
            found.iter().map(|m| m.height_m).collect::<Vec<_>>(),
            vec![420.0]
        );
        assert!(tall(None).is_empty());
    }

    #[test]
    fn unusable_rows_do_not_occupy_the_hint_budget() {
        let mut hints = OvertureHints::default();
        // Most Overture rows carry no height or floor count at all.
        hints.insert(
            OsmRef { kind: "way", id: 1 },
            OsmAttributeHint {
                height_m: None,
                num_floors: None,
            },
        );
        // Values the generator would reject are just as useless.
        hints.insert(
            OsmRef { kind: "way", id: 2 },
            OsmAttributeHint {
                height_m: Some(0.4),
                num_floors: Some(1),
            },
        );
        assert_eq!(hints.len(), 0);

        // A row with one usable value is still worth keeping.
        hints.insert(
            OsmRef { kind: "way", id: 3 },
            OsmAttributeHint {
                height_m: Some(0.4),
                num_floors: Some(4),
            },
        );
        assert_eq!(hints.len(), 1);
    }

    #[test]
    fn a_full_map_still_completes_the_buildings_it_tracks() {
        let tracked = OsmRef { kind: "way", id: 1 };
        let mut hints = OvertureHints::default();
        hints.insert_capped(
            tracked,
            OsmAttributeHint {
                height_m: None,
                num_floors: Some(4),
            },
            1,
        );
        assert_eq!(hints.len(), 1);

        // At capacity a new building is refused ...
        hints.insert_capped(
            OsmRef { kind: "way", id: 2 },
            OsmAttributeHint {
                height_m: Some(18.0),
                num_floors: None,
            },
            1,
        );
        assert_eq!(hints.len(), 1);

        // ... but one already tracked can still be completed by a later row.
        hints.insert_capped(
            tracked,
            OsmAttributeHint {
                height_m: Some(18.0),
                num_floors: None,
            },
            1,
        );

        let mut elements = vec![hint_way(1, &[("building", "yes")])];
        assert_eq!(hints.apply(&mut elements), 1);
        assert_eq!(
            elements[0].tags().get("height").map(String::as_str),
            Some("18.0")
        );
        assert_eq!(
            elements[0]
                .tags()
                .get("building:levels")
                .map(String::as_str),
            Some("4")
        );
    }

    #[test]
    fn duplicate_rows_do_not_clobber_a_richer_hint() {
        let key = OsmRef {
            kind: "way",
            id: 42,
        };
        let mut hints = OvertureHints::default();
        hints.insert(
            key,
            OsmAttributeHint {
                height_m: Some(18.0),
                num_floors: Some(6),
            },
        );
        // A second, emptier row for the same building must not erase the first.
        hints.insert(
            key,
            OsmAttributeHint {
                height_m: None,
                num_floors: None,
            },
        );

        let mut elements = vec![hint_way(42, &[("building", "yes")])];
        assert_eq!(hints.apply(&mut elements), 1);
        assert_eq!(
            elements[0].tags().get("height").map(String::as_str),
            Some("18.0")
        );
    }

    #[test]
    fn test_parse_release_listing() {
        let body = r#"<?xml version="1.0" encoding="UTF-8"?>
<ListBucketResult xmlns="http://s3.amazonaws.com/doc/2006-03-01/"><Name>overturemaps-us-west-2</Name><Prefix>release/</Prefix><KeyCount>2</KeyCount><MaxKeys>1000</MaxKeys><Delimiter>/</Delimiter><IsTruncated>false</IsTruncated><CommonPrefixes><Prefix>release/2026-06-17.0/</Prefix></CommonPrefixes><CommonPrefixes><Prefix>release/2026-07-22.0/</Prefix></CommonPrefixes></ListBucketResult>"#;

        assert_eq!(
            parse_release_listing(body).unwrap(),
            vec!["2026-07-22.0", "2026-06-17.0"]
        );
    }

    #[test]
    fn test_release_sort_key_orders_revisions_numerically() {
        let mut releases = vec!["2026-07-22.9", "2026-06-17.0", "2026-07-22.10"];
        releases.sort_by(|a, b| release_sort_key(b).cmp(&release_sort_key(a)));
        assert_eq!(
            releases,
            vec!["2026-07-22.10", "2026-07-22.9", "2026-06-17.0"]
        );
    }

    #[test]
    fn the_bundled_fallback_release_is_a_release_name() {
        // It is used as a path segment for the cache and interpolated into a
        // URL, so a typo here must fail the build, not a user's fetch.
        assert!(cache::is_valid_release(OVERTURE_STAC_RELEASE_FALLBACK));
    }

    #[test]
    fn partition_bytes_are_cached_under_their_release_and_file() {
        let dir = partition_cache_dir(
            "2026-08-19.0",
            "https://overturemaps-us-west-2.s3.amazonaws.com/release/2026-08-19.0/\
             theme=buildings/type=building/part-00042-abc-c000.zstd.parquet",
        )
        .expect("a normal partition URL is cacheable");
        assert!(dir.ends_with("2026-08-19.0/parquet/part-00042-abc-c000.zstd.parquet"));

        // Only the last URL segment is used, so `..` earlier in a path is
        // discarded rather than traversed. What must be refused is a *segment*
        // that would escape the directory or collide with our own bookkeeping.
        for url in [
            "https://host/a/..",
            "https://host/a/.",
            "https://host/a/",
            "https://host/a/.hidden",
            "https://host/a/name%2Fwith%2Fescapes",
            "https://host/a/name with spaces",
        ] {
            assert!(
                partition_cache_dir("2026-08-19.0", url).is_none(),
                "{url} must not become a cache path"
            );
        }
        // Whatever survives is a single harmless segment inside the release dir.
        let odd = partition_cache_dir("2026-08-19.0", "https://host/release/../../etc/passwd")
            .expect("a plain trailing name is usable");
        assert_eq!(
            odd,
            cache::release_dir("2026-08-19.0")
                .unwrap()
                .join("parquet")
                .join("passwd")
        );

        assert!(partition_cache_dir("../evil", "https://host/a/part-0.parquet").is_none());
    }

    #[test]
    fn shared_listing_round_trips_and_falls_back_when_empty() {
        let releases = vec!["2026-09-16.0".to_string(), "2026-08-19.0".to_string()];
        assert_eq!(
            shared_listing(Some(&releases.join(","))),
            Some(releases.clone())
        );
        // Unset or empty: the piece discovers for itself.
        assert_eq!(shared_listing(None), None);
        assert_eq!(shared_listing(Some("")), None);
        assert_eq!(shared_listing(Some(",")), None);
    }

    #[test]
    fn release_candidates_end_with_the_remembered_and_bundled_fallbacks() {
        let discovered = |names: &[&str]| names.iter().map(|s| s.to_string()).collect::<Vec<_>>();

        // Discovery answers first, then the remembered release, then the
        // bundled constant: a machine offline at the bucket still has something
        // to try, and it is a release that actually worked here.
        let candidates = build_release_candidates(
            discovered(&["2026-09-16.0", "2026-09-01.0"]),
            Some("2026-05-01.0".to_string()),
        );
        assert_eq!(
            candidates,
            vec![
                "2026-09-16.0",
                "2026-09-01.0",
                "2026-05-01.0",
                OVERTURE_STAC_RELEASE_FALLBACK
            ]
        );

        // Discovery failing leaves exactly the two fallbacks.
        assert_eq!(
            build_release_candidates(Vec::new(), Some("2026-05-01.0".to_string())),
            vec!["2026-05-01.0", OVERTURE_STAC_RELEASE_FALLBACK]
        );
        assert_eq!(
            build_release_candidates(Vec::new(), None),
            vec![OVERTURE_STAC_RELEASE_FALLBACK]
        );

        // A fallback already discovered is not tried twice. In practice this is
        // the normal case, since only two releases are ever online.
        assert_eq!(
            build_release_candidates(
                discovered(&[OVERTURE_STAC_RELEASE_FALLBACK]),
                Some(OVERTURE_STAC_RELEASE_FALLBACK.to_string()),
            ),
            vec![OVERTURE_STAC_RELEASE_FALLBACK]
        );

        // The bound holds however long the listing is. Losing this is how a
        // slow host turns one fetch into an unbounded wait.
        let many = discovered(&[
            "2026-09-16.0",
            "2026-09-01.0",
            "2026-08-19.0",
            "2026-07-22.0",
            "2026-06-17.0",
        ]);
        let candidates = build_release_candidates(many, Some("2026-05-01.0".to_string()));
        assert_eq!(candidates.len(), OVERTURE_MAX_RELEASE_ATTEMPTS);

        // Malformed names from a bucket listing never reach a URL or a path.
        assert!(cache::is_valid_release(OVERTURE_STAC_RELEASE_FALLBACK));
        let filtered = build_release_candidates(
            discovered(&["release/2026-08-19.0", "latest", "../x"]),
            None,
        );
        assert_eq!(filtered, vec![OVERTURE_STAC_RELEASE_FALLBACK]);
    }

    #[test]
    fn a_neighbour_in_the_corner_of_an_l_stays_and_duplicates_go() {
        use crate::element_processing::building_test_support::rect_way;
        // An L: 40 by 40 blocks without its north east 30 by 30.
        let l = |id: u64| {
            let mut way = rect_way(id, 0, 0, 40, 40, &[("building", "yes")]);
            way.nodes = [
                (0, 0),
                (10, 0),
                (10, 30),
                (40, 30),
                (40, 40),
                (0, 40),
                (0, 0),
            ]
            .iter()
            .enumerate()
            .map(|(i, &(x, z))| ProcessedNode {
                id: id * 100 + i as u64,
                tags: Default::default(),
                x,
                z,
            })
            .collect();
            ProcessedElement::Way(way)
        };
        let house = |x0, z0, x1, z1| {
            ProcessedElement::Way(rect_way(7, x0, z0, x1, z1, &[("building", "yes")]))
        };
        let osm = [l(1)];
        let kept = |found| deduplicate_against_osm(vec![found], &osm).len();
        assert_eq!(kept(house(20, 5, 35, 20)), 1, "the neighbour in the corner");
        assert_eq!(kept(house(1, 5, 9, 20)), 0, "a duplicate of one wing");
        assert_eq!(kept(l(2)), 0, "the same L, its centroid outside it");
        // A third of it over the wing, its centroid beside it.
        assert_eq!(kept(house(6, 5, 18, 20)), 0);
        assert_eq!(kept(house(9, 5, 30, 20)), 1);
    }

    #[test]
    fn narrow_wings_are_measured_even_when_the_centroid_falls_in_the_yard() {
        use crate::element_processing::building_test_support::rect_way;
        let l = |id| {
            let mut w = rect_way(id, 0, 0, 100, 100, &[("building", "yes")]);
            w.nodes = [
                (0, 0),
                (4, 0),
                (4, 96),
                (100, 96),
                (100, 100),
                (0, 100),
                (0, 0),
            ]
            .into_iter()
            .enumerate()
            .map(|(i, (x, z))| ProcessedNode {
                id: id * 100 + i as u64,
                tags: Default::default(),
                x,
                z,
            })
            .collect();
            ProcessedElement::Way(w)
        };
        let yard = ProcessedElement::Way(rect_way(3, 22, 72, 32, 80, &[("building", "yes")]));
        assert!(deduplicate_against_osm(vec![l(1)], &[l(2)]).is_empty());
        assert_eq!(deduplicate_against_osm(vec![l(1)], &[yard]).len(), 1);
        let ProcessedElement::Way(mut gone) = l(4) else {
            unreachable!()
        };
        gone.tags.clear();
        gone.tags
            .insert(crate::osm_parser::BUILDING_GONE_TAG.into(), "yes".into());
        assert!(deduplicate_against_osm(vec![l(1)], &[ProcessedElement::Way(gone)]).is_empty());
    }

    #[test]
    fn a_rotated_start_vertex_and_overlapping_parts_do_not_change_the_threshold() {
        use crate::element_processing::building_test_support::rect_way;
        let part = |id, x0, x1| {
            ProcessedElement::Way(rect_way(id, x0, -10, x1, 11, &[("building:part", "yes")]))
        };
        let mut house = rect_way(1, 0, 0, 20, 10, &[("building", "yes")]);
        for _ in 0..4 {
            let kept = |osm: &[_]| {
                deduplicate_against_osm(vec![ProcessedElement::Way(house.clone())], osm).len()
            };
            assert_eq!(kept(&[part(2, -10, 5), part(3, 0, 5)]), 1, "same 25% twice");
            assert_eq!(kept(&[part(2, -10, 5), part(3, 19, 30)]), 0, "30% together");
            house.nodes[..4].rotate_left(1);
            house.nodes[4] = house.nodes[0].clone();
        }
    }

    #[test]
    fn only_a_closed_outer_can_hide_a_building_and_its_courtyard_stays_clear() {
        use crate::element_processing::building_test_support::{rect_way, tag_map};
        use crate::osm_parser::ProcessedMember;
        let outer = rect_way(100, -40, -40, 40, 40, &[]);
        let hole = rect_way(101, -20, -20, 20, 20, &[]);
        let member = |way: ProcessedWay, role| ProcessedMember {
            role,
            way: way.into(),
        };
        let kept = |members| {
            let rel = ProcessedElement::Relation(ProcessedRelation {
                id: 103,
                tags: tag_map(&[("building", "yes"), ("type", "multipolygon")]),
                members,
            });
            let house =
                ProcessedElement::Way(rect_way(200, -3, -12, 3, -6, &[("building", "yes")]));
            deduplicate_against_osm(vec![house], &[rel]).len()
        };
        use ProcessedMemberRole::{Inner, Outer};
        assert_eq!(
            kept(vec![
                member(outer.clone(), Outer),
                member(hole.clone(), Inner)
            ]),
            1
        );
        assert_eq!(kept(vec![member(hole, Inner)]), 1);
        let mut half = outer.clone();
        half.nodes.truncate(3);
        assert_eq!(kept(vec![member(half.clone(), Outer)]), 1);
        let mut rest = outer;
        rest.nodes.drain(..2);
        assert_eq!(kept(vec![member(half, Outer), member(rest, Outer)]), 0);
    }

    #[test]
    fn very_large_bounds_and_negative_cell_edges() {
        use crate::element_processing::building_test_support::rect_way;
        let way = |id, x0, x1| {
            ProcessedElement::Way(rect_way(id, x0, -16, x1, 16, &[("building", "yes")]))
        };
        let wide = || way(1, -1_000_000, -64);
        let adjacent = || way(2, -64, 0);
        let inside = || way(3, -128, -64);
        let kept = deduplicate_against_osm(vec![adjacent(), inside(), wide()], &[wide()]);
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].id(), 2);
    }

    #[test]
    fn a_building_mapped_as_gone_stays_gone() {
        use crate::element_processing::building_test_support::rect_way;
        let way = |id: u64, x: i32, tags: &[(&str, &str)]| {
            ProcessedElement::Way(rect_way(id, x, 10, x + 8, 18, tags))
        };
        let kept = |osm: &[(&str, &str)]| {
            let found = vec![
                way(1, 10, &[("building", "yes")]),
                way(2, 40, &[("building", "yes")]),
            ];
            deduplicate_against_osm(found, &[way(3, 10, osm)]).len()
        };
        assert_eq!(kept(&[(crate::osm_parser::BUILDING_GONE_TAG, "yes")]), 1);
        assert_eq!(kept(&[("amenity", "parking")]), 2);
        // Buildings on the grounds of a school mapped `building=no` stay.
        let raw = r#"{"elements":[
            {"type":"node","id":1,"lat":54.601,"lon":9.901},
            {"type":"node","id":2,"lat":54.601,"lon":9.909},
            {"type":"node","id":3,"lat":54.609,"lon":9.909},
            {"type":"node","id":4,"lat":54.609,"lon":9.901},
            {"type":"way","id":5,"nodes":[1,2,3,4,1],"tags":{"amenity":"school","building":"BUILDING"}}]}"#;
        let on_grounds = |value: &str| {
            let data = serde_json::from_str(&raw.replace("BUILDING", value)).unwrap();
            let bbox =
                crate::coordinate_system::geographic::LLBBox::new(54.6, 9.9, 54.61, 9.91).unwrap();
            let spec = crate::projection::ProjectionSpec::local(1.0);
            let parsed = crate::osm_parser::parse_osm_data(data, bbox, false, &spec).0;
            let grounds = parsed
                .iter()
                .find(|e| e.tags().contains_key("amenity"))
                .expect("the school");
            let ProcessedElement::Way(grounds) = grounds else {
                panic!("a way")
            };
            let (x, z) = (grounds.nodes[0].x, grounds.nodes[0].z);
            let (x2, z2) = (grounds.nodes[2].x, grounds.nodes[2].z);
            let (cx, cz) = ((x + x2) / 2, (z + z2) / 2);
            let hall = ProcessedElement::Way(rect_way(
                9,
                cx,
                cz,
                cx + 20,
                cz + 12,
                &[("building", "yes")],
            ));
            deduplicate_against_osm(vec![hall], &parsed).len()
        };
        assert_eq!(on_grounds("no"), 1);
        assert_eq!(on_grounds("demolished"), 0);
    }

    // A mistyped id would skip nothing; these are the element ids of the six in Mexico City.
    #[test]
    fn the_false_footprints_are_skipped_by_their_ids() {
        let skipped: Vec<u64> = OVERTURE_SKIP_IDS
            .iter()
            .map(|id| gers_id_to_u64(id))
            .collect();
        for forecourt in [
            13352992285788950352,
            15993001349584690456,
            12965328142143598366,
            17733242529640875076,
            15945235405390154894,
            17482843328354314553,
        ] {
            assert!(skipped.contains(&forecourt), "{forecourt}");
        }
        // Another one on the same plot, over a mapped building.
        assert!(!is_skipped_footprint(
            "4698b59b-6569-427a-b8ff-1818bc28c115"
        ));
    }

    #[test]
    fn test_gers_id_to_u64_high_bit() {
        let id = gers_id_to_u64("08b2a100d2ca5fff0200c4ba4fb6e40a");
        assert!(id & OVERTURE_ID_HIGH_BIT != 0, "High bit must be set");

        // Deterministic
        let id2 = gers_id_to_u64("08b2a100d2ca5fff0200c4ba4fb6e40a");
        assert_eq!(id, id2);

        // Different IDs produce different hashes (probabilistically)
        let id3 = gers_id_to_u64("08b2a100d2ca5fff0200c4ba4fb6e40b");
        assert_ne!(id, id3);
    }

    #[test]
    fn test_overture_class_mapping() {
        assert_eq!(overture_class_to_osm_building(None, Some("house")), "house");
        assert_eq!(
            overture_class_to_osm_building(Some("residential"), None),
            "residential"
        );
        assert_eq!(
            overture_class_to_osm_building(Some("commercial"), Some("retail")),
            "retail" // class takes precedence
        );
        assert_eq!(overture_class_to_osm_building(None, None), "yes");
        for (class, kind) in [
            ("mosque", "mosque"),
            ("cathedral", "cathedral"),
            ("barn", "barn"),
            ("farm", "farm"),
            ("agricultural", "farm_auxiliary"),
            ("carport", "carport"),
            ("sports_hall", "sports_hall"),
            ("garages", "garage"),
        ] {
            assert_eq!(overture_class_to_osm_building(None, Some(class)), kind);
        }
        assert_eq!(
            overture_class_to_osm_building(Some("agricultural"), None),
            "farm_auxiliary"
        );
        assert_eq!(
            overture_class_to_osm_building(Some("religious"), Some("parish")),
            "church"
        );
    }

    #[test]
    fn test_parse_wkb_polygon_le() {
        // A simple WKB polygon: triangle with 4 points (closed ring)
        // Little-endian, Polygon type (3), 1 ring, 4 points
        let mut wkb = Vec::new();
        wkb.push(1u8); // LE
        wkb.extend_from_slice(&3u32.to_le_bytes()); // Polygon
        wkb.extend_from_slice(&1u32.to_le_bytes()); // 1 ring
        wkb.extend_from_slice(&4u32.to_le_bytes()); // 4 points

        // Point 1: (10.0, 20.0)
        wkb.extend_from_slice(&10.0f64.to_le_bytes());
        wkb.extend_from_slice(&20.0f64.to_le_bytes());
        // Point 2: (11.0, 20.0)
        wkb.extend_from_slice(&11.0f64.to_le_bytes());
        wkb.extend_from_slice(&20.0f64.to_le_bytes());
        // Point 3: (11.0, 21.0)
        wkb.extend_from_slice(&11.0f64.to_le_bytes());
        wkb.extend_from_slice(&21.0f64.to_le_bytes());
        // Point 4: (10.0, 20.0) - close ring
        wkb.extend_from_slice(&10.0f64.to_le_bytes());
        wkb.extend_from_slice(&20.0f64.to_le_bytes());

        let coords = parse_wkb_polygon(&wkb).unwrap();
        assert_eq!(coords.len(), 4);
        assert_eq!(coords[0], (10.0, 20.0));
        assert_eq!(coords[1], (11.0, 20.0));
        assert_eq!(coords[2], (11.0, 21.0));
        assert_eq!(coords[3], (10.0, 20.0));
    }

    #[test]
    fn test_parse_wkb_not_polygon() {
        // WKB Point (type 1)
        let mut wkb = Vec::new();
        wkb.push(1u8);
        wkb.extend_from_slice(&1u32.to_le_bytes()); // Point type
        wkb.extend_from_slice(&10.0f64.to_le_bytes());
        wkb.extend_from_slice(&20.0f64.to_le_bytes());

        assert!(parse_wkb_polygon(&wkb).is_none());
    }

    #[test]
    fn test_parse_wkb_too_short() {
        assert!(parse_wkb_polygon(&[]).is_none());
        assert!(parse_wkb_polygon(&[1, 2, 3]).is_none());
    }

    #[test]
    fn test_parse_wkb_polygon_3d() {
        // WKB Polygon Z (type 1003 in ISO WKB): triangle with Z coordinates
        let mut wkb = Vec::new();
        wkb.push(1u8); // LE
        wkb.extend_from_slice(&1003u32.to_le_bytes()); // Polygon Z
        wkb.extend_from_slice(&1u32.to_le_bytes()); // 1 ring
        wkb.extend_from_slice(&4u32.to_le_bytes()); // 4 points

        // Point 1: (10.0, 20.0, 100.0)
        wkb.extend_from_slice(&10.0f64.to_le_bytes());
        wkb.extend_from_slice(&20.0f64.to_le_bytes());
        wkb.extend_from_slice(&100.0f64.to_le_bytes());
        // Point 2: (11.0, 20.0, 100.0)
        wkb.extend_from_slice(&11.0f64.to_le_bytes());
        wkb.extend_from_slice(&20.0f64.to_le_bytes());
        wkb.extend_from_slice(&100.0f64.to_le_bytes());
        // Point 3: (11.0, 21.0, 100.0)
        wkb.extend_from_slice(&11.0f64.to_le_bytes());
        wkb.extend_from_slice(&21.0f64.to_le_bytes());
        wkb.extend_from_slice(&100.0f64.to_le_bytes());
        // Point 4: (10.0, 20.0, 100.0) - close ring
        wkb.extend_from_slice(&10.0f64.to_le_bytes());
        wkb.extend_from_slice(&20.0f64.to_le_bytes());
        wkb.extend_from_slice(&100.0f64.to_le_bytes());

        let coords = parse_wkb_polygon(&wkb).unwrap();
        assert_eq!(coords.len(), 4);
        assert_eq!(coords[0], (10.0, 20.0)); // Z is ignored
        assert_eq!(coords[1], (11.0, 20.0));
    }
}

#[cfg(test)]
mod budget_tests {
    use super::*;

    // A small city keeps the old flat allowance.
    #[test]
    fn a_small_area_gets_the_floor() {
        let bbox = LLBBox::new(41.49, -81.70, 41.52, -81.65).unwrap();
        assert_eq!(overture_building_budget(&bbox), MIN_OVERTURE_BUILDINGS);
    }

    // Between the floor and the ceiling the budget must track the rate, not sit on
    // a clamp. A flat 100k was already spent before a mid-size metro was finished,
    // which is what leaves the districts read last with no footprints (issue #1257).
    #[test]
    fn a_mid_size_area_tracks_the_per_km2_rate() {
        // ~0.15 deg lat by ~0.20 deg lng at 41.5 deg N, about 280 km²: inside the
        // floor and the ceiling, which meet at 100 km² and 500 km² respectively.
        let bbox = LLBBox::new(41.40, -81.80, 41.55, -81.60).unwrap();
        let budget = overture_building_budget(&bbox);
        assert!(
            budget > MIN_OVERTURE_BUILDINGS && budget < MAX_OVERTURE_BUILDINGS,
            "budget {budget} sat on a clamp instead of tracking the rate"
        );
        let expected = (bbox.area_km2() * OVERTURE_BUILDINGS_PER_KM2) as usize;
        assert_eq!(budget, expected);
    }

    // The cap still exists: a continent must not be allowed to exhaust memory.
    #[test]
    fn a_continent_is_clamped_to_the_ceiling() {
        let bbox = LLBBox::new(30.0, -120.0, 50.0, -80.0).unwrap();
        assert_eq!(overture_building_budget(&bbox), MAX_OVERTURE_BUILDINGS);
    }
}
