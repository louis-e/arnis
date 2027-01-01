//! Decides which decal each element needs, then places the frames.
//! Rendering lives in `crate::decals`.

use crate::args::{Args, SignageLevel};
use crate::block_definitions::*;
use crate::bresenham::bresenham_line;
use crate::coordinate_system::geographic::LLBBox;
use crate::decals::font;
use crate::decals::region::SignRegion;
use crate::decals::registry::SpeedStyle;
use crate::decals::{pictograms, DecalKey, DecalRegistry, ShieldStyle, TextStyle, TrafficSign};
use crate::element_processing::building_facade::FacadeAnchor;
use crate::element_processing::buildings::is_underground_building;
use crate::element_processing::get_nearest_road_block;
use crate::element_processing::highways::{
    highway_block_range, is_carriageway, surface_highway_type,
};
use crate::floodfill_cache::{BuildingFootprintBitmap, RoadMaskBitmap};
use crate::osm_parser::{ProcessedElement, ProcessedNode, ProcessedWay};
use crate::world_editor::{WorldEditor, WorldFormat};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Mutex;

/// Longest name rendered on a plate; longer ones are cut in the renderer anyway.
const MAX_NAME_CHARS: usize = 60;

/// One street name blade at an intersection.
#[derive(Clone, Debug)]
pub struct Blade {
    pub name: String,
    /// Unit direction of the street at the node.
    pub dir: (f64, f64),
    /// Half width of the widest way carrying this name at the node.
    pub half_width: i32,
}

/// A street name post at a node where two or more named streets meet.
#[derive(Clone, Debug)]
pub struct IntersectionPost {
    /// The way that places the post (smallest way id among the participants).
    pub owner_way: u64,
    pub blades: Vec<Blade>,
}

/// Node id -> post; built once before element processing.
pub type IntersectionIndex = HashMap<u64, IntersectionPost>;

/// A level crossing node and the headings of the tracks over it.
pub type CrossingRails = ((i32, i32), Vec<(f64, f64)>);

/// A track through a level crossing node: the node and the track's heading.
type TrackLine = ((i32, i32), (f64, f64));

/// Everything the placement code needs; shared read-only across tile threads.
pub struct SignageContext {
    pub registry: DecalRegistry,
    pub level: SignageLevel,
    pub region: SignRegion,
    drives_on_left: bool,
    pub intersections: IntersectionIndex,
    /// Node id -> which way its stop, give-way or crossing sign faces.
    pub node_headings: HashMap<u64, NodeSignHeading>,
    /// Level crossing node -> where it is and the headings of the tracks over it.
    pub crossing_rails: HashMap<u64, CrossingRails>,
    /// Motorway guide signs at exits, by the way that builds them.
    pub guide: crate::element_processing::guide_signs::GuidePlan,
    /// Town entrance signs, by the way they stand on.
    pub town: crate::element_processing::town_signs::TownPlan,
    pub scale: f64,
    /// Placement tally for the end-of-run summary.
    report: Mutex<PlacementReport>,
}

/// Sign kind -> how many were placed, plus a few sample positions for `--debug`.
type PlacementReport = BTreeMap<&'static str, (usize, BTreeSet<(i32, i32, i32)>)>;

/// Sample positions kept per sign kind.
const REPORT_SAMPLES: usize = 4;

impl SignageContext {
    /// A context whose registry holds exactly `keys`, so placement can run in tests.
    #[cfg(test)]
    pub(crate) fn with_keys(keys: Vec<DecalKey>) -> Self {
        SignageContext {
            registry: DecalRegistry::from_keys(keys.into_iter().collect()),
            level: SignageLevel::Basic,
            region: SignRegion::Germanic,
            drives_on_left: false,
            intersections: IntersectionIndex::new(),
            node_headings: HashMap::new(),
            crossing_rails: HashMap::new(),
            guide: Default::default(),
            town: Default::default(),
            scale: 1.0,
            report: Mutex::new(PlacementReport::new()),
        }
    }

    /// Frees what only element placement reads: the node sign headings.
    pub fn release_placement_masks(&mut self) {
        self.node_headings = HashMap::new();
        self.crossing_rails = HashMap::new();
    }

    fn has(&self, key: &DecalKey) -> bool {
        self.registry.contains(key)
    }

    /// Unit vector to the kerb that traffic travelling along this road keeps to.
    fn kerb_side(&self, (dx, dz): (f64, f64)) -> (f64, f64) {
        if self.drives_on_left {
            (dz, -dx)
        } else {
            (-dz, dx)
        }
    }

    /// Records one placed sign of `kind` at an absolute position.
    pub(crate) fn note(&self, kind: &'static str, x: i32, y: i32, z: i32) {
        if let Ok(mut r) = self.report.lock() {
            let (count, samples) = r.entry(kind).or_default();
            *count += 1;
            if samples.len() < REPORT_SAMPLES {
                samples.insert((x, y, z));
            }
        }
    }

    /// One-line summary of what was placed, plus sample teleport targets when `verbose`.
    pub fn summary(&self, verbose: bool) -> String {
        let Ok(r) = self.report.lock() else {
            return String::new();
        };
        if r.is_empty() {
            return "Signage: nothing placed".to_string();
        }
        let mut out = String::from("Signage placed: ");
        out.push_str(
            &r.iter()
                .map(|(k, (count, _))| format!("{count} {k}"))
                .collect::<Vec<_>>()
                .join(", "),
        );
        if verbose {
            for (k, (_, samples)) in r.iter() {
                let tp: Vec<String> = samples
                    .iter()
                    .map(|(x, y, z)| format!("/tp {x} {y} {z}"))
                    .collect();
                out.push_str(&format!("\n  {k}: {}", tp.join("  ")));
            }
        }
        out
    }
}

/// A decal in the bundled font, or a vanilla sign for scripts it lacks.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NameSign {
    Decal(DecalKey),
    Vanilla(String),
}

impl NameSign {
    fn key(&self) -> Option<&DecalKey> {
        match self {
            NameSign::Decal(k) => Some(k),
            NameSign::Vanilla(_) => None,
        }
    }
}

// Decision functions, shared by the pre-pass and the placement handlers.

fn clean_name(raw: &str) -> Option<String> {
    let name: String = raw
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(MAX_NAME_CHARS)
        .collect();
    (!name.is_empty()).then_some(name)
}

/// Plate width in tiles. Text wraps to two lines, and each tile is another map file.
fn fascia_cols(name: &str) -> u8 {
    match name.chars().count() {
        0..=26 => 2,
        27..=44 => 3,
        _ => 4,
    }
}

fn name_sign(
    tags: &HashMap<String, String>,
    style: TextStyle,
    cols: impl Fn(&str) -> u8,
) -> Option<NameSign> {
    let name = clean_name(tags.get("name")?)?;
    if font::supports(&name) {
        Some(NameSign::Decal(DecalKey::text(style, &name, cols(&name))))
    } else {
        Some(NameSign::Vanilla(name))
    }
}

/// Business name plate. Building signage, so `full` only.
pub fn poi_name_sign(tags: &HashMap<String, String>, ctx_level: SignageLevel) -> Option<NameSign> {
    if !ctx_level.full() {
        return None;
    }
    // Physical street furniture already renders as an object with its own decal.
    if let Some(a) = tags.get("amenity") {
        if matches!(
            a.as_str(),
            "recycling"
                | "waste_basket"
                | "waste_disposal"
                | "vending_machine"
                | "atm"
                | "bench"
                | "drinking_water"
                | "fountain"
                | "bicycle_parking"
                | "shelter"
                | "post_box"
                | "parking_space"
        ) {
            return None;
        }
    }
    // Information boards have their own handler, a local map or an "i" post.
    if tags.get("tourism").map(String::as_str) == Some("information") {
        return None;
    }
    pictograms::business_kind(tags)?;
    name_sign(tags, TextStyle::Fascia, fascia_cols)
}

/// House number plate key for a building's tags. Building-owned, so `full` only.
pub fn house_number_key(tags: &HashMap<String, String>, level: SignageLevel) -> Option<DecalKey> {
    if !level.full() {
        return None;
    }
    let n = tags.get("addr:housenumber")?.trim();
    if n.is_empty() || n.chars().count() > 8 || !font::supports(n) {
        return None;
    }
    Some(DecalKey::text(TextStyle::HouseNumber, n, 1))
}

/// Parses `maxspeed` into (value, mph); None for implicit/none/walk values.
fn parse_maxspeed(tags: &HashMap<String, String>, region: SignRegion) -> Option<(u16, bool)> {
    let raw = tags.get("maxspeed")?.trim().to_lowercase();
    let digits: String = raw.chars().take_while(|c| c.is_ascii_digit()).collect();
    if digits.is_empty() {
        return None;
    }
    let value: u16 = digits.parse().ok()?;
    if value == 0 || value > 200 {
        return None;
    }
    // Never print the first number of a list, range or conditional restriction.
    let mph = match raw[digits.len()..].trim() {
        "" => region.default_mph(),
        "km/h" | "kmh" | "kph" => false,
        "mph" => true,
        _ => return None,
    };
    Some((value, mph))
}

/// Highway types that get speed limit signs and route shields.
fn is_signed_road(highway: &str) -> bool {
    matches!(
        highway,
        "motorway"
            | "motorway_link"
            | "trunk"
            | "trunk_link"
            | "primary"
            | "primary_link"
            | "secondary"
            | "secondary_link"
            | "tertiary"
            | "tertiary_link"
            | "unclassified"
            | "residential"
            | "living_street"
    )
}

/// Highway types whose names go on street blades.
fn is_named_street(highway: &str) -> bool {
    is_signed_road(highway) || matches!(highway, "pedestrian" | "service" | "road")
}

fn shield_style(highway: &str, reference: &str, region: SignRegion) -> ShieldStyle {
    match region {
        SignRegion::NorthAmerica => {
            if reference.starts_with('I') {
                ShieldStyle::Interstate
            } else {
                ShieldStyle::White
            }
        }
        SignRegion::UkIreland => {
            // Primary routes are trunk roads in Britain and N roads in Ireland.
            if reference.starts_with('M') || highway.starts_with("motorway") {
                ShieldStyle::Blue
            } else if highway.starts_with("trunk") || reference.starts_with('N') {
                ShieldStyle::Green
            } else {
                ShieldStyle::WhitePlate
            }
        }
        SignRegion::Germanic => {
            if reference.starts_with('A') || highway.starts_with("motorway") {
                ShieldStyle::Blue
            } else {
                ShieldStyle::Yellow
            }
        }
        _ => {
            if highway.starts_with("motorway")
                || reference.starts_with('A')
                || reference.starts_with('E')
            {
                ShieldStyle::Blue
            } else {
                ShieldStyle::Yellow
            }
        }
    }
}

/// Speed limit, route shield, no-entry and cycleway keys for a highway way.
pub struct WaySigns {
    pub speed: Option<DecalKey>,
    pub shield: Option<DecalKey>,
    /// No-entry sign at the exit end of a one-way street.
    pub no_entry: Option<DecalKey>,
    /// Round bicycle sign at the start of a cycleway.
    pub cycleway: Option<DecalKey>,
}

pub fn highway_way_signs(tags: &HashMap<String, String>, region: SignRegion) -> WaySigns {
    let highway = tags.get("highway").map(String::as_str).unwrap_or("");
    let mut out = WaySigns {
        speed: None,
        shield: None,
        no_entry: None,
        cycleway: None,
    };
    if tags.get("area").map(String::as_str) == Some("yes")
        || tags.get("tunnel").is_some_and(|t| t != "no")
        || tags.get("indoor").map(String::as_str) == Some("yes")
    {
        return out;
    }
    if highway == "cycleway" {
        out.cycleway = Some(DecalKey::Traffic(TrafficSign::Bicycle));
        return out;
    }
    if !is_signed_road(highway) {
        return out;
    }
    if tags.get("oneway").is_some_and(|v| v == "yes" || v == "-1") {
        out.no_entry = Some(DecalKey::Traffic(TrafficSign::NoEntry));
    }
    if let Some((value, mph)) = parse_maxspeed(tags, region) {
        out.speed = Some(DecalKey::SpeedLimit {
            value,
            // British speed discs show just the number. The same applies
            // to Irish discs, where unsigned OSM values are metric.
            mph: mph && region != SignRegion::UkIreland,
            style: match (region.speed_style(), mph) {
                (SpeedStyle::CaPlate, true) | (SpeedStyle::UsPlate, false) => SpeedStyle::Disc,
                (style, _) => style,
            },
        });
    }
    if matches!(
        highway,
        "motorway" | "trunk" | "primary" | "secondary" | "tertiary"
    ) {
        if let Some(reference) = tags.get("ref") {
            // First route number only; "A 9;E 45" style lists get their first entry.
            let first = reference.split(';').next().unwrap_or("").trim();
            let text: String = first.chars().take(6).collect();
            if !text.is_empty() && font::supports(&text) {
                out.shield = Some(DecalKey::RouteShield {
                    style: shield_style(highway, &text, region),
                    text,
                });
            }
        }
    }
    out
}

/// Sign for a highway node (stop, give way, crossing) or a level crossing node.
fn highway_node_sign(tags: &HashMap<String, String>, level: SignageLevel) -> Option<TrafficSign> {
    if tags.get("railway").map(String::as_str) == Some("level_crossing") {
        return Some(TrafficSign::LevelCrossing);
    }
    let highway = tags.get("highway")?.as_str();
    let sign = match highway {
        "stop" => TrafficSign::Stop,
        "give_way" => TrafficSign::GiveWay,
        "crossing" if level.full() => {
            let kind = tags.get("crossing").map(String::as_str).unwrap_or("");
            let unmarked = matches!(kind, "unmarked" | "no")
                || tags.get("crossing:markings").map(String::as_str) == Some("no");
            if unmarked || super::traffic_lights::crossing_signalled(tags) {
                return None;
            }
            TrafficSign::Crossing
        }
        _ => return None,
    };
    Some(sign)
}

fn node_sign_key(
    tags: &HashMap<String, String>,
    level: SignageLevel,
    region: SignRegion,
) -> Option<DecalKey> {
    let sign = match highway_node_sign(tags, level)? {
        TrafficSign::Crossing if region == SignRegion::NorthAmerica => {
            TrafficSign::PedestrianWarning
        }
        sign => sign,
    };
    Some(DecalKey::Traffic(sign))
}

/// High-voltage warning for substations and generator compounds.
pub fn power_sign(tags: &HashMap<String, String>) -> Option<DecalKey> {
    match tags.get("power").map(String::as_str) {
        Some("substation") | Some("plant") | Some("generator") | Some("transformer") => {
            Some(DecalKey::Traffic(TrafficSign::HighVoltage))
        }
        _ => None,
    }
}

/// Railway node signage: pictogram plus optional name plate.
pub struct RailSigns {
    pub pictogram: DecalKey,
    pub name: Option<NameSign>,
    pub station_board: bool,
}

pub fn railway_node_signs(tags: &HashMap<String, String>, region: SignRegion) -> Option<RailSigns> {
    let railway = tags.get("railway")?.as_str();
    let is_subway_station = matches!(railway, "station" | "halt")
        && (tags.get("station").map(String::as_str) == Some("subway")
            || tags.get("subway").map(String::as_str) == Some("yes"));
    let (icon, board) = match railway {
        "station" | "halt" if is_subway_station => (region.metro_logo(), false),
        "station" | "halt" => ("train", true),
        "subway_entrance" => (region.metro_logo(), false),
        "tram_stop" => ("tram", false),
        _ => return None,
    };
    let name = if board {
        name_sign(tags, TextStyle::StationBoard, |_| 3)
    } else if railway == "tram_stop" {
        name_sign(tags, TextStyle::StopName, |_| 1)
    } else {
        None
    };
    Some(RailSigns {
        pictogram: DecalKey::Pictogram(icon),
        name,
        station_board: board,
    })
}

/// Bus stop name plate (one tile).
pub fn bus_stop_name(tags: &HashMap<String, String>) -> Option<NameSign> {
    name_sign(tags, TextStyle::StopName, |_| 1)
}

/// Poster keys for an advertising node.
pub fn advertising_keys(tags: &HashMap<String, String>, id: u64) -> Vec<DecalKey> {
    match tags.get("advertising").map(String::as_str) {
        Some("billboard") => vec![DecalKey::Poster((id % 6) as u8)],
        Some("column") => (0..4u64)
            .map(|f| DecalKey::ColumnPoster(((id + f) % 5) as u8))
            .collect(),
        Some("poster_box") => vec![
            DecalKey::ColumnPoster((id % 5) as u8),
            DecalKey::ColumnPoster(((id + 2) % 5) as u8),
        ],
        _ => Vec::new(),
    }
}

/// Information board key: a local map for map/board types, the "i" pictogram otherwise.
pub fn information_key(node: &ProcessedNode) -> Option<DecalKey> {
    if node.tags.get("tourism").map(String::as_str) != Some("information") {
        return None;
    }
    match node.tags.get("information").map(String::as_str) {
        Some("office") | Some("visitor_centre") => None,
        Some("map") | Some("board") | Some("terminal") => Some(DecalKey::LocalMap {
            x: node.x,
            z: node.z,
        }),
        _ => Some(DecalKey::Pictogram("information")),
    }
}

/// Memorial plaque text key.
pub fn plaque_key(tags: &HashMap<String, String>) -> Option<DecalKey> {
    if tags.get("historic").map(String::as_str) != Some("memorial")
        || tags.get("memorial").map(String::as_str) != Some("plaque")
    {
        return None;
    }
    let text = clean_name(tags.get("inscription").or_else(|| tags.get("name"))?)?;
    font::supports(&text).then(|| DecalKey::text(TextStyle::Plaque, text, 1))
}

/// Which pictogram, if any, sits on a piece of street furniture that renders as blocks.
/// A machine with a front of its own (`machine_front`) takes none.
pub fn furniture_pictogram(tags: &HashMap<String, String>) -> Option<DecalKey> {
    if machine_front(tags).is_some() {
        return None;
    }
    let icon = match tags.get("amenity").map(String::as_str) {
        Some("recycling")
            if tags.get("recycling_type").map(String::as_str) == Some("container") =>
        {
            "recycling"
        }
        Some("waste_basket") | Some("waste_disposal") => "recycling",
        _ => return None,
    };
    Some(DecalKey::Pictogram(icon))
}

/// Front of a street machine: an ATM, a ticket machine, a souvenir coin press or a vending
/// machine for drinks or for anything else, each a cabinet two blocks tall, or a dispenser
/// too small for one (dog bags, condoms, gum, stamps, newspapers), a box on a post.
pub fn machine_front(tags: &HashMap<String, String>) -> Option<&'static str> {
    let name = match tags.get("amenity").map(String::as_str)? {
        "atm" => "atm",
        "vending_machine" => {
            // A machine selling several goods lists them; the first is its main one.
            let goods = tags.get("vending").map(String::as_str).unwrap_or("");
            match goods.split(';').next().unwrap_or("").trim() {
                "excrement_bags" => "dog_bags",
                "condoms" | "chewing_gum" | "stamps" | "newspapers" => "dispenser",
                "elongated_coin" => "coin_press",
                "public_transport_tickets" | "parking_tickets" | "admission_tickets" | "fuel" => {
                    "ticket_machine"
                }
                "drinks" | "water" | "coffee" | "milk" | "hot_drinks" | "soft_drinks"
                | "beverages" | "juice" | "beer" | "wine" => "vending_drinks",
                _ => "vending_snacks",
            }
        }
        _ => return None,
    };
    Some(name)
}

fn way_direction_at(nodes: &[ProcessedNode], i: usize) -> Option<(f64, f64)> {
    let prev = if i > 0 { &nodes[i - 1] } else { &nodes[i] };
    let next = if i + 1 < nodes.len() {
        &nodes[i + 1]
    } else {
        &nodes[i]
    };
    let dx = (next.x - prev.x) as f64;
    let dz = (next.z - prev.z) as f64;
    let len = (dx * dx + dz * dz).sqrt();
    (len > 0.0).then_some((dx / len, dz / len))
}

/// Builds the street name index: nodes shared by ways with at least two distinct names.
pub fn build_intersection_index(elements: &[ProcessedElement], scale: f64) -> IntersectionIndex {
    struct Hit<'a> {
        way_id: u64,
        name: &'a str,
        dir: (f64, f64),
        half_width: i32,
    }
    // Named streets, resolved once. Names are borrowed so a long way does not clone its
    // name per node.
    let mut streets: Vec<(&ProcessedWay, String, i32)> = Vec::new();
    for element in elements {
        let ProcessedElement::Way(way) = element else {
            continue;
        };
        let Some(highway) = way.tags.get("highway") else {
            continue;
        };
        if !is_named_street(highway)
            || way.tags.get("area").map(String::as_str) == Some("yes")
            || way.tags.get("tunnel").is_some_and(|t| t != "no")
            || way.tags.get("indoor").map(String::as_str) == Some("yes")
        {
            continue;
        }
        let Some(name) = way.tags.get("name").and_then(|n| clean_name(n)) else {
            continue;
        };
        let half_width = highway_block_range(highway, &way.tags, scale);
        streets.push((way, name, half_width));
    }

    // Most road nodes sit inside one way and can never be a junction of two names, so
    // count first and only collect hits for the shared ones.
    let mut shared: HashMap<u64, u8> = HashMap::new();
    for (way, _, _) in &streets {
        for node in &way.nodes {
            let seen = shared.entry(node.id).or_insert(0);
            *seen = seen.saturating_add(1);
        }
    }
    shared.retain(|_, n| *n >= 2);

    let mut by_node: HashMap<u64, Vec<Hit>> = HashMap::new();
    for (way, name, half_width) in &streets {
        for (i, node) in way.nodes.iter().enumerate() {
            if !shared.contains_key(&node.id) {
                continue;
            }
            let Some(dir) = way_direction_at(&way.nodes, i) else {
                continue;
            };
            by_node.entry(node.id).or_default().push(Hit {
                way_id: way.id,
                name: name.as_str(),
                dir,
                half_width: *half_width,
            });
        }
    }

    let mut index = IntersectionIndex::new();
    for (node_id, hits) in by_node {
        let mut names: Vec<&str> = hits.iter().map(|h| h.name).collect();
        names.sort_unstable();
        names.dedup();
        if names.len() < 2 {
            continue;
        }
        let owner_way = hits.iter().map(|h| h.way_id).min().unwrap_or(0);
        let mut blades: Vec<Blade> = Vec::new();
        for name in names.into_iter().take(3) {
            let mut dir = (0.0, 0.0);
            let mut half_width = 0;
            for h in hits.iter().filter(|h| h.name == name) {
                // Directions of a street through the node point both ways; align them.
                let d = if h.dir.0 * dir.0 + h.dir.1 * dir.1 < 0.0 {
                    (-h.dir.0, -h.dir.1)
                } else {
                    h.dir
                };
                dir = (dir.0 + d.0, dir.1 + d.1);
                half_width = half_width.max(h.half_width);
            }
            let len = (dir.0 * dir.0 + dir.1 * dir.1).sqrt();
            let dir = if len > 0.0 {
                (dir.0 / len, dir.1 / len)
            } else {
                (1.0, 0.0)
            };
            blades.push(Blade {
                name: name.to_string(),
                dir,
                half_width,
            });
        }
        index.insert(node_id, IntersectionPost { owner_way, blades });
    }
    index
}

/// Which way a stop, give-way or crossing sign is read from.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NodeSignHeading {
    /// Unit direction of the traffic the sign is for.
    pub dir: (f64, f64),
    /// Crossing signs face both ways along the road.
    pub both_ways: bool,
    /// The road's half-width, kerb to kerb, its parking rows included.
    pub kerb: i32,
}

/// Driveways and parking aisles join a street without making a junction its signs are for.
fn is_minor_service(way: &ProcessedWay) -> bool {
    matches!(
        way.tags.get("service").map(String::as_str),
        Some("driveway" | "parking_aisle" | "drive-through")
    )
}

/// The roads the carriageway mask is built from, with their junctions and way ends.
struct RoadNet<'a> {
    roads: Vec<&'a ProcessedWay>,
    /// Node id -> road ends meeting there (one per way ending, two per way running
    /// through), counting all roads and leaving out minor service roads.
    ends: HashMap<u64, (u8, u8)>,
    /// Node id -> roads that start or end there.
    tips: HashMap<u64, Vec<usize>>,
}

/// A walk gives up after this many blocks without finding a junction.
const MAX_JUNCTION_WALK: f64 = 400.0;

impl<'a> RoadNet<'a> {
    fn new(elements: &'a [ProcessedElement]) -> Self {
        let roads: Vec<&ProcessedWay> = elements
            .iter()
            .filter_map(|e| match e {
                ProcessedElement::Way(w)
                    if w.nodes.len() >= 2
                        && surface_highway_type(w).is_some_and(is_carriageway) =>
                {
                    Some(w)
                }
                _ => None,
            })
            .collect();
        let mut ends: HashMap<u64, (u8, u8)> = HashMap::new();
        let mut tips: HashMap<u64, Vec<usize>> = HashMap::new();
        for (r, way) in roads.iter().enumerate() {
            let last = way.nodes.len() - 1;
            let minor = is_minor_service(way);
            for (i, n) in way.nodes.iter().enumerate() {
                let tip = i == 0 || i == last;
                let add = if tip { 1 } else { 2 };
                let e = ends.entry(n.id).or_default();
                e.0 = e.0.saturating_add(add);
                if !minor {
                    e.1 = e.1.saturating_add(add);
                }
                if tip {
                    tips.entry(n.id).or_default().push(r);
                }
            }
        }
        Self { roads, ends, tips }
    }

    /// A junction for traffic on a road. On a minor service road the street it joins counts.
    fn is_junction(&self, id: u64, minor: bool) -> bool {
        let (all, major) = self.ends.get(&id).copied().unwrap_or_default();
        (if minor { all } else { major }) >= 3
    }

    /// Distance from node `i` of road `r` to the nearest junction, walking forward or back in
    /// way order and on into the next way where a road is only split in two.
    fn distance_to_junction(&self, r: usize, i: usize, forward: bool) -> Option<f64> {
        let minor = is_minor_service(self.roads[r]);
        let (mut r, mut j, mut forward) = (r, i, forward);
        let mut d = 0.0;
        for _ in 0..8 {
            let nodes = &self.roads[r].nodes;
            loop {
                let next = if forward { j + 1 } else { j.wrapping_sub(1) };
                if next >= nodes.len() {
                    break;
                }
                d += ((nodes[next].x - nodes[j].x) as f64)
                    .hypot((nodes[next].z - nodes[j].z) as f64);
                j = next;
                if self.is_junction(nodes[j].id, minor) {
                    return Some(d);
                }
            }
            if d > MAX_JUNCTION_WALK {
                return None;
            }
            // At the way's end: carry on into the one road that continues it.
            let tip = nodes[j].id;
            let mut onward = self
                .tips
                .get(&tip)?
                .iter()
                .copied()
                .filter(|&o| o != r && (minor || !is_minor_service(self.roads[o])));
            let o = onward.next()?;
            if onward.next().is_some() {
                return None;
            }
            let next_nodes = &self.roads[o].nodes;
            r = o;
            (j, forward) = if next_nodes[0].id == tip {
                (0, true)
            } else {
                (next_nodes.len() - 1, false)
            };
        }
        None
    }
}

/// Each level crossing node, where it is and the headings of the tracks over it.
pub fn build_crossing_rails(elements: &[ProcessedElement]) -> HashMap<u64, CrossingRails> {
    let mut out: HashMap<u64, CrossingRails> = HashMap::new();
    for element in elements {
        let ProcessedElement::Way(way) = element else {
            continue;
        };
        if !way.tags.contains_key("railway") {
            continue;
        }
        for (i, node) in way.nodes.iter().enumerate() {
            if node.tags.get("railway").map(String::as_str) == Some("level_crossing") {
                if let Some(dir) = way_direction_at(&way.nodes, i) {
                    let rails = out.entry(node.id).or_insert(((node.x, node.z), Vec::new()));
                    rails.1.push(dir);
                }
            }
        }
    }
    out
}

/// Heading for every stop, give-way and crossing node on a road. Stop and give-way signs are
/// for the traffic `direction` names, else the traffic a one-way road carries, else the
/// traffic driving to the nearest junction along the road. A node that is itself a junction
/// gets no heading.
pub fn build_node_headings(
    elements: &[ProcessedElement],
    level: SignageLevel,
    scale: f64,
) -> HashMap<u64, NodeSignHeading> {
    // Node id -> (one direction only, `direction=forward`).
    let mut signs: HashMap<u64, (bool, Option<bool>)> = HashMap::new();
    for element in elements {
        let ProcessedElement::Node(node) = element else {
            continue;
        };
        let Some(key) = highway_node_sign(&node.tags, level) else {
            continue;
        };
        let one_way = matches!(key, TrafficSign::Stop | TrafficSign::GiveWay);
        let forward = match node.tags.get("direction").map(String::as_str) {
            Some("forward") => Some(true),
            Some("backward") => Some(false),
            _ => None,
        };
        signs.insert(node.id, (one_way, forward));
    }
    let mut out = HashMap::new();
    if signs.is_empty() {
        return out;
    }
    let net = RoadNet::new(elements);
    for (r, way) in net.roads.iter().enumerate() {
        let minor = is_minor_service(way);
        // Traffic flow of a one-way road, in way order.
        let flow = match way.tags.get("oneway").map(String::as_str) {
            Some("yes" | "true" | "1") => Some(true),
            Some("-1") => Some(false),
            _ if way.tags.get("junction").map(String::as_str) == Some("roundabout") => Some(true),
            _ => None,
        };
        for (i, node) in way.nodes.iter().enumerate() {
            let Some(&(one_way, forward)) = signs.get(&node.id) else {
                continue;
            };
            if out.contains_key(&node.id) || net.is_junction(node.id, minor) {
                continue;
            }
            let Some(dir) = way_direction_at(&way.nodes, i) else {
                continue;
            };
            let ahead = if !one_way {
                true
            } else if let Some(f) = forward.or(flow) {
                f
            } else {
                match (
                    net.distance_to_junction(r, i, true),
                    net.distance_to_junction(r, i, false),
                ) {
                    (Some(a), Some(b)) => a <= b,
                    (Some(_), None) => true,
                    (None, Some(_)) => false,
                    (None, None) => continue,
                }
            };
            let dir = if ahead { dir } else { (-dir.0, -dir.1) };
            out.insert(
                node.id,
                NodeSignHeading {
                    dir,
                    both_ways: !one_way,
                    kerb: highway_block_range(&way.tags["highway"], &way.tags, scale),
                },
            );
        }
    }
    out
}

/// Every decal key an element may place; the pre-pass unions these into the registry.
fn keys_for_element(
    element: &ProcessedElement,
    level: SignageLevel,
    region: SignRegion,
    keys: &mut BTreeSet<DecalKey>,
) {
    let tags = element.tags();
    match element {
        ProcessedElement::Node(node) => {
            if let Some(k) = furniture_pictogram(tags) {
                keys.insert(k);
            }
            if let Some(name) = machine_front(tags) {
                keys.insert(DecalKey::Machine(name));
            }
            if let Some(NameSign::Decal(k)) = poi_name_sign(tags, level) {
                keys.insert(k);
            }
            if let Some(k) = node_sign_key(tags, level, region) {
                keys.insert(k);
            }
            if tags.get("highway").map(String::as_str) == Some("bus_stop") {
                keys.insert(DecalKey::Pictogram("bus_stop"));
                if let Some(NameSign::Decal(k)) = bus_stop_name(tags) {
                    keys.insert(k);
                }
            }
            if let Some(rail) = railway_node_signs(tags, region) {
                keys.insert(rail.pictogram);
                if let Some(NameSign::Decal(k)) = rail.name {
                    keys.insert(k);
                }
            }
            keys.extend(advertising_keys(tags, node.id));
            if let Some(k) = information_key(node) {
                keys.insert(k);
            }
            if let Some(k) = plaque_key(tags) {
                keys.insert(k);
            }
        }
        ProcessedElement::Way(way) => {
            if tags.contains_key("building") && !is_underground_building(tags) {
                if let Some(NameSign::Decal(k)) = poi_name_sign(tags, level) {
                    keys.insert(k);
                }
                if let Some(k) = house_number_key(tags, level) {
                    keys.insert(k);
                }
            }
            if tags.contains_key("highway") {
                let ws = highway_way_signs(tags, region);
                keys.extend(ws.speed);
                keys.extend(ws.shield);
                keys.extend(ws.no_entry);
                keys.extend(ws.cycleway);
            }
            if tags.get("amenity").map(String::as_str) == Some("parking") && way.nodes.len() > 2 {
                keys.insert(DecalKey::Pictogram("parking"));
            }
            if way.nodes.len() > 2 {
                keys.extend(power_sign(tags));
            }
        }
        ProcessedElement::Relation(_) => {}
    }
    // Only a surface platform standing clear of the ground shows its board.
    if !matches!(element, ProcessedElement::Node(_))
        && crate::element_processing::stations::is_rail_platform(tags)
        && !crate::element_processing::stations::tagged_underground(tags)
        && !crate::element_processing::stations::is_low(tags)
    {
        if let Some(NameSign::Decal(k)) = platform_name_sign(tags.get("name")) {
            keys.insert(k);
        }
    }
}

fn platform_name_sign(name: Option<&String>) -> Option<NameSign> {
    let mut tags = HashMap::new();
    tags.insert("name".to_string(), name?.clone());
    name_sign(&tags, TextStyle::StationBoard, |_| 3)
}

/// A platform's name board, on the face of the block at (x, y, z) facing `facing`.
pub(crate) fn place_platform_name(
    editor: &mut WorldEditor,
    x: i32,
    y: i32,
    z: i32,
    facing: i8,
    name: &str,
) -> bool {
    let Some(sign) = platform_name_sign(Some(&name.to_string())) else {
        return false;
    };
    if let NameSign::Decal(key) = &sign {
        if editor.signage().is_none_or(|ctx| !ctx.has(key)) {
            return false;
        }
    }
    place_name_sign(editor, x, y, z, facing, &sign)
}

/// Tile budget for one world. Each tile is two map files on disk, so a whole city's worth
/// of shop names would bury the save directory.
const MAX_DECAL_TILES: u32 = 30_000;
/// Motorway and town signs' shares on top of that, so a large map does not double it.
const MAX_GUIDE_TILES: u32 = 4_000;
const MAX_TOWN_TILES: u32 = 4_000;

/// Drops building signage, the bulk of the keys and the least missed, until the registry
/// fits the budget. Infrastructure signage is kept.
fn drop_keys_over_budget(keys: &mut BTreeSet<DecalKey>) {
    let tiles = |k: &DecalKey| {
        let (c, r) = k.dims();
        c * r
    };
    let total: u32 = keys.iter().map(tiles).sum();
    if total <= MAX_DECAL_TILES {
        return;
    }
    let is_building = |k: &DecalKey| {
        matches!(
            k,
            DecalKey::Text {
                style: TextStyle::Fascia | TextStyle::HouseNumber,
                ..
            }
        )
    };
    let dropped = keys.iter().filter(|k| is_building(k)).count();
    keys.retain(|k| !is_building(k));
    let left: u32 = keys.iter().map(tiles).sum();
    eprintln!(
        "Note: signage capped at {MAX_DECAL_TILES} map tiles ({total} needed); \
         dropped {dropped} building name plates, {left} tiles remain."
    );
}

/// Pre-pass: collects every decal the world will need and assigns map ids.
pub fn build_context(
    elements: &[ProcessedElement],
    args: &Args,
    llbbox: LLBBox,
    first_map_id: i32,
    piste_region: SignRegion,
    guide_style: crate::element_processing::guide_signs::Style,
    bounds: &crate::coordinate_system::cartesian::XZBBox,
) -> Result<SignageContext, String> {
    let level = args.signage;
    let lat = (llbbox.min().lat() + llbbox.max().lat()) / 2.0;
    let lon = (llbbox.min().lng() + llbbox.max().lng()) / 2.0;
    // Use the same country as the gantries and driving side. The coarse
    // rectangles alone put Alaska in Canada and parts of Mexico in the US.
    let region = match guide_style.country() {
        Some("US" | "PR") => SignRegion::NorthAmerica,
        Some("CA") => SignRegion::Canada,
        Some("GB" | "IE") => SignRegion::UkIreland,
        Some("AU" | "NZ") => SignRegion::Oceania,
        Some("JP") => SignRegion::Japan,
        Some("DE" | "AT" | "CH") => SignRegion::Germanic,
        Some(_) => SignRegion::Europe,
        None => SignRegion::detect(lat, lon),
    };
    let intersections = build_intersection_index(elements, args.scale);
    let node_headings = build_node_headings(elements, level, args.scale);
    let crossing_rails = build_crossing_rails(elements);

    let mut keys: BTreeSet<DecalKey> = BTreeSet::new();
    for element in elements {
        keys_for_element(element, level, region, &mut keys);
        // Ski runs read the region the run index does, so their boards match its keys.
        keys.extend(crate::element_processing::pistes::decal_keys(
            element,
            piste_region,
            args.winter,
        ));
    }
    drop_keys_over_budget(&mut keys);
    // Infrastructure, so added past the budget's cut like the street blades.
    let mut guide = crate::element_processing::guide_signs::plan(
        elements,
        guide_style,
        args.scale,
        args.bedrock,
    );
    guide.trim(MAX_GUIDE_TILES);
    keys.extend(guide.keys());
    let mut town =
        crate::element_processing::town_signs::plan(elements, guide_style, args.scale, bounds);
    town.trim(MAX_TOWN_TILES);
    keys.extend(town.keys());
    for post in intersections.values() {
        for blade in &post.blades {
            if !font::supports(&blade.name) {
                continue; // native wall sign
            }
            keys.insert(DecalKey::text(
                TextStyle::StreetName(region),
                &blade.name,
                1,
            ));
        }
    }

    Ok(SignageContext {
        registry: DecalRegistry::from_keys_starting_at(keys, first_map_id)?,
        level,
        region,
        drives_on_left: guide_style.drives_on_left(),
        intersections,
        node_headings,
        crossing_rails,
        guide,
        town,
        scale: args.scale,
        report: Mutex::new(PlacementReport::new()),
    })
}

// Placement helpers.

/// Item-frame facing for a unit direction (the sign face points along `d`).
fn facing_for_dir(dx: f64, dz: f64) -> i8 {
    if dx.abs() >= dz.abs() {
        if dx >= 0.0 {
            5
        } else {
            4
        }
    } else if dz >= 0.0 {
        3
    } else {
        2
    }
}

/// Opposite wall-facing.
pub(crate) fn opposite(facing: i8) -> i8 {
    match facing {
        2 => 3,
        3 => 2,
        4 => 5,
        5 => 4,
        f => f,
    }
}

/// Height of the shaft below each sign, in blocks.
const POST_SHAFT: i32 = 2;

/// One-sided signs can sit on a thin, opaque plate. An open trapdoor sits
/// on the edge opposite its facing, flush with the fixed map frame. The
/// metal post extends to that same edge all the way to the ground.
fn road_sign_post(
    editor: &mut WorldEditor,
    x: i32,
    base: i32,
    z: i32,
    facings: &[i8],
    key: &DecalKey,
) -> Option<i32> {
    use super::buildings::cached_prop_block;
    let y = base + POST_SHAFT + 1;
    if !facings
        .iter()
        .all(|&f| editor.decal_panel_fits(x, y, z, f, key))
    {
        return None;
    }
    // Bedrock frames are real blocks without Java's Fixed flag. Use a
    // full support rather than depending on an open trapdoor staying put.
    if editor.format() == WorldFormat::BedrockMcWorld {
        return traffic_sign_post(editor, x, base, z);
    }
    let &[facing] = facings else {
        return traffic_sign_post(editor, x, base, z);
    };
    // Keep a solid backing at rail crossings and next to structures or
    // potential redstone power. The space below is reserved for the post.
    let adjacent = [(0, 1, 0), (1, 0, 0), (-1, 0, 0), (0, 0, 1), (0, 0, -1)];
    if matches!(key, DecalKey::Traffic(TrafficSign::LevelCrossing))
        || adjacent.iter().any(|&(dx, dy, dz)| {
            editor
                .get_block_absolute(x + dx, y + dy, z + dz)
                .is_some_and(|b| b != AIR)
        })
    {
        return traffic_sign_post(editor, x, base, z);
    }
    if !free_for_post(editor, x, base, z, POST_SHAFT + 1) {
        return None;
    }
    let (front, back) = match facing {
        2 => ("north", "south"),
        3 => ("south", "north"),
        4 => ("west", "east"),
        5 => ("east", "west"),
        _ => return None,
    };
    for dy in 1..=POST_SHAFT {
        editor.set_block_with_properties_absolute(
            cached_prop_block(IRON_BARS, &[(front, "true")]),
            x,
            base + dy,
            z,
            None,
            None,
        );
    }
    editor
        .try_set_block_with_properties_absolute(
            cached_prop_block(
                PALE_OAK_TRAPDOOR,
                &[("facing", back), ("open", "true"), ("half", "bottom")],
            ),
            x,
            y,
            z,
            None,
            None,
        )
        .then_some(y)
}

/// A post read on several sides needs a backing that reaches all those faces.
fn traffic_sign_post(editor: &mut WorldEditor, x: i32, base: i32, z: i32) -> Option<i32> {
    if !free_for_post(editor, x, base, z, POST_SHAFT + 1) {
        return None;
    }
    for dy in 1..=POST_SHAFT {
        editor.set_block_absolute(IRON_BARS, x, base + dy, z, None, None);
    }
    let head = base + POST_SHAFT + 1;
    editor.set_block_absolute(LIGHT_GRAY_CONCRETE, x, head, z, None, None);
    editor
        .get_block_absolute(x, head, z)
        .is_some_and(|b| b != AIR)
        .then_some(head)
}

/// A narrow shaft plus one row per blade, slab on top. Returns the lowest blade row.
fn street_name_post(
    editor: &mut WorldEditor,
    x: i32,
    base: i32,
    z: i32,
    levels: i32,
    full_top: bool,
) -> Option<i32> {
    let levels = levels.max(1);
    if !free_for_post(editor, x, base, z, POST_SHAFT + levels) {
        return None;
    }
    for dy in 1..=POST_SHAFT {
        editor.set_block_absolute(IRON_BARS, x, base + dy, z, None, None);
    }
    let first = base + POST_SHAFT + 1;
    for level in 0..levels {
        // Blade art fills the lower half, so a slab below another row would show a gap.
        let block = if level == levels - 1 && !full_top {
            POLISHED_ANDESITE_SLAB
        } else {
            POLISHED_ANDESITE
        };
        editor.set_block_absolute(block, x, first + level, z, None, None);
    }
    editor
        .get_block_absolute(x, first, z)
        .is_some_and(|b| b != AIR)
        .then_some(first)
}

/// Glass and other see-through wall blocks, which make a poor backing for a sign plate.
fn is_see_through(block: Block) -> bool {
    let name = block.name();
    name.contains("glass") || name.contains("bars") || name.contains("scaffolding")
}

/// Empty cells with no frame in them. A frame is an entity, so the cell reads as empty.
fn free_for_post(editor: &WorldEditor, x: i32, base: i32, z: i32, height: i32) -> bool {
    if !editor.in_bounds(x, z) || base + height > crate::world_editor::world_max_y() {
        return false;
    }
    (1..=height).all(|dy| {
        !editor.cell_has_frame(x, base + dy, z)
            && !super::doors::obstructs_door(editor, x, base + dy, z)
            && editor
                .get_block_absolute(x, base + dy, z)
                .is_none_or(|b| b == AIR)
    })
}

/// Puts a name on a wall as decal or vanilla sign. (bx, y, bz) is the centre host block.
fn place_name_sign(
    editor: &mut WorldEditor,
    bx: i32,
    y: i32,
    bz: i32,
    facing: i8,
    name: &NameSign,
) -> bool {
    match name {
        NameSign::Decal(key) => place_wall_panel(editor, bx, y, bz, facing, key),
        NameSign::Vanilla(text) => {
            let lines = split_lines(text, 15, 4);
            let refs: Vec<&str> = lines.iter().map(String::as_str).collect();
            editor.place_wall_sign(bx, y, bz, facing, &refs)
        }
    }
}

/// One-row panel on a facade. All columns share one depth, and a stepped wall gets its
/// gaps backed with its own block so the plate stays flat.
fn place_wall_panel(
    editor: &mut WorldEditor,
    bx: i32,
    y: i32,
    bz: i32,
    facing: i8,
    key: &DecalKey,
) -> bool {
    let Some(entry) = editor.signage().and_then(|s| s.registry.get(key)) else {
        return false;
    };
    let cols = entry.cols as i32;
    let (rx, rz) = right_dir(facing);
    // Offset from a host block to the cell its frame occupies.
    let (fx, fz) = match facing {
        2 => (0, -1),
        3 => (0, 1),
        4 => (-1, 0),
        _ => (1, 0),
    };
    let (lx, lz) = WorldEditor::panel_left_anchor(bx, bz, facing, cols);
    let host_at = |c: i32, depth: i32| {
        let (cx, cz) = (lx + rx * c, lz + rz * c);
        (cx - fx * depth, cz - fz * depth)
    };

    // One depth for the whole plate, else a diagonal wall staggers the tiles. Nearest
    // first, and a farther depth must win by more than one column to be taken.
    let mut best: Option<(i32, i32)> = None;
    for depth in [0, -1, 1, -2, 2] {
        // A second business can share a wall with the first. Check the
        // entire row, including the frame cells, before filling any gaps.
        let (left_x, left_z) = host_at(0, depth);
        if !editor.decal_panel_fits(left_x, y, left_z, facing, key) {
            continue;
        }
        let mut solid = 0;
        let mut blocked = false;
        for c in 0..cols {
            let (hx, hz) = host_at(c, depth);
            if editor.cell_has_frame(hx, y, hz) {
                blocked = true;
                break;
            }
            if !editor.cell_open_at(hx, y, hz) {
                solid += 1;
            }
        }
        if blocked {
            continue;
        }
        if solid == cols {
            best = Some((depth, solid));
            break;
        }
        if best.is_none_or(|(_, s)| solid > s + 1) {
            best = Some((depth, solid));
        }
    }
    let Some((depth, solid)) = best else {
        return false;
    };
    // Back the holes a stepped wall leaves, but only if most of the row is real wall.
    if solid * 2 < cols {
        return false;
    }
    if solid < cols {
        // Opaque only, or the plate ends up backed by a window.
        let Some(filler) = (0..cols).find_map(|c| {
            let (hx, hz) = host_at(c, depth);
            editor
                .get_block_absolute(hx, y, hz)
                .filter(|b| *b != AIR && !is_see_through(*b))
        }) else {
            return false;
        };
        // Holes must touch wall along the row. Checking underneath instead would reject
        // diagonal walls, which are notched at every height.
        let attached = (0..cols).all(|c| {
            let (hx, hz) = host_at(c, depth);
            if !editor.cell_open_at(hx, y, hz) {
                return true;
            }
            [c - 1, c + 1].into_iter().any(|n| {
                (0..cols).contains(&n) && {
                    let (nx, nz) = host_at(n, depth);
                    !editor.cell_open_at(nx, y, nz)
                }
            })
        });
        if !attached {
            return false;
        }
        for c in 0..cols {
            let (hx, hz) = host_at(c, depth);
            editor.set_block_absolute(filler, hx, y, hz, None, None);
        }
    }

    let (left_x, left_z) = host_at(0, depth);
    editor.place_decal_panel(left_x, y, left_z, facing, key, false, true)
}

/// Splits text into at most `max_lines` lines of about `max_len` characters at spaces.
fn split_lines(text: &str, max_len: usize, max_lines: usize) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    let mut cur = String::new();
    for word in text.split_whitespace() {
        if !cur.is_empty() && cur.chars().count() + 1 + word.chars().count() > max_len {
            lines.push(std::mem::take(&mut cur));
            if lines.len() == max_lines {
                return lines;
            }
        }
        if !cur.is_empty() {
            cur.push(' ');
        }
        cur.push_str(word);
        while cur.chars().count() > max_len {
            let head: String = cur.chars().take(max_len).collect();
            cur = cur.chars().skip(max_len).collect();
            lines.push(head);
            if lines.len() == max_lines {
                return lines;
            }
        }
    }
    if !cur.is_empty() && lines.len() < max_lines {
        lines.push(cur);
    }
    lines
}

/// A shop on a building or a POI inside it. Tile workers find the wall,
/// but the wall and its neighbours can receive signs from different tiles.
pub(crate) struct ShopSign {
    x: i32,
    y: i32,
    z: i32,
    facing: i8,
    name: NameSign,
}

impl ShopSign {
    /// A fascia is at most four columns wide. Its furthest candidate
    /// face is two blocks out from the wall plus one for the frame.
    pub(crate) fn near_tile_edge(&self, editor: &WorldEditor) -> bool {
        let reach = crate::tile::TILE_EDITOR_HALO + 3;
        !editor.owns(self.x - reach, self.z - reach) || !editor.owns(self.x + reach, self.z + reach)
    }

    pub(crate) fn place(self, editor: &mut WorldEditor) {
        let Self {
            x,
            y,
            z,
            facing,
            name,
        } = self;
        // Try the row above if another sign already occupies this one.
        for row in [y, y + 1] {
            if place_name_sign(editor, x, row, z, facing, &name) {
                if let Some(ctx) = editor.signage() {
                    ctx.note("shop name plates", x, row, z);
                }
                break;
            }
        }
    }
}

/// Viewer's right for a wall facing.
fn right_dir(facing: i8) -> (i32, i32) {
    match facing {
        2 => (-1, 0),
        3 => (1, 0),
        4 => (0, 1),
        5 => (0, -1),
        _ => (1, 0),
    }
}

/// Facade signs and house number for a building way. Runs after the walls are built.
pub fn generate_building_signage(
    editor: &mut WorldEditor,
    way: &ProcessedWay,
    anchor: Option<FacadeAnchor>,
) {
    let Some(ctx) = editor.signage() else {
        return;
    };
    // No anchor means it did not render as a walled building with a street front.
    let Some(anchor) = anchor else {
        return;
    };
    if way.tags.contains_key("building:part") {
        return;
    }
    let name = poi_name_sign(&way.tags, ctx.level).filter(|n| n.key().is_none_or(|k| ctx.has(k)));
    let number = house_number_key(&way.tags, ctx.level).filter(|k| ctx.has(k));
    if name.is_none() && number.is_none() {
        return;
    }
    // Ways are processed by every tile they overlap; only the anchor's owner places.
    if !editor.owns(anchor.x, anchor.z) {
        return;
    }
    let facing = WorldEditor::facing_for_normal(anchor.normal.0, anchor.normal.1);
    let (rx, rz) = right_dir(facing);

    if let Some(name) = name {
        editor.place_shop_sign(ShopSign {
            x: anchor.x,
            y: anchor.fascia_y,
            z: anchor.z,
            facing,
            name,
        });
    }
    if let Some(key) = &number {
        // Beside the door at door height, never on it; the plate is one tile wide.
        let (hx, hz) = match anchor.door {
            Some((dx, dz)) => (dx + rx, dz + rz),
            None => (anchor.x - rx * 2, anchor.z - rz * 2),
        };
        for (x, z) in [(hx, hz), (hx - rx * 2, hz - rz * 2)] {
            if editor.place_decal_panel(x, anchor.number_y, z, facing, key, false, true) {
                ctx.note("house numbers", x, anchor.number_y, z);
                break;
            }
        }
    }
}

/// Walks out from a POI node to the first exterior wall, returning its host and facing.
fn nearest_wall_from_inside(
    editor: &WorldEditor,
    x: i32,
    z: i32,
    sign_y: i32,
    footprints: &BuildingFootprintBitmap,
    road_mask: &RoadMaskBitmap,
) -> Option<(i32, i32, i8)> {
    let mut best: Option<(i32, (i32, i32, i8))> = None;
    for (dx, dz) in [(0, -1), (0, 1), (-1, 0), (1, 0)] {
        let mut left_footprint = false;
        for k in 1..=24 {
            let (cx, cz) = (x + dx * k, z + dz * k);
            if !left_footprint {
                if !footprints.contains(cx, cz) {
                    left_footprint = true;
                } else {
                    continue;
                }
            }
            // First open cell outside: the sign hangs here, on the block just inside.
            if editor.cell_open_at(cx, sign_y, cz) {
                let (hx, hz) = (cx - dx, cz - dz);
                if editor.cell_open_at(hx, sign_y, hz) {
                    break; // No wall to hang on along this axis.
                }
                let mut score = k;
                if !(1..=8).any(|j| road_mask.contains(cx + dx * j, cz + dz * j)) {
                    score += 6;
                }
                let facing = WorldEditor::facing_for_normal(dx, dz);
                if best.as_ref().is_none_or(|(s, _)| score < *s) {
                    best = Some((score, (hx, hz, facing)));
                }
                break;
            }
        }
    }
    best.map(|(_, hit)| hit)
}

/// Node dispatcher: POI facade signs, stop/give-way posts and railway signage.
pub fn generate_node_signage(
    editor: &mut WorldEditor,
    node: &ProcessedNode,
    footprints: &BuildingFootprintBitmap,
    road_mask: &RoadMaskBitmap,
) {
    // Nodes normally land in one tile, but some kinds are assigned to every tile they
    // reach, and a sign must not be placed twice.
    if !editor.signage_enabled() || !editor.owns(node.x, node.z) {
        return;
    }
    let tags = &node.tags;
    if tags.contains_key("shop")
        || tags.contains_key("amenity")
        || tags.contains_key("office")
        || tags.contains_key("tourism")
        || tags.contains_key("leisure")
        || tags.contains_key("healthcare")
        || tags.contains_key("craft")
    {
        generate_poi_signage(editor, node, footprints, road_mask);
    }
    if tags.contains_key("highway")
        || tags.get("railway").map(String::as_str) == Some("level_crossing")
    {
        generate_highway_node_signage(editor, node, footprints, road_mask);
    }
    if tags.contains_key("railway") {
        generate_railway_node_signage(editor, node, road_mask);
    }
}

/// High-voltage warning post at the first outline node of a substation or plant.
pub fn generate_power_signage(
    editor: &mut WorldEditor,
    way: &ProcessedWay,
    road_mask: &RoadMaskBitmap,
) {
    let Some(ctx) = editor.signage() else {
        return;
    };
    let Some(key) = power_sign(&way.tags).filter(|k| ctx.has(k)) else {
        return;
    };
    let Some(node) = way.nodes.first() else {
        return;
    };
    let (x, z) = (node.x, node.z);
    if editor.on_carriageway(x, z) || !editor.owns(x, z) {
        return;
    }
    let ground = editor.get_absolute_y(x, 0, z);
    let Some(head) = traffic_sign_post(editor, x, ground, z) else {
        return;
    };
    let facing = match get_nearest_road_block(x, z, 12, road_mask) {
        Some((rx, rz)) => facing_for_dir((rx - x) as f64, (rz - z) as f64),
        None => 3,
    };
    if editor.place_decal(x, head, z, facing, &key) {
        ctx.note("high-voltage signs", x, head, z);
    }
    editor.place_decal(x, head, z, opposite(facing), &key);
}

/// Name plate for a POI node that sits inside a building: hung on the nearest exterior wall.
pub fn generate_poi_signage(
    editor: &mut WorldEditor,
    node: &ProcessedNode,
    footprints: &BuildingFootprintBitmap,
    road_mask: &RoadMaskBitmap,
) {
    let Some(ctx) = editor.signage() else {
        return;
    };
    let Some(name) =
        poi_name_sign(&node.tags, ctx.level).filter(|n| n.key().is_none_or(|k| ctx.has(k)))
    else {
        return;
    };
    let (x, z) = (node.x, node.z);
    if !footprints.contains(x, z) {
        return;
    }
    let ground = editor.get_absolute_y(x, 0, z);
    if let Some((hx, hz, facing)) =
        nearest_wall_from_inside(editor, x, z, ground + 3, footprints, road_mask)
    {
        // Terrain at the wall, not at the node, so a sloped site does not skew the row.
        let row = editor.get_absolute_y(hx, 0, hz) + 3;
        editor.place_shop_sign(ShopSign {
            x: hx,
            y: row,
            z: hz,
            facing,
            name,
        });
    }
}

/// Parking lot: a "P" post at the first outline node, off the road.
pub fn generate_parking_signage(
    editor: &mut WorldEditor,
    way: &ProcessedWay,
    footprints: &BuildingFootprintBitmap,
    road_mask: &RoadMaskBitmap,
) {
    let Some(ctx) = editor.signage() else {
        return;
    };
    let key = DecalKey::Pictogram("parking");
    if !ctx.has(&key) || way.nodes.len() < 3 {
        return;
    }
    let Some(node) = way.nodes.first() else {
        return;
    };
    let (x, z) = (node.x, node.z);
    if editor.on_carriageway(x, z) || !editor.owns(x, z) {
        return;
    }
    // A row along the street is paved with it; its post stands at the nearest cell off it.
    let (x, z) = if road_mask.contains(x, z) {
        nearest_post_off_road(editor, footprints, road_mask, x, z, 6).unwrap_or((x, z))
    } else {
        (x, z)
    };
    let ground = editor.get_absolute_y(x, 0, z);
    let Some(head) = traffic_sign_post(editor, x, ground, z) else {
        return;
    };
    let facing = match get_nearest_road_block(x, z, 10, road_mask) {
        Some((rx, rz)) => facing_for_dir((rx - x) as f64, (rz - z) as f64),
        None => 3,
    };
    if editor.place_decal(x, head, z, facing, &key) {
        ctx.note("parking signs", x, head, z);
    }
    editor.place_decal(x, head, z, opposite(facing), &key);
}

/// Speed limit signs, route shields and street name posts along a highway way.
pub fn generate_highway_way_signage(
    editor: &mut WorldEditor,
    way: &ProcessedWay,
    footprints: &BuildingFootprintBitmap,
    road_mask: &RoadMaskBitmap,
) {
    let Some(ctx) = editor.signage() else {
        return;
    };
    let highway = way.tags.get("highway").map(String::as_str).unwrap_or("");
    if way.nodes.len() < 2 || way.tags.get("area").map(String::as_str) == Some("yes") {
        return;
    }
    // Posts stand on the terrain, so elevated decks and tunnels get nothing.
    if way.tags.get("bridge").is_some_and(|b| b != "no")
        || way.tags.get("tunnel").is_some_and(|t| t != "no")
        || way
            .tags
            .get("layer")
            .and_then(|l| l.parse::<i32>().ok())
            .is_some_and(|l| l != 0)
    {
        return;
    }
    let half_width = highway_block_range(highway, &way.tags, ctx.scale);

    // Street name posts at intersections this way owns.
    for (i, node) in way.nodes.iter().enumerate() {
        let Some(post) = ctx.intersections.get(&node.id) else {
            continue;
        };
        if post.owner_way != way.id || !editor.owns(node.x, node.z) {
            continue;
        }
        let Some(dir) = way_direction_at(&way.nodes, i) else {
            continue;
        };
        place_street_name_post(editor, &ctx, node, dir, post, footprints);
    }

    let signs = highway_way_signs(&way.tags, ctx.region);
    if signs.speed.is_none()
        && signs.shield.is_none()
        && signs.no_entry.is_none()
        && signs.cycleway.is_none()
    {
        return;
    }
    let cells: Vec<(i32, i32)> = way
        .nodes
        .windows(2)
        .flat_map(|w| {
            bresenham_line(w[0].x, 0, w[0].z, w[1].x, 0, w[1].z)
                .into_iter()
                .map(|(x, _, z)| (x, z))
        })
        .collect();
    let len = cells.len();
    let oneway = way
        .tags
        .get("oneway")
        .is_some_and(|v| v == "yes" || v == "-1");
    let reversed = way.tags.get("oneway").is_some_and(|v| v == "-1");
    if len < 24 {
        return;
    }
    if let Some(key) = signs.cycleway.as_ref().filter(|k| ctx.has(k)) {
        place_roadside_sign(
            editor,
            &ctx,
            "cycleway signs",
            &cells,
            6,
            half_width,
            key,
            false,
            footprints,
            road_mask,
        );
        return;
    }
    // One in from the start, and one at the far end for the other direction.
    if let Some(key) = signs.speed.as_ref().filter(|k| ctx.has(k)) {
        place_roadside_sign(
            editor,
            &ctx,
            "speed limits",
            &cells,
            8,
            half_width,
            key,
            reversed,
            footprints,
            road_mask,
        );
        if !oneway && len >= 60 {
            place_roadside_sign(
                editor,
                &ctx,
                "speed limits",
                &cells,
                len - 9,
                half_width,
                key,
                true,
                footprints,
                road_mask,
            );
        }
    }
    // No entry where wrong-way traffic would enter a one-way street.
    if let Some(key) = signs.no_entry.as_ref().filter(|k| ctx.has(k)) {
        if reversed {
            place_roadside_sign(
                editor,
                &ctx,
                "no-entry signs",
                &cells,
                4,
                half_width,
                key,
                false,
                footprints,
                road_mask,
            );
        } else {
            place_roadside_sign(
                editor,
                &ctx,
                "no-entry signs",
                &cells,
                len - 5,
                half_width,
                key,
                true,
                footprints,
                road_mask,
            );
        }
    }
    // Reassurance shields: thinned so a road split into many OSM ways is not carpeted.
    if let Some(key) = signs.shield.as_ref().filter(|k| ctx.has(k)) {
        if len >= 120 || way.id.is_multiple_of(3) {
            place_roadside_sign(
                editor,
                &ctx,
                "route shields",
                &cells,
                (len / 2).min(40),
                half_width,
                key,
                false,
                footprints,
                road_mask,
            );
        }
        let mut pos = 250;
        while pos + 30 < len {
            place_roadside_sign(
                editor,
                &ctx,
                "route shields",
                &cells,
                pos,
                half_width,
                key,
                false,
                footprints,
                road_mask,
            );
            pos += 250;
        }
    }
}

/// One-tile sign on a post at the kerb, facing oncoming traffic.
#[allow(clippy::too_many_arguments)]
fn place_roadside_sign(
    editor: &mut WorldEditor,
    ctx: &SignageContext,
    kind: &'static str,
    cells: &[(i32, i32)],
    idx: usize,
    half_width: i32,
    key: &DecalKey,
    reverse: bool,
    footprints: &BuildingFootprintBitmap,
    road_mask: &RoadMaskBitmap,
) {
    if cells.len() < 3 {
        return;
    }
    let idx = idx.clamp(1, cells.len() - 2);
    let (x, z) = cells[idx];
    if !editor.owns(x, z) {
        return;
    }
    let (bx, bz) = cells[idx - 1];
    let (fx, fz) = cells[idx + 1];
    let (mut dx, mut dz) = ((fx - bx) as f64, (fz - bz) as f64);
    let len = (dx * dx + dz * dz).sqrt();
    if len == 0.0 {
        return;
    }
    dx /= len;
    dz /= len;
    if reverse {
        dx = -dx;
        dz = -dz;
    }
    // Kerb side of the direction of travel: the first free cell past the carriageway edge
    // that is off every road's paving, parking rows included, here or a few cells on along
    // the road where a side street or its parking rows fill the kerb; or else the first
    // free one here.
    let facing = facing_for_dir(-dx, -dz);
    let (px, pz) = ctx.kerb_side((dx, dz));
    let free_beside = |(cx, cz): (i32, i32)| -> Vec<(i32, i32, i32)> {
        (0..5)
            .map(|k| {
                let offset = (half_width + 2 + k) as f64;
                (
                    cx + (px * offset).round() as i32,
                    cz + (pz * offset).round() as i32,
                )
            })
            .filter_map(|(sx, sz)| {
                let g = post_ground(editor, footprints, sx, sz, POST_SHAFT + 1)?;
                editor
                    .decal_panel_fits(sx, g + POST_SHAFT + 1, sz, facing, key)
                    .then_some((sx, sz, g))
            })
            .collect()
    };
    let off_road = |&(sx, sz, _): &(i32, i32, i32)| !road_mask.contains(sx, sz);
    let here = free_beside((x, z));
    let Some((sx, sz, ground)) = here
        .iter()
        .copied()
        .find(off_road)
        .or_else(|| {
            [2isize, -2, 4, -4, 6, -6].into_iter().find_map(|shift| {
                let &(cx, cz) = cells.get(idx.checked_add_signed(shift)?)?;
                editor
                    .owns(cx, cz)
                    .then(|| free_beside((cx, cz)).into_iter().find(off_road))
                    .flatten()
            })
        })
        .or(here.first().copied())
    else {
        return;
    };
    let Some(head) = road_sign_post(editor, sx, ground, sz, &[facing], key) else {
        return;
    };
    if editor.place_decal(sx, head, sz, facing, key) {
        ctx.note(kind, sx, head, sz);
    }
}

/// Snap both directions of one street to the same axis. At exactly 45°
/// break ties by slope so perpendicular streets still get different faces.
fn blade_along_x((dx, dz): (f64, f64)) -> bool {
    dx.abs() > dz.abs() || (dx.abs() == dz.abs() && dx * dz >= 0.0)
}

/// Street name blades on a post at a corner of the intersection.
fn place_street_name_post(
    editor: &mut WorldEditor,
    ctx: &SignageContext,
    node: &ProcessedNode,
    own_dir: (f64, f64),
    post: &IntersectionPost,
    footprints: &BuildingFootprintBitmap,
) {
    // Two perpendicular streets share a row. A third name, or two streets
    // running on the same axis, need another row on the post.
    let style = TextStyle::StreetName(ctx.region);
    let mut signs = Vec::with_capacity(post.blades.len());
    let (mut x_rows, mut z_rows) = (0, 0);
    for blade in &post.blades {
        let sign = if font::supports(&blade.name) {
            let key = DecalKey::text(style, &blade.name, 1);
            if !ctx.has(&key) {
                continue;
            }
            NameSign::Decal(key)
        } else {
            NameSign::Vanilla(blade.name.clone())
        };
        let (row, faces) = if blade_along_x(blade.dir) {
            (&mut x_rows, [2, 3])
        } else {
            (&mut z_rows, [4, 5])
        };
        signs.push((*row, faces, sign));
        *row += 1;
    }
    let levels = x_rows.max(z_rows);
    if levels == 0 {
        return;
    }
    let widest = post.blades.iter().map(|b| b.half_width).max().unwrap_or(1);
    // Kerb distance per axis: streets running north-south take up x, east-west ones z.
    let width_along = |axis_x: bool| {
        post.blades
            .iter()
            .filter(|b| blade_along_x(b.dir) != axis_x)
            .map(|b| b.half_width)
            .max()
            .unwrap_or(widest)
    };
    let (wx, wz) = (width_along(true), width_along(false));
    // Quadrant away from both streets, so the post lands on the sidewalk corner.
    let cross = post
        .blades
        .iter()
        .find(|b| (b.dir.0 * own_dir.0 + b.dir.1 * own_dir.1).abs() < 0.9)
        .map(|b| b.dir)
        .unwrap_or((-own_dir.1, own_dir.0));
    let qx = if -(own_dir.0 + cross.0) >= 0.0 { 1 } else { -1 };
    let qz = if -(own_dir.1 + cross.1) >= 0.0 { 1 } else { -1 };
    // Preferred corner first: the nearest cell off the road and outside buildings wins.
    let mut offsets: Vec<(i32, i32)> = (1..=9).flat_map(|d| (1..=9).map(move |e| (d, e))).collect();
    offsets.sort_by_key(|(d, e)| d * d + e * e);
    let Some((px, pz, ground)) = [(qx, qz), (qx, -qz), (-qx, qz), (-qx, -qz)]
        .into_iter()
        .flat_map(|(sx, sz)| {
            offsets
                .iter()
                .map(move |&(d, e)| (sx * (wx + d), sz * (wz + e)))
        })
        .map(|(dx, dz)| (node.x + dx, node.z + dz))
        .find_map(|(px, pz)| {
            // The maps sit in the cells beside the post. At a wall, on a
            // slope or at the edge of a world, the post alone can still fit.
            let g = post_ground(editor, footprints, px, pz, POST_SHAFT + levels)?;
            let clear = signs.iter().all(|(level, faces, _)| {
                let y = g + POST_SHAFT + 1 + level;
                faces.iter().all(|&f| editor.sign_face_fits(px, y, pz, f))
            });
            clear.then_some((px, pz, g))
        })
    else {
        return;
    };
    let full_top = editor.format() == WorldFormat::BedrockMcWorld
        || signs
            .iter()
            .any(|(row, _, sign)| *row == levels - 1 && matches!(sign, NameSign::Vanilla(_)));
    let Some(first) = street_name_post(editor, px, ground, pz, levels, full_top) else {
        return;
    };
    for (level, faces, sign) in signs {
        for facing in faces {
            match &sign {
                NameSign::Decal(key) => {
                    editor.place_decal(px, first + level, pz, facing, key);
                }
                NameSign::Vanilla(_) => {
                    place_name_sign(editor, px, first + level, pz, facing, &sign);
                }
            }
        }
    }
    ctx.note("street name posts", px, first, pz);
}

/// Stop, give-way and crossing signs on a post beside a highway node.
pub fn generate_highway_node_signage(
    editor: &mut WorldEditor,
    node: &ProcessedNode,
    footprints: &BuildingFootprintBitmap,
    road_mask: &RoadMaskBitmap,
) {
    let Some(ctx) = editor.signage() else {
        return;
    };
    // A level crossing with masts has its cross on each of them, facing each approach.
    if editor.crossings().is_some_and(|c| c.signed(node.id)) {
        return;
    }
    let Some(key) = node_sign_key(&node.tags, ctx.level, ctx.region).filter(|k| ctx.has(k)) else {
        return;
    };
    let (x, z) = (node.x, node.z);
    let heading = ctx.node_headings.get(&node.id).copied();
    if ctx.crossing_rails.contains_key(&node.id) {
        // The tracks of every crossing nearby, so a cross between two tracks clears both.
        let rails: Vec<TrackLine> = ctx
            .crossing_rails
            .values()
            .filter(|(at, _)| (at.0 - x).abs() <= 12 && (at.1 - z).abs() <= 12)
            .flat_map(|(at, dirs)| dirs.iter().map(move |&d| (*at, d)))
            .collect();
        crossing_posts(
            editor, &ctx, node, &rails, heading, footprints, road_mask, &key,
        );
        return;
    }
    // With a known heading the post stands past the kerb that traffic keeps to.
    let kerb = heading.and_then(|h| kerb_beside(editor, &ctx, x, z, h, footprints, &key));
    let (px, pz) = match kerb {
        Some(p) => p,
        // The node sits on the road; the post goes to the nearest cell off it, past the
        // parking rows as well as the lanes.
        None if editor.on_carriageway(x, z) || road_mask.contains(x, z) => {
            match nearest_post_off_road(editor, footprints, road_mask, x, z, 10) {
                Some(p) => p,
                None => return,
            }
        }
        None => (x, z),
    };
    let Some(ground) = post_ground(editor, footprints, px, pz, POST_SHAFT + 1) else {
        return;
    };
    let facings = match heading {
        // Facing back down the road, toward the drivers it is meant for.
        Some(h) => {
            let f = facing_for_dir(-h.dir.0, -h.dir.1);
            if h.both_ways {
                vec![f, opposite(f)]
            } else {
                vec![f]
            }
        }
        None if (px, pz) != (x, z) => vec![facing_for_dir((x - px) as f64, (z - pz) as f64)],
        None => vec![match get_nearest_road_block(x, z, 8, road_mask) {
            Some((rx, rz)) => facing_for_dir((rx - x) as f64, (rz - z) as f64),
            None => 3,
        }],
    };
    let Some(head) = road_sign_post(editor, px, ground, pz, &facings, &key) else {
        return;
    };
    let mut placed = false;
    for facing in facings {
        placed |= editor.place_decal(px, head, pz, facing, &key);
    }
    if placed {
        ctx.note("stop/give-way/crossing signs", px, head, pz);
    }
}

/// A level crossing's cross on each approach, on its kerb, set back clear of the tracks and
/// facing the traffic coming; or, with no road to go by, on the nearest cell clear of them.
#[allow(clippy::too_many_arguments)]
fn crossing_posts(
    editor: &mut WorldEditor,
    ctx: &SignageContext,
    node: &ProcessedNode,
    rails: &[TrackLine],
    heading: Option<NodeSignHeading>,
    footprints: &BuildingFootprintBitmap,
    road_mask: &RoadMaskBitmap,
    key: &DecalKey,
) {
    let (x, z) = (node.x, node.z);
    let gap = 2.5 * ctx.scale.max(1.0);
    let clear = |cx: i32, cz: i32| {
        rails.iter().all(|&((tx, tz), r)| {
            let (dx, dz) = (f64::from(cx - tx), f64::from(cz - tz));
            (dx * r.1 - dz * r.0).abs() >= gap
        })
    };
    let mut posts: Vec<((i32, i32), i8)> = Vec::new();
    if let Some(h) = heading {
        let mut ways = vec![h.dir];
        if h.both_ways {
            ways.push((-h.dir.0, -h.dir.1));
        }
        for d in ways {
            let back = (1..=8).find_map(|s| {
                let s = f64::from(s);
                let (ox, oz) = (x - (d.0 * s).round() as i32, z - (d.1 * s).round() as i32);
                kerb_beside(
                    editor,
                    ctx,
                    ox,
                    oz,
                    NodeSignHeading {
                        dir: d,
                        both_ways: false,
                        ..h
                    },
                    footprints,
                    key,
                )
                .filter(|&(cx, cz)| clear(cx, cz))
            });
            if let Some(p) = back {
                posts.push((p, facing_for_dir(-d.0, -d.1)));
            }
        }
    }
    if posts.is_empty() {
        let reach = 10;
        let mut near: Vec<(i32, i32)> = (-reach..=reach)
            .flat_map(|dx| (-reach..=reach).map(move |dz| (dx, dz)))
            .filter(|&(dx, dz)| dx * dx + dz * dz <= reach * reach)
            .collect();
        near.sort_by_key(|&(dx, dz)| dx * dx + dz * dz);
        if let Some(p) = near
            .into_iter()
            .map(|(dx, dz)| (x + dx, z + dz))
            .find(|&(cx, cz)| {
                editor.owns(cx, cz)
                    && clear(cx, cz)
                    && !road_mask.contains(cx, cz)
                    && post_ground(editor, footprints, cx, cz, POST_SHAFT + 1).is_some()
            })
        {
            posts.push((p, facing_for_dir(f64::from(x - p.0), f64::from(z - p.1))));
        }
    }
    for ((px, pz), facing) in posts {
        let ground = editor.get_absolute_y(px, 0, pz);
        if let Some(head) = road_sign_post(editor, px, ground, pz, &[facing], key) {
            if editor.place_decal(px, head, pz, facing, key) {
                ctx.note("stop/give-way/crossing signs", px, head, pz);
            }
        }
    }
}

/// First free cell past the carriageway edge on the kerb side of travel along `dir`.
fn kerb_beside(
    editor: &WorldEditor,
    ctx: &SignageContext,
    x: i32,
    z: i32,
    heading: NodeSignHeading,
    footprints: &BuildingFootprintBitmap,
    key: &DecalKey,
) -> Option<(i32, i32)> {
    let (sx, sz) = ctx.kerb_side(heading.dir);
    let cell = |k: i32| {
        (
            x + (sx * k as f64).round() as i32,
            z + (sz * k as f64).round() as i32,
        )
    };
    // Past the road's own kerb, its parking rows included, and off any lanes beyond; or
    // where the road stops short of its kerb, as at a verge, next to where it stops.
    let edge = (heading.kerb.max(0) + 1..=heading.kerb.max(0) + 12).find(|&k| {
        let (cx, cz) = cell(k);
        !editor.on_carriageway(cx, cz)
    })?;
    let open = |k: i32| {
        let (cx, cz) = cell(k);
        !editor.on_carriageway(cx, cz) && !editor.surface_is_sealed(cx, cz)
    };
    let edge = if editor.knows_sealed_surface() && open(edge) {
        (1..edge)
            .rev()
            .take_while(|&k| open(k))
            .last()
            .unwrap_or(edge)
    } else {
        edge
    };
    let facing = facing_for_dir(-heading.dir.0, -heading.dir.1);
    (edge..edge + 4).map(cell).find_map(|(cx, cz)| {
        let g = post_ground(editor, footprints, cx, cz, POST_SHAFT + 1)?;
        let y = g + POST_SHAFT + 1;
        (editor.decal_panel_fits(cx, y, cz, facing, key)
            && (!heading.both_ways || editor.decal_panel_fits(cx, y, cz, opposite(facing), key)))
        .then_some((cx, cz))
    })
}

/// The nearest cell to (x, z), within `reach`, that a sign post can stand on off every
/// road's paving, its parking rows included.
fn nearest_post_off_road(
    editor: &WorldEditor,
    footprints: &BuildingFootprintBitmap,
    road_mask: &RoadMaskBitmap,
    x: i32,
    z: i32,
    reach: i32,
) -> Option<(i32, i32)> {
    let mut near: Vec<(i32, i32)> = (-reach..=reach)
        .flat_map(|dx| (-reach..=reach).map(move |dz| (dx, dz)))
        .filter(|&(dx, dz)| dx * dx + dz * dz <= reach * reach)
        .collect();
    near.sort_by_key(|&(dx, dz)| dx * dx + dz * dz);
    near.into_iter()
        .map(|(dx, dz)| (x + dx, z + dz))
        .find(|&(cx, cz)| {
            editor.owns(cx, cz)
                && !road_mask.contains(cx, cz)
                && post_ground(editor, footprints, cx, cz, POST_SHAFT + 1).is_some()
        })
}

/// Ground height at (x, z) if a post `height` blocks tall can stand there: off the
/// carriageway, outside buildings and water, in free cells.
fn post_ground(
    editor: &WorldEditor,
    footprints: &BuildingFootprintBitmap,
    x: i32,
    z: i32,
    height: i32,
) -> Option<i32> {
    if editor.on_carriageway(x, z) || footprints.contains(x, z) || editor.is_lc_water(x, z) {
        return None;
    }
    let ground = editor.get_absolute_y(x, 0, z);
    free_for_post(editor, x, ground, z, height).then_some(ground)
}

/// Station name gantry, metro entrance sign or tram stop post for a railway node.
pub fn generate_railway_node_signage(
    editor: &mut WorldEditor,
    node: &ProcessedNode,
    road_mask: &RoadMaskBitmap,
) {
    let Some(ctx) = editor.signage() else {
        return;
    };
    let Some(signs) = railway_node_signs(&node.tags, ctx.region).filter(|s| ctx.has(&s.pictogram))
    else {
        return;
    };
    let (x, z) = (node.x, node.z);
    let ground = editor.get_absolute_y(x, 0, z);
    if signs.station_board {
        // Two wall posts and a three-block beam; the board hangs on both broad faces.
        let beam = ground + POST_SHAFT + 1;
        if !free_for_post(editor, x - 1, ground, z, POST_SHAFT + 1)
            || !free_for_post(editor, x + 1, ground, z, POST_SHAFT + 1)
            || !free_for_post(editor, x, ground + POST_SHAFT, z, 1)
        {
            return;
        }
        for dx in [-1, 1] {
            for dy in 1..=POST_SHAFT {
                editor.set_block_absolute(STONE_BRICK_WALL, x + dx, ground + dy, z, None, None);
            }
        }
        for dx in -1..=1 {
            editor.set_block_absolute(LIGHT_GRAY_CONCRETE, x + dx, beam, z, None, None);
        }
        let mut placed = false;
        if let Some(name) = &signs.name {
            for facing in [2i8, 3] {
                placed |= place_name_sign(editor, x, beam, z, facing, name);
            }
        }
        ctx.note("station boards", x, beam, z);
        if !placed {
            for facing in [2i8, 3, 4, 5] {
                editor.place_decal(x, beam, z, facing, &signs.pictogram);
            }
        } else {
            editor.place_decal(x - 1, beam, z, 4, &signs.pictogram);
            editor.place_decal(x + 1, beam, z, 5, &signs.pictogram);
        }
        return;
    }
    // Metro entrance / tram stop: a lit logo on all four faces of a post.
    if editor.on_carriageway(x, z) {
        return;
    }
    let Some(head) = traffic_sign_post(editor, x, ground, z) else {
        return;
    };
    let glow = node.tags.get("railway").map(String::as_str) == Some("subway_entrance");
    for facing in [2i8, 3, 4, 5] {
        editor.place_decal_panel(x, head, z, facing, &signs.pictogram, glow, false);
    }
    ctx.note(
        if glow {
            "metro entrance signs"
        } else {
            "tram stop signs"
        },
        x,
        head,
        z,
    );
    if let Some(name) = &signs.name {
        let facing = match get_nearest_road_block(x, z, 8, road_mask) {
            Some((rx, rz)) => facing_for_dir((rx - x) as f64, (rz - z) as f64),
            None => 3,
        };
        if let NameSign::Decal(k) = name {
            if k.dims().0 == 1 {
                editor.set_block_absolute(LIGHT_GRAY_CONCRETE, x, head + 1, z, None, None);
                editor.place_decal(x, head + 1, z, facing, k);
                editor.place_decal(x, head + 1, z, opposite(facing), k);
            }
        }
    }
}

/// Bus stop name plate on the pole block next to the BUS icon.
pub fn place_bus_stop_signs(
    editor: &mut WorldEditor,
    tags: &HashMap<String, String>,
    x: i32,
    sign_y: i32,
    z: i32,
) {
    let Some(ctx) = editor.signage() else {
        return;
    };
    let icon = DecalKey::Pictogram("bus_stop");
    if ctx.has(&icon) {
        editor.place_decal(x + 1, sign_y, z, 2, &icon);
        editor.place_decal(x + 1, sign_y, z, 3, &icon);
        ctx.note("bus stops", x + 1, sign_y, z);
    }
    if let Some(name) = bus_stop_name(tags) {
        for facing in [2i8, 3] {
            place_name_sign(editor, x, sign_y, z, facing, &name);
        }
    }
}

/// Billboard: two posts carrying a 3x2 panel with a poster on both faces.
pub fn generate_billboard(
    editor: &mut WorldEditor,
    node: &ProcessedNode,
    road_mask: &RoadMaskBitmap,
) -> bool {
    let Some(ctx) = editor.signage() else {
        return false;
    };
    let key = DecalKey::Poster((node.id % 6) as u8);
    if !ctx.has(&key) {
        return false;
    }
    let (x, z) = (node.x, node.z);
    // Face the nearest road; the panel then runs perpendicular to that direction.
    let facing = match get_nearest_road_block(x, z, 20, road_mask) {
        Some((rx, rz)) => facing_for_dir((rx - x) as f64, (rz - z) as f64),
        None => 3,
    };
    let (rx, rz) = right_dir(facing);
    let ground = editor.get_absolute_y(x, 0, z);
    let height: i32 = node
        .tags
        .get("height")
        .and_then(|h| h.trim_end_matches('m').trim().parse::<f64>().ok())
        .map(|h| h.round() as i32)
        .unwrap_or(6)
        .clamp(4, 12);
    let top = ground + height;
    for k in [-1, 1] {
        for dy in 1..=(height - 2) {
            editor.set_block_absolute(
                STONE_BRICK_WALL,
                x + rx * k,
                ground + dy,
                z + rz * k,
                None,
                None,
            );
        }
    }
    for k in -1..=1 {
        for y in (top - 1)..=top {
            editor.set_block_absolute(BLACK_CONCRETE, x + rx * k, y, z + rz * k, None, Some(&[]));
        }
    }
    let (lx, lz) = WorldEditor::panel_left_anchor(x, z, facing, 3);
    if editor.place_decal_panel(lx, top, lz, facing, &key, false, false) {
        ctx.note("billboards", x, top, z);
    }
    let back = opposite(facing);
    let (bx, bz) = WorldEditor::panel_left_anchor(x, z, back, 3);
    editor.place_decal_panel(bx, top, bz, back, &key, false, false);
    true
}

/// Advertising column: three-block pillar with a different poster on each face.
pub fn generate_column(editor: &mut WorldEditor, node: &ProcessedNode) -> bool {
    let Some(ctx) = editor.signage() else {
        return false;
    };
    let (x, z) = (node.x, node.z);
    let ground = editor.get_absolute_y(x, 0, z);
    for dy in 1..=3 {
        editor.set_block_absolute(GRAY_CONCRETE, x, ground + dy, z, None, None);
    }
    editor.set_block_absolute(STONE_BRICK_SLAB, x, ground + 4, z, None, None);
    let mut any = false;
    for (f, facing) in [2i8, 3, 4, 5].into_iter().enumerate() {
        let key = DecalKey::ColumnPoster(((node.id + f as u64) % 5) as u8);
        if ctx.has(&key) {
            any |= editor.place_decal_panel(x, ground + 3, z, facing, &key, false, false);
        }
    }
    if any {
        ctx.note("advertising columns", x, ground + 3, z);
    }
    any
}

/// Poster box: two side-by-side portrait posters on both broad faces of the lightbox.
pub fn place_poster_box_posters(editor: &mut WorldEditor, node: &ProcessedNode) {
    let Some(ctx) = editor.signage() else {
        return;
    };
    let (x, z) = (node.x, node.z);
    let ground = editor.get_absolute_y(x, 0, z);
    let a = DecalKey::ColumnPoster((node.id % 5) as u8);
    let b = DecalKey::ColumnPoster(((node.id + 2) % 5) as u8);
    if !ctx.has(&a) || !ctx.has(&b) {
        return;
    }
    // North face: viewer's left is +x.
    editor.place_decal_panel(x + 1, ground + 3, z, 2, &a, true, false);
    editor.place_decal_panel(x, ground + 3, z, 2, &b, true, false);
    editor.place_decal_panel(x, ground + 3, z, 3, &a, true, false);
    editor.place_decal_panel(x + 1, ground + 3, z, 3, &b, true, false);
}

/// A 2x2 local map on a stand, or the "i" post. False leaves the banner fallback.
pub fn generate_information_board(
    editor: &mut WorldEditor,
    node: &ProcessedNode,
    road_mask: &RoadMaskBitmap,
) -> bool {
    let Some(ctx) = editor.signage() else {
        return false;
    };
    let Some(key) = information_key(node).filter(|k| ctx.has(k)) else {
        return false;
    };
    let (x, z) = (node.x, node.z);
    let ground = editor.get_absolute_y(x, 0, z);
    let facing = match get_nearest_road_block(x, z, 10, road_mask) {
        Some((rx, rz)) => facing_for_dir((rx - x) as f64, (rz - z) as f64),
        None => 3,
    };
    match key {
        DecalKey::LocalMap { .. } => {
            let (rx, rz) = right_dir(facing);
            // Board back: 2 wide x 2 tall dark oak panel on two short legs.
            // Either end can stand on the mapped node. Check both the backing
            // and its frames before writing so a failed map leaves no planks
            // across a neighbouring wall or door.
            let Some((lx, lz)) = [(x, z), (x - rx, z - rz)].into_iter().find(|&(lx, lz)| {
                [(lx, lz), (lx + rx, lz + rz)].into_iter().all(|(bx, bz)| {
                    editor.in_bounds(bx, bz)
                        && !editor.in_door_way(bx, bz)
                        && editor.get_absolute_y(bx, 0, bz) == ground
                        && (1..=3).all(|h| {
                            editor.cell_open_at(bx, ground + h, bz)
                                && !editor.cell_has_frame(bx, ground + h, bz)
                        })
                }) && editor.decal_panel_fits(lx, ground + 3, lz, facing, &key)
            }) else {
                return false;
            };
            for c in 0..2 {
                let (bx, bz) = (lx + rx * c, lz + rz * c);
                editor.set_block_absolute(OAK_FENCE, bx, ground + 1, bz, None, Some(&[]));
                for y in (ground + 2)..=(ground + 3) {
                    editor.set_block_absolute(DARK_OAK_PLANKS, bx, y, bz, None, Some(&[]));
                }
            }
            let ok = editor.place_decal_panel(lx, ground + 3, lz, facing, &key, false, false);
            if ok {
                ctx.note("you-are-here boards", x, ground + 3, z);
            }
            ok
        }
        _ => {
            let Some(head) = traffic_sign_post(editor, x, ground, z) else {
                return false;
            };
            let mut any = false;
            for f in [2i8, 3, 4, 5] {
                any |= editor.place_decal(x, head, z, f, &key);
            }
            if any {
                ctx.note("information posts", x, head, z);
            }
            any
        }
    }
}

/// Memorial plaque on the wall next to the node.
pub fn generate_plaque(editor: &mut WorldEditor, node: &ProcessedNode) -> bool {
    let Some(ctx) = editor.signage() else {
        return false;
    };
    let Some(key) = plaque_key(&node.tags).filter(|k| ctx.has(k)) else {
        return false;
    };
    let (x, z) = (node.x, node.z);
    let y = editor.get_absolute_y(x, 0, z) + 2;
    // Find a solid neighbour to hang on; the plaque faces away from it.
    for (dx, dz) in [(0, -1), (0, 1), (-1, 0), (1, 0)] {
        if !editor.cell_open_at(x + dx, y, z + dz) && editor.cell_open_at(x, y, z) {
            let facing = WorldEditor::facing_for_normal(-dx, -dz);
            let ok = editor.place_decal(x + dx, y, z + dz, facing, &key);
            if ok {
                ctx.note("memorial plaques", x, y, z);
            }
            return ok;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::coordinate_system::cartesian::XZBBox;
    use crate::decals::registry::SpeedStyle;

    fn tags(pairs: &[(&str, &str)]) -> HashMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    #[test]
    fn crossing_signs_read_both_taggings() {
        use super::super::traffic_lights::is_signal;
        let sign = |t: &[(&str, &str)]| highway_node_sign(&tags(t), SignageLevel::Full);
        let old = [("highway", "crossing"), ("crossing", "traffic_signals")];
        let new = [
            ("highway", "crossing"),
            ("crossing:signals", "yes"),
            ("crossing:markings", "zebra"),
        ];
        assert!(is_signal(&tags(&old)) && is_signal(&tags(&new)));
        assert!(sign(&old).is_none() && sign(&new).is_none());
        assert!(sign(&[("highway", "crossing"), ("crossing:markings", "no")]).is_none());
        assert!(sign(&[("highway", "crossing"), ("crossing:markings", "zebra")]).is_some());
    }

    #[test]
    fn crossing_art_respects_the_region_level_and_signal_tags() {
        let mut crossing = tags(&[("highway", "crossing"), ("crossing:markings", "zebra")]);
        let us = SignRegion::NorthAmerica;
        assert_eq!(
            node_sign_key(&crossing, SignageLevel::Full, us),
            Some(DecalKey::Traffic(TrafficSign::PedestrianWarning))
        );
        assert_eq!(
            node_sign_key(&crossing, SignageLevel::Full, SignRegion::Germanic),
            Some(DecalKey::Traffic(TrafficSign::Crossing))
        );
        assert_eq!(node_sign_key(&crossing, SignageLevel::Basic, us), None);
        crossing.insert("crossing:signals".into(), "yes".into());
        assert_eq!(node_sign_key(&crossing, SignageLevel::Full, us), None);
    }

    #[test]
    fn ski_run_boards_take_the_region_the_runs_are_planned_in() {
        use crate::decals::{PisteMark, PisteSymbol};
        use clap::Parser as _;
        let node = |id: u64, z: i32| ProcessedNode {
            id,
            tags: Default::default(),
            x: 10,
            z,
        };
        let run = ProcessedElement::Way(ProcessedWay {
            id: 1,
            nodes: vec![node(1, 0), node(2, 100)],
            tags: tags(&[
                ("piste:type", "downhill"),
                ("piste:difficulty", "easy"),
                ("piste:name", "Streif"),
            ]),
        });
        let args = Args::parse_from(["arnis", "--bbox", "47.41,12.34,47.44,12.39"]);
        // A piece in the Alps of a job whose region is North America's.
        let piece = LLBBox::new(47.41, 12.34, 47.44, 12.39).unwrap();
        let ctx = build_context(
            &[run],
            &args,
            piece,
            1,
            SignRegion::NorthAmerica,
            crate::element_processing::guide_signs::Style::at(47.42, 12.36),
            &XZBBox::rect_from_xz_lengths(256.0, 256.0).unwrap(),
        )
        .unwrap();
        let board = DecalKey::PisteBoard {
            mark: PisteMark::Symbol(PisteSymbol::GreenCircle),
            number: String::new(),
            name: "Streif".to_string(),
        };
        assert!(ctx.registry.contains(&board));
    }

    #[test]
    fn building_signage_is_full_only() {
        let t = tags(&[("shop", "bakery"), ("name", "Bäckerei  Müller")]);
        assert!(poi_name_sign(&t, SignageLevel::Basic).is_none());
        assert_eq!(
            poi_name_sign(&t, SignageLevel::Full),
            Some(NameSign::Decal(DecalKey::text(
                TextStyle::Fascia,
                "Bäckerei Müller",
                2
            )))
        );
        let num = tags(&[("building", "yes"), ("addr:housenumber", "12a")]);
        assert!(house_number_key(&num, SignageLevel::Basic).is_none());
        assert!(house_number_key(&num, SignageLevel::Full).is_some());
        // No name, no plate; street furniture never gets one either.
        assert!(poi_name_sign(&tags(&[("shop", "bakery")]), SignageLevel::Full).is_none());
        let bench = tags(&[("amenity", "bench"), ("name", "Bank")]);
        assert!(poi_name_sign(&bench, SignageLevel::Full).is_none());
        // Unsupported script falls back to a vanilla sign.
        let j = tags(&[("amenity", "cafe"), ("name", "喫茶店")]);
        assert_eq!(
            poi_name_sign(&j, SignageLevel::Full),
            Some(NameSign::Vanilla("喫茶店".into()))
        );
    }

    #[test]
    fn puerto_rico_uses_us_signs_and_respects_explicit_units() {
        use clap::Parser as _;
        let args = Args::parse_from(["arnis", "--bbox", "18.46,-66.12,18.47,-66.11"]);
        let area = LLBBox::new(18.46, -66.12, 18.47, -66.11).unwrap();
        let style = crate::element_processing::guide_signs::Style::at(18.465, -66.115);
        assert_eq!(style.country(), Some("PR"));
        let bounds = XZBBox::rect_from_xz_lengths(64.0, 64.0).unwrap();
        let ctx = build_context(&[], &args, area, 1, SignRegion::Europe, style, &bounds).unwrap();
        assert_eq!(ctx.region, SignRegion::NorthAmerica);
        let speed = |raw| {
            highway_way_signs(
                &tags(&[("highway", "primary"), ("maxspeed", raw)]),
                ctx.region,
            )
            .speed
        };
        assert_eq!(
            speed("35"),
            Some(DecalKey::SpeedLimit {
                value: 35,
                mph: true,
                style: SpeedStyle::UsPlate,
            })
        );
        assert_eq!(
            speed("50 km/h"),
            Some(DecalKey::SpeedLimit {
                value: 50,
                mph: false,
                style: SpeedStyle::Disc,
            })
        );
    }

    #[test]
    fn maxspeed_parsing() {
        let eu = SignRegion::Germanic;
        assert_eq!(
            parse_maxspeed(&tags(&[("maxspeed", "50")]), eu),
            Some((50, false))
        );
        assert_eq!(
            parse_maxspeed(&tags(&[("maxspeed", "30 mph")]), eu),
            Some((30, true))
        );
        for ambiguous in ["none", "30;50", "50 @ (wet)", "35 knots", "10-30", "5.5"] {
            assert_eq!(parse_maxspeed(&tags(&[("maxspeed", ambiguous)]), eu), None);
        }
        assert_eq!(parse_maxspeed(&tags(&[("maxspeed", "DE:urban")]), eu), None);
        assert_eq!(
            parse_maxspeed(&tags(&[("maxspeed", "25")]), SignRegion::NorthAmerica),
            Some((25, true))
        );
    }

    #[test]
    fn way_signs_respect_road_class() {
        let t = tags(&[
            ("highway", "primary"),
            ("maxspeed", "50"),
            ("ref", "B 2;B 96"),
        ]);
        let s = highway_way_signs(&t, SignRegion::Germanic);
        assert!(matches!(
            s.speed,
            Some(DecalKey::SpeedLimit {
                value: 50,
                mph: false,
                style: SpeedStyle::Disc
            })
        ));
        assert_eq!(
            s.shield,
            Some(DecalKey::RouteShield {
                style: ShieldStyle::Yellow,
                text: "B 2".into()
            })
        );
        let f = tags(&[("highway", "footway"), ("maxspeed", "50")]);
        assert!(highway_way_signs(&f, SignRegion::Europe).speed.is_none());
        let us = tags(&[("highway", "motorway"), ("ref", "I 95"), ("maxspeed", "65")]);
        let s = highway_way_signs(&us, SignRegion::NorthAmerica);
        assert!(matches!(
            s.speed,
            Some(DecalKey::SpeedLimit {
                value: 65,
                mph: true,
                style: SpeedStyle::UsPlate
            })
        ));
        assert!(matches!(
            s.shield,
            Some(DecalKey::RouteShield {
                style: ShieldStyle::Interstate,
                ..
            })
        ));
    }

    #[test]
    fn intersection_index_needs_two_names() {
        let node = |id: u64, x: i32, z: i32| ProcessedNode {
            id,
            tags: Default::default(),
            x,
            z,
        };
        let way = |id: u64, name: &str, nodes: Vec<ProcessedNode>| {
            ProcessedElement::Way(ProcessedWay {
                id,
                nodes,
                tags: tags(&[("highway", "residential"), ("name", name)]),
            })
        };
        let elements = vec![
            way(
                10,
                "Main Street",
                vec![node(1, 0, 0), node(2, 20, 0), node(3, 40, 0)],
            ),
            way(
                11,
                "Cross Road",
                vec![node(4, 20, -20), node(2, 20, 0), node(5, 20, 20)],
            ),
            way(12, "Main Street", vec![node(3, 40, 0), node(6, 60, 0)]),
        ];
        let idx = build_intersection_index(&elements, 1.0);
        assert_eq!(idx.len(), 1);
        let post = &idx[&2];
        assert_eq!(post.owner_way, 10);
        assert_eq!(post.blades.len(), 2);
        let main = post
            .blades
            .iter()
            .find(|b| b.name == "Main Street")
            .unwrap();
        assert!(main.dir.0.abs() > 0.9);
        let cross = post.blades.iter().find(|b| b.name == "Cross Road").unwrap();
        assert!(cross.dir.1.abs() > 0.9);
    }

    fn test_ctx(keys: Vec<DecalKey>) -> SignageContext {
        SignageContext::with_keys(keys)
    }

    /// Absolute Y of every frame showing one of `key`'s tiles, and their positions.
    fn placed_tiles(
        editor: &WorldEditor,
        ctx: &SignageContext,
        key: &DecalKey,
    ) -> Vec<(i32, i32, i32, i32)> {
        let entry = ctx.registry.get(key).unwrap();
        let ids: Vec<i32> = (0..entry.cols).map(|c| entry.tile_id(c, 0)).collect();
        let mut out: Vec<(i32, i32, i32, i32)> = editor
            .item_frames()
            .into_iter()
            .filter(|f| ids.contains(&f.map_id))
            .map(|f| (f.map_id, f.x, f.y, f.z))
            .collect();
        out.sort_unstable();
        out
    }

    #[test]
    fn a_map_board_uses_the_free_side_and_never_partly_builds() {
        let area = XZBBox::rect_from_xz_lengths(40.0, 40.0).unwrap();
        let node = ProcessedNode {
            id: 1,
            tags: tags(&[("tourism", "information"), ("information", "map")]).into(),
            x: 20,
            z: 20,
        };
        let key = information_key(&node).unwrap();
        for both_blocked in [false, true] {
            let mut editor = crate::element_processing::building_test_support::test_editor(&area);
            editor.set_map_decals(true);
            editor.set_signage(std::sync::Arc::new(test_ctx(vec![key.clone()])));
            editor.set_block(OAK_DOOR, 21, 1, 20, None, None);
            editor.set_block(OAK_DOOR_UPPER, 21, 2, 20, None, None);
            if both_blocked {
                editor.keep_door_way(19, 20);
            }
            assert_eq!(
                generate_information_board(&mut editor, &node, &RoadMaskBitmap::new_empty()),
                !both_blocked
            );
            assert!(editor.check_for_block(21, 2, 20, Some(&[OAK_DOOR_UPPER])));
            for x in 19..=20 {
                assert_eq!(
                    editor.check_for_block(x, 2, 20, Some(&[DARK_OAK_PLANKS])),
                    !both_blocked
                );
                assert_eq!(
                    editor.check_for_block(x, 1, 20, Some(&[OAK_FENCE])),
                    !both_blocked
                );
            }
        }
    }

    #[test]
    fn platform_names_in_both_scripts_follow_the_signage_setting() {
        let area = XZBBox::rect_from_xz_lengths(40.0, 40.0).unwrap();
        for format in [WorldFormat::JavaAnvil, WorldFormat::BedrockMcWorld] {
            let mut editor = signage_editor(&area, format);
            for x in 18..=22 {
                editor.set_block_absolute(STONE, x, 4, 20, None, None);
            }
            assert!(!place_platform_name(&mut editor, 20, 4, 20, 2, "Central"));
            assert!(!place_platform_name(&mut editor, 20, 4, 20, 3, "東京駅"));
            assert!(editor.cell_open_at(20, 4, 21));
            assert!(editor.item_frames().is_empty());

            let key = DecalKey::text(TextStyle::StationBoard, "Central", 3);
            editor.set_signage(std::sync::Arc::new(test_ctx(vec![key])));
            assert!(place_platform_name(&mut editor, 20, 4, 20, 2, "Central"));
            assert!(place_platform_name(&mut editor, 20, 4, 20, 3, "東京駅"));
            assert_eq!(editor.item_frames().len(), 3);
            assert_eq!(editor.get_block_absolute(20, 4, 21), Some(SPRUCE_WALL_SIGN));
        }
    }

    fn signage_editor(area: &XZBBox, format: WorldFormat) -> WorldEditor<'_> {
        WorldEditor::new_with_format_and_name(
            Default::default(),
            area,
            LLBBox::new(54.6, 9.9, 54.61, 9.91).unwrap(),
            format,
            None,
            None,
            false,
        )
    }

    #[test]
    fn a_merged_frame_keeps_its_face_reserved_at_a_tile_edge() {
        let area = XZBBox::rect_from_min_max(-32, 0, 31, 63).unwrap();
        for format in [WorldFormat::JavaAnvil, WorldFormat::BedrockMcWorld] {
            let mut main = signage_editor(&area, format);
            let mut tile = signage_editor(&area, format);
            tile.set_strict_bounds(0, 0, 511, 511);
            // A west-facing frame hangs at x=-1 in the neighbouring region.
            assert!(tile.place_map_decal_ex(0, 4, 20, 4, 10, 0, false, true));
            main.merge_tile(tile.into_tile(), 0, 0, 511, 511);
            assert!(main.cell_has_frame(-1, 4, 20));
            assert!(!main.place_map_decal_ex(0, 4, 20, 4, 11, 0, false, true));
            assert_eq!(
                main.place_map_decal_ex(-2, 4, 20, 5, 12, 0, false, true),
                format == WorldFormat::JavaAnvil
            );
        }
    }

    #[test]
    fn overlapping_shop_names_across_tiles_are_never_cut_in_half() {
        use crate::element_processing::building_test_support::rect_way;
        let area = XZBBox::rect_from_min_max(480, 0, 543, 63).unwrap();
        let shops = [(511, "Bakery"), (512, "Optician")];
        let keys = shops.map(|(_, name)| DecalKey::text(TextStyle::Fascia, name, 2));
        for format in [WorldFormat::JavaAnvil, WorldFormat::BedrockMcWorld] {
            for (order, top) in [([0, 1], 4), ([1, 0], 4), ([0, 1], 5), ([1, 0], 5)] {
                let mut ctx = test_ctx(keys.to_vec());
                ctx.level = SignageLevel::Full;
                let ctx = std::sync::Arc::new(ctx);
                let mut main = signage_editor(&area, format);
                main.set_signage(ctx.clone());
                for i in order {
                    let (x, name) = shops[i];
                    let start = (x >> 9) << 9;
                    let mut tile = signage_editor(&area, format);
                    tile.set_strict_bounds(start, 0, start + 511, 511);
                    tile.set_signage(ctx.clone());
                    // The plates share x=511. A second row sometimes fits.
                    for y in 4..=top {
                        for column in 510..=512 {
                            tile.set_block_absolute(STONE, column, y, 20, None, None);
                        }
                    }
                    let way = rect_way(
                        i as u64,
                        x,
                        20,
                        x + 3,
                        25,
                        &[("shop", "yes"), ("name", name)],
                    );
                    let anchor = FacadeAnchor {
                        x,
                        z: 20,
                        normal: (0, -1),
                        fascia_y: 4,
                        number_y: 2,
                        door: None,
                    };
                    generate_building_signage(&mut tile, &way, Some(anchor));
                    main.merge_tile(tile.into_tile(), start, 0, start + 511, 511);
                }
                assert_eq!(placed_tiles(&main, &ctx, &keys[order[0]]).len(), 2);
                let second = placed_tiles(&main, &ctx, &keys[order[1]]);
                assert_eq!(second.len(), if top == 5 { 2 } else { 0 });
                assert!(second.iter().all(|&(_, _, y, _)| y == 5));
                assert_eq!(main.item_frames().len(), 2 + second.len());
            }
        }
    }

    #[test]
    fn panel_on_a_flat_wall_is_one_row_at_one_depth() {
        let xzbbox = XZBBox::rect_from_xz_lengths(40.0, 40.0).unwrap();
        let mut editor = crate::element_processing::building_test_support::test_editor(&xzbbox);
        let key = DecalKey::text(TextStyle::Fascia, "Bakery", 2);
        let ctx = std::sync::Arc::new(test_ctx(vec![key.clone()]));
        editor.set_map_decals(true);
        editor.set_signage(std::sync::Arc::clone(&ctx));

        // A wall along x at z = 20; the street is to the north (z = 19).
        for x in 10..30 {
            for y in 1..=5 {
                editor.set_block_absolute(STONE_BRICKS, x, y, 20, None, None);
            }
        }
        assert!(place_wall_panel(&mut editor, 20, 4, 20, 2, &key));
        // A second shop overlaps by one tile. It must not leave half a sign.
        assert!(!place_wall_panel(&mut editor, 21, 4, 20, 2, &key));

        let tiles = placed_tiles(&editor, &ctx, &key);
        assert_eq!(tiles.len(), 2, "both tiles placed");
        // Frames hang one block north of their host, all on the same plane and row.
        assert!(
            tiles.iter().all(|(_, _, y, z)| *y == 4 && *z == 19),
            "{tiles:?}"
        );
        assert_eq!(
            tiles[1].1 - tiles[0].1,
            -1,
            "second tile sits to the viewer's right"
        );
    }

    #[test]
    fn panel_on_a_stepped_wall_is_backfilled_flat() {
        let xzbbox = XZBBox::rect_from_xz_lengths(40.0, 40.0).unwrap();
        let mut editor = crate::element_processing::building_test_support::test_editor(&xzbbox);
        let key = DecalKey::text(TextStyle::Fascia, "Bakery", 2);
        let ctx = std::sync::Arc::new(test_ctx(vec![key.clone()]));
        editor.set_map_decals(true);
        editor.set_signage(std::sync::Arc::clone(&ctx));

        // Wall jumps back a block halfway, which used to split the tiles apart.
        for x in 10..20 {
            for y in 1..=5 {
                editor.set_block_absolute(STONE_BRICKS, x, y, 20, None, None);
            }
        }
        for x in 20..30 {
            for y in 1..=5 {
                editor.set_block_absolute(STONE_BRICKS, x, y, 21, None, None);
            }
        }
        assert!(place_wall_panel(&mut editor, 20, 4, 20, 2, &key));

        let tiles = placed_tiles(&editor, &ctx, &key);
        assert_eq!(tiles.len(), 2);
        let depths: std::collections::BTreeSet<i32> = tiles.iter().map(|(_, _, _, z)| *z).collect();
        assert_eq!(depths.len(), 1, "tiles share one plane: {tiles:?}");
        // The hole left by the step is backed with the facade's own block.
        assert_eq!(
            editor
                .get_block_absolute(20, 4, 20)
                .map(|b| b.name().to_string()),
            Some("stone_bricks".to_string())
        );
    }

    #[test]
    fn panel_refuses_a_wall_that_is_mostly_missing() {
        let xzbbox = XZBBox::rect_from_xz_lengths(40.0, 40.0).unwrap();
        let mut editor = crate::element_processing::building_test_support::test_editor(&xzbbox);
        let key = DecalKey::text(TextStyle::Fascia, "Bäckerei Konditorei", 3);
        let ctx = std::sync::Arc::new(test_ctx(vec![key.clone()]));
        editor.set_map_decals(true);
        editor.set_signage(std::sync::Arc::clone(&ctx));

        // Only one column of three has any wall behind it.
        for y in 1..=5 {
            editor.set_block_absolute(STONE_BRICKS, 20, y, 20, None, None);
        }
        assert!(!place_wall_panel(&mut editor, 20, 4, 20, 2, &key));
        assert!(placed_tiles(&editor, &ctx, &key).is_empty());
    }

    #[test]
    fn budget_drops_building_plates_first() {
        let mut keys: BTreeSet<DecalKey> = BTreeSet::new();
        for i in 0..20_000 {
            keys.insert(DecalKey::text(TextStyle::Fascia, format!("Shop {i}"), 2));
        }
        keys.insert(DecalKey::text(TextStyle::HouseNumber, "12a", 1));
        keys.insert(DecalKey::Traffic(TrafficSign::Stop));
        keys.insert(DecalKey::text(
            TextStyle::StreetName(SignRegion::Germanic),
            "Hauptstraße",
            1,
        ));
        drop_keys_over_budget(&mut keys);
        let tiles: u32 = keys
            .iter()
            .map(|k| {
                let (c, r) = k.dims();
                c * r
            })
            .sum();
        assert!(tiles <= MAX_DECAL_TILES, "{tiles}");
        // Infrastructure survives, building signage is what goes.
        assert!(keys.contains(&DecalKey::Traffic(TrafficSign::Stop)));
        assert!(keys.iter().any(|k| matches!(
            k,
            DecalKey::Text {
                style: TextStyle::StreetName(_),
                ..
            }
        )));
        assert!(!keys.iter().any(|k| matches!(
            k,
            DecalKey::Text {
                style: TextStyle::Fascia | TextStyle::HouseNumber,
                ..
            }
        )));
    }

    #[test]
    fn budget_leaves_a_normal_world_alone() {
        let mut keys: BTreeSet<DecalKey> = BTreeSet::new();
        for i in 0..500 {
            keys.insert(DecalKey::text(TextStyle::Fascia, format!("Shop {i}"), 2));
        }
        let before = keys.len();
        drop_keys_over_budget(&mut keys);
        assert_eq!(keys.len(), before);
    }

    fn sign_node(id: u64, x: i32, z: i32, pairs: &[(&str, &str)]) -> ProcessedNode {
        ProcessedNode {
            id,
            tags: tags(pairs).into(),
            x,
            z,
        }
    }

    fn road(id: u64, highway: &str, nodes: Vec<ProcessedNode>) -> ProcessedElement {
        ProcessedElement::Way(ProcessedWay {
            id,
            nodes,
            tags: tags(&[("highway", highway)]),
        })
    }

    /// A minor road running south into a T junction with a main road along x, with a stop
    /// node short of the junction and a zebra crossing on the main road.
    fn t_junction(stop_tags: &[(&str, &str)]) -> Vec<ProcessedElement> {
        let stop = sign_node(2, 0, -8, stop_tags);
        let zebra = sign_node(12, 20, 0, &[("highway", "crossing"), ("crossing", "zebra")]);
        vec![
            ProcessedElement::Node(stop.clone()),
            ProcessedElement::Node(zebra.clone()),
            road(
                1,
                "residential",
                vec![sign_node(1, 0, -40, &[]), stop, sign_node(3, 0, 0, &[])],
            ),
            road(
                2,
                "primary",
                vec![
                    sign_node(10, -40, 0, &[]),
                    sign_node(3, 0, 0, &[]),
                    zebra,
                    sign_node(11, 40, 0, &[]),
                ],
            ),
        ]
    }

    #[test]
    fn stop_signs_face_traffic_heading_into_the_junction() {
        let headings =
            build_node_headings(&t_junction(&[("highway", "stop")]), SignageLevel::Full, 1.0);
        let stop = headings[&2];
        assert!(!stop.both_ways);
        assert!(
            stop.dir.1 > 0.9,
            "toward the junction to the south: {stop:?}"
        );

        let crossing = headings[&12];
        assert!(crossing.both_ways);
        assert!(crossing.dir.0.abs() > 0.9, "{crossing:?}");

        // An explicit direction wins over the nearest junction.
        let tagged = build_node_headings(
            &t_junction(&[("highway", "stop"), ("direction", "backward")]),
            SignageLevel::Full,
            1.0,
        );
        assert!(tagged[&2].dir.1 < -0.9);
    }

    #[test]
    fn stop_on_the_junction_node_has_no_heading() {
        let mut elements = t_junction(&[]);
        elements.push(ProcessedElement::Node(sign_node(
            3,
            0,
            0,
            &[("highway", "stop")],
        )));
        let headings = build_node_headings(&elements, SignageLevel::Full, 1.0);
        assert!(!headings.contains_key(&3));

        // A crossing there would take whichever road came first, so it gets none either.
        let mut elements = t_junction(&[]);
        elements.push(ProcessedElement::Node(sign_node(
            3,
            0,
            0,
            &[("highway", "crossing"), ("crossing", "zebra")],
        )));
        let headings = build_node_headings(&elements, SignageLevel::Full, 1.0);
        assert!(!headings.contains_key(&3));
    }

    fn tagged_road(id: u64, pairs: &[(&str, &str)], nodes: Vec<ProcessedNode>) -> ProcessedElement {
        ProcessedElement::Way(ProcessedWay {
            id,
            nodes,
            tags: tags(pairs),
        })
    }

    /// A primary road along x through (0, z), as the cross street of a junction.
    fn cross_street(id: u64, junction: u64, z: i32) -> ProcessedElement {
        road(
            id,
            "primary",
            vec![
                sign_node(id * 100, -40, z, &[]),
                sign_node(junction, 0, z, &[]),
                sign_node(id * 100 + 1, 40, z, &[]),
            ],
        )
    }

    #[test]
    fn junction_past_a_way_split_is_found() {
        // The stop's own way ends at a split 10 ahead; the junction is 5 past it, nearer than
        // the one 30 behind.
        let stop = sign_node(2, 0, -10, &[("highway", "stop")]);
        let elements = vec![
            ProcessedElement::Node(stop.clone()),
            road(
                1,
                "residential",
                vec![sign_node(3, 0, -40, &[]), stop, sign_node(4, 0, 0, &[])],
            ),
            road(
                5,
                "residential",
                vec![sign_node(4, 0, 0, &[]), sign_node(6, 0, 5, &[])],
            ),
            cross_street(7, 3, -40),
            cross_street(8, 6, 5),
        ];
        let headings = build_node_headings(&elements, SignageLevel::Full, 1.0);
        assert!(headings[&2].dir.1 > 0.9, "{:?}", headings[&2]);
    }

    #[test]
    fn driveway_is_not_a_junction() {
        // A driveway joins 3 behind the stop; the junction it is for is 6 ahead.
        let stop = sign_node(2, 0, -6, &[("highway", "stop")]);
        let elements = vec![
            ProcessedElement::Node(stop.clone()),
            road(
                1,
                "residential",
                vec![
                    sign_node(10, 0, -40, &[]),
                    sign_node(11, 0, -9, &[]),
                    stop,
                    sign_node(3, 0, 0, &[]),
                ],
            ),
            tagged_road(
                4,
                &[("highway", "service"), ("service", "driveway")],
                vec![sign_node(12, 10, -9, &[]), sign_node(11, 0, -9, &[])],
            ),
            cross_street(5, 3, 0),
        ];
        let headings = build_node_headings(&elements, SignageLevel::Full, 1.0);
        assert!(headings[&2].dir.1 > 0.9, "{:?}", headings[&2]);
    }

    #[test]
    fn stop_on_a_parking_aisle_faces_the_exit() {
        let stop = sign_node(2, 20, -5, &[("highway", "stop")]);
        let elements = vec![
            ProcessedElement::Node(stop.clone()),
            tagged_road(
                1,
                &[("highway", "service"), ("service", "parking_aisle")],
                vec![sign_node(10, 20, -40, &[]), stop, sign_node(3, 20, 0, &[])],
            ),
            road(
                5,
                "primary",
                vec![
                    sign_node(20, -40, 0, &[]),
                    sign_node(3, 20, 0, &[]),
                    sign_node(21, 40, 0, &[]),
                ],
            ),
        ];
        let headings = build_node_headings(&elements, SignageLevel::Full, 1.0);
        assert!(headings[&2].dir.1 > 0.9, "{:?}", headings[&2]);
    }

    #[test]
    fn one_way_road_sets_the_heading() {
        // The nearest junction is behind, but traffic can only drive forward.
        let stop = sign_node(2, 0, -35, &[("highway", "give_way")]);
        let elements = vec![
            ProcessedElement::Node(stop.clone()),
            tagged_road(
                1,
                &[("highway", "residential"), ("oneway", "yes")],
                vec![sign_node(3, 0, -40, &[]), stop, sign_node(4, 0, 40, &[])],
            ),
            cross_street(5, 3, -40),
            cross_street(6, 4, 40),
        ];
        let headings = build_node_headings(&elements, SignageLevel::Full, 1.0);
        assert!(headings[&2].dir.1 > 0.9, "{:?}", headings[&2]);
    }

    #[test]
    fn uk_shields_are_green_only_on_primary_routes() {
        let uk = SignRegion::UkIreland;
        assert_eq!(shield_style("motorway", "M25", uk), ShieldStyle::Blue);
        assert_eq!(shield_style("motorway", "A1(M)", uk), ShieldStyle::Blue);
        assert_eq!(shield_style("trunk", "A40", uk), ShieldStyle::Green);
        assert_eq!(shield_style("primary", "N7", uk), ShieldStyle::Green);
        assert_eq!(shield_style("primary", "A501", uk), ShieldStyle::WhitePlate);
        assert_eq!(
            shield_style("secondary", "B1234", uk),
            ShieldStyle::WhitePlate
        );
    }

    #[test]
    fn way_split_is_not_a_junction() {
        // The nearer way end only continues the road to a dead end; the junction is the
        // farther one.
        let stop = sign_node(2, 0, -10, &[("highway", "give_way")]);
        let elements = vec![
            ProcessedElement::Node(stop.clone()),
            road(
                1,
                "residential",
                vec![sign_node(3, 0, -40, &[]), stop, sign_node(4, 0, 0, &[])],
            ),
            road(
                2,
                "residential",
                vec![sign_node(4, 0, 0, &[]), sign_node(5, 0, 40, &[])],
            ),
            road(
                3,
                "primary",
                vec![
                    sign_node(6, -40, -40, &[]),
                    sign_node(3, 0, -40, &[]),
                    sign_node(7, 40, -40, &[]),
                ],
            ),
        ];
        let headings = build_node_headings(&elements, SignageLevel::Full, 1.0);
        assert!(headings[&2].dir.1 < -0.9, "{:?}", headings[&2]);
    }

    #[test]
    fn a_sign_post_leaves_the_door_landing_clear() {
        use crate::element_processing::buildings::cached_prop_block;
        let area = XZBBox::rect_from_xz_lengths(40.0, 40.0).unwrap();
        let mut editor = crate::element_processing::building_test_support::test_editor(&area);
        for (y, half) in [(1, "lower"), (2, "upper")] {
            editor.set_block_with_properties_absolute(
                cached_prop_block(BIRCH_DOOR, &[("half", half), ("facing", "west")]),
                20,
                y,
                20,
                None,
                None,
            );
        }
        editor.keep_door_way(20, 20);
        editor.keep_door_way_around(20, 20);
        assert_eq!(traffic_sign_post(&mut editor, 19, 0, 20), None);
        assert_eq!(street_name_post(&mut editor, 19, 0, 20, 1, false), None);
        assert_eq!(editor.get_block_absolute(19, 1, 20), None);
        // The wider tree exclusion zone beyond the landing can still take a sign.
        assert_eq!(traffic_sign_post(&mut editor, 18, 0, 20), Some(3));
    }

    #[test]
    fn diagonal_blades_align_with_their_reverse_and_cross_the_other_street() {
        for (dx, dz) in [(1.0, 1.0), (1.0, -1.0), (1.0, 0.9), (0.9, 1.0)] {
            let axis = blade_along_x((dx, dz));
            assert_eq!(axis, blade_along_x((-dx, -dz)));
            assert_ne!(axis, blade_along_x((-dz, dx)));
            assert_ne!(axis, blade_along_x((dz, -dx)));
        }
    }

    #[test]
    fn street_names_move_together_to_a_corner_with_room_for_every_face() {
        let area = XZBBox::rect_from_xz_lengths(40.0, 40.0).unwrap();
        let style = TextStyle::StreetName(SignRegion::Germanic);
        for (x, z, names, obstacle) in [
            // Only the west frame is blocked, the post itself fits.
            (16, 16, 2, Some((12, 3, 13))),
            // Two streets share an axis and the extra row does not fit.
            (16, 16, 3, Some((13, 4, 13))),
            // The suggested corner, including the post, lies outside the map.
            (2, 2, 2, None),
        ] {
            let blades: Vec<_> = (0..names)
                .map(|n| Blade {
                    name: format!("Street {n}"),
                    dir: if n == 1 { (0.0, 1.0) } else { (1.0, 0.0) },
                    half_width: 2,
                })
                .collect();
            let keys = blades
                .iter()
                .map(|b| DecalKey::text(style, &b.name, 1))
                .collect();
            let ctx = std::sync::Arc::new(test_ctx(keys));
            let mut editor = crate::element_processing::building_test_support::test_editor(&area);
            editor.set_map_decals(true);
            editor.set_signage(ctx.clone());
            if let Some((bx, by, bz)) = obstacle {
                editor.set_block_absolute(BRICK, bx, by, bz, None, None);
            }
            let post = IntersectionPost {
                owner_way: 1,
                blades,
            };
            place_street_name_post(
                &mut editor,
                &ctx,
                &sign_node(1, x, z, &[]),
                (1.0, 0.0),
                &post,
                &BuildingFootprintBitmap::new_empty(),
            );
            assert_eq!(editor.item_frames().len(), names * 2);
            if let Some((bx, by, bz)) = obstacle {
                assert_eq!(editor.get_block_absolute(bx, by, bz), Some(BRICK));
                assert_eq!(editor.get_block_absolute(13, 1, 13), None);
            }
            for blade in &post.blades {
                let key = DecalKey::text(style, &blade.name, 1);
                assert_eq!(placed_tiles(&editor, &ctx, &key).len(), 2);
            }
        }
    }

    #[test]
    fn a_single_road_sign_has_a_plate_and_post_flush_with_its_frame() {
        use fastnbt::Value;
        let area = XZBBox::rect_from_xz_lengths(40.0, 40.0).unwrap();
        let key = DecalKey::Traffic(TrafficSign::Stop);
        for (face, front, back) in [
            (2, "north", "south"),
            (3, "south", "north"),
            (4, "west", "east"),
            (5, "east", "west"),
        ] {
            let mut editor = crate::element_processing::building_test_support::test_editor(&area);
            editor.set_map_decals(true);
            editor.set_signage(std::sync::Arc::new(test_ctx(vec![key.clone()])));
            assert_eq!(
                road_sign_post(&mut editor, 13, 0, 13, &[face], &key),
                Some(3)
            );
            assert!(editor.place_decal(13, 3, 13, face, &key));
            for y in 1..=3 {
                let Some(Value::Compound(props)) = editor.block_properties_absolute(13, y, 13)
                else {
                    panic!("Missing block state at height {y}");
                };
                if y == 3 {
                    assert_eq!(
                        editor.get_block_absolute(13, y, 13),
                        Some(PALE_OAK_TRAPDOOR)
                    );
                    assert_eq!(props["facing"], Value::String(back.into()));
                    assert_eq!(props["open"], Value::String("true".into()));
                } else {
                    assert_eq!(editor.get_block_absolute(13, y, 13), Some(IRON_BARS));
                    assert_eq!(props[front], Value::String("true".into()));
                }
            }
        }
    }

    #[test]
    fn two_faces_rail_crossings_and_nearby_redstone_keep_a_solid_head() {
        let area = XZBBox::rect_from_xz_lengths(40.0, 40.0).unwrap();
        let mut editor = crate::element_processing::building_test_support::test_editor(&area);
        let stop = DecalKey::Traffic(TrafficSign::Stop);
        let crossing = DecalKey::Traffic(TrafficSign::LevelCrossing);
        editor.set_map_decals(true);
        editor.set_signage(std::sync::Arc::new(test_ctx(vec![
            stop.clone(),
            crossing.clone(),
        ])));
        editor.set_block_absolute(REDSTONE_BLOCK, 21, 3, 13, None, None);
        for (x, faces, key) in [
            (10, &[4, 5][..], &stop),
            (15, &[4][..], &crossing),
            (20, &[4][..], &stop),
        ] {
            assert_eq!(road_sign_post(&mut editor, x, 0, 13, faces, key), Some(3));
            assert_eq!(
                editor.get_block_absolute(x, 3, 13),
                Some(LIGHT_GRAY_CONCRETE)
            );
        }
    }

    #[test]
    fn a_blocked_traffic_sign_leaves_no_empty_post() {
        let area = XZBBox::rect_from_xz_lengths(40.0, 40.0).unwrap();
        let mut editor = crate::element_processing::building_test_support::test_editor(&area);
        let key = DecalKey::Traffic(TrafficSign::Stop);
        editor.set_map_decals(true);
        editor.set_signage(std::sync::Arc::new(test_ctx(vec![key.clone()])));
        editor.set_block_absolute(BRICK, 12, 3, 13, None, None);
        for faces in [&[4][..], &[5, 4][..]] {
            assert_eq!(road_sign_post(&mut editor, 13, 0, 13, faces, &key), None);
            assert_eq!(editor.get_block_absolute(13, 1, 13), None);
        }
        assert_eq!(road_sign_post(&mut editor, 0, 0, 4, &[4], &key), None);
        assert!(editor.item_frames().is_empty());
    }

    #[test]
    fn roadside_posts_use_the_same_driving_side_as_guide_signs() {
        use clap::Parser as _;
        let args = Args::parse_from(["arnis", "--bbox", "22.30,114.15,22.34,114.19"]);
        let piece = LLBBox::new(22.30, 114.15, 22.34, 114.19).unwrap();
        let bounds = XZBBox::rect_from_xz_lengths(64.0, 64.0).unwrap();
        let style = crate::element_processing::guide_signs::Style::at(22.32, 114.17);
        let ctx = build_context(&[], &args, piece, 1, SignRegion::Europe, style, &bounds).unwrap();
        // Hong Kong falls in the default sign region. Southbound drivers
        // still read the signs on the east kerb, northbound drivers on the west.
        assert_eq!(ctx.kerb_side((0.0, 1.0)), (1.0, 0.0));
        assert_eq!(ctx.kerb_side((0.0, -1.0)), (-1.0, 0.0));
    }

    #[test]
    fn stop_sign_stands_on_the_right_kerb_facing_oncoming_traffic() {
        let xzbbox = XZBBox::rect_from_xz_lengths(64.0, 64.0).unwrap();
        let mut editor = crate::element_processing::building_test_support::test_editor(&xzbbox);
        let key = DecalKey::Traffic(TrafficSign::Stop);
        let mut ctx = test_ctx(vec![key.clone()]);
        // A road along z, x = 28..=36 kerb to kerb, its lanes x = 30..=34 between two
        // parking rows, with a stop for southbound traffic at (32, 20).
        let mut carriageway = crate::floodfill_cache::CoordinateBitmap::new(&xzbbox);
        for z in 0..64 {
            for x in 30..=34 {
                carriageway.set(x, z);
            }
        }
        editor.set_carriageway(std::sync::Arc::new(carriageway));
        ctx.node_headings.insert(
            7,
            NodeSignHeading {
                dir: (0.0, 1.0),
                both_ways: false,
                kerb: 4,
            },
        );
        let ctx = std::sync::Arc::new(ctx);
        editor.set_map_decals(true);
        editor.set_signage(std::sync::Arc::clone(&ctx));

        let node = sign_node(7, 32, 20, &[("highway", "stop")]);
        let empty = crate::floodfill_cache::CoordinateBitmap::new_empty();
        generate_highway_node_signage(&mut editor, &node, &empty, &empty);

        let frames: Vec<(i32, i32, i32)> = editor
            .item_frames()
            .iter()
            .map(|f| (f.x, f.y, f.z))
            .collect();
        assert_eq!(frames.len(), 1, "{frames:?}");
        let (x, _, z) = frames[0];
        // Southbound traffic keeps right, which is west; the sign faces north at it, past the
        // parking row, not in it.
        assert!(x < 28, "west kerb: {frames:?}");
        assert_eq!(z, 19, "frame on the north face: {frames:?}");
    }

    #[test]
    fn level_crossing_crosses_stand_clear_of_the_tracks_on_each_approach() {
        let xzbbox = XZBBox::rect_from_xz_lengths(64.0, 64.0).unwrap();
        let mut editor = crate::element_processing::building_test_support::test_editor(&xzbbox);
        let key = DecalKey::Traffic(TrafficSign::LevelCrossing);
        let mut ctx = test_ctx(vec![key.clone()]);
        // A road along z, lanes x = 30..=34, crossed by a track along x at z = 32.
        let mut carriageway = crate::floodfill_cache::CoordinateBitmap::new(&xzbbox);
        for z in 0..64 {
            for x in 30..=34 {
                carriageway.set(x, z);
            }
        }
        editor.set_carriageway(std::sync::Arc::new(carriageway));
        ctx.node_headings.insert(
            7,
            NodeSignHeading {
                dir: (0.0, 1.0),
                both_ways: true,
                kerb: 2,
            },
        );
        ctx.crossing_rails.insert(7, ((32, 32), vec![(1.0, 0.0)]));
        let ctx = std::sync::Arc::new(ctx);
        editor.set_map_decals(true);
        editor.set_signage(std::sync::Arc::clone(&ctx));

        let node = sign_node(7, 32, 32, &[("railway", "level_crossing")]);
        let empty = crate::floodfill_cache::CoordinateBitmap::new_empty();
        generate_highway_node_signage(&mut editor, &node, &empty, &empty);

        let frames: Vec<(i32, i32, i32)> = editor
            .item_frames()
            .iter()
            .map(|f| (f.x, f.y, f.z))
            .collect();
        assert_eq!(frames.len(), 2, "{frames:?}");
        // Southbound on the west kerb before the track, northbound on the east one after it.
        assert!(
            frames.iter().any(|&(x, _, z)| x < 30 && z < 30),
            "{frames:?}"
        );
        assert!(
            frames.iter().any(|&(x, _, z)| x > 34 && z > 34),
            "{frames:?}"
        );
    }

    #[test]
    fn a_parking_row_paved_with_its_street_has_its_post_beside_it() {
        let xzbbox = XZBBox::rect_from_xz_lengths(64.0, 64.0).unwrap();
        let mut editor = crate::element_processing::building_test_support::test_editor(&xzbbox);
        let ctx = std::sync::Arc::new(test_ctx(vec![DecalKey::Pictogram("parking")]));
        editor.set_map_decals(true);
        editor.set_signage(std::sync::Arc::clone(&ctx));
        // A street along z paved x = 26..=38, its east parking row x = 35..=38 also mapped
        // as a parking area.
        let mut road_mask = crate::floodfill_cache::CoordinateBitmap::new(&xzbbox);
        for z in 0..64 {
            for x in 26..=38 {
                road_mask.set(x, z);
            }
        }
        let row = ProcessedWay {
            id: 9,
            nodes: vec![
                sign_node(1, 36, 20, &[]),
                sign_node(2, 38, 20, &[]),
                sign_node(3, 38, 40, &[]),
                sign_node(4, 36, 40, &[]),
                sign_node(1, 36, 20, &[]),
            ],
            tags: tags(&[("amenity", "parking"), ("parking", "street_side")]),
        };
        let empty = crate::floodfill_cache::CoordinateBitmap::new_empty();
        generate_parking_signage(&mut editor, &row, &empty, &road_mask);

        // Two frames, one each side of the post's head.
        let frames: Vec<(i32, i32)> = editor.item_frames().iter().map(|f| (f.x, f.z)).collect();
        assert_eq!(frames.len(), 2, "{frames:?}");
        let post = (
            (frames[0].0 + frames[1].0) / 2,
            (frames[0].1 + frames[1].1) / 2,
        );
        assert_eq!(
            post,
            (39, 20),
            "the nearest cell off the street: {frames:?}"
        );
    }

    #[test]
    fn split_lines_wraps_at_spaces() {
        assert_eq!(
            split_lines("Bäckerei Konditorei Müller", 12, 4),
            vec!["Bäckerei", "Konditorei", "Müller"]
        );
        assert_eq!(
            split_lines("abcdefghijklmnopqrstu", 10, 4),
            vec!["abcdefghij", "klmnopqrst", "u"]
        );
    }

    #[test]
    fn furniture_and_info_keys() {
        // A hydrant is built as one, with no pictogram on it.
        assert_eq!(
            furniture_pictogram(&tags(&[("emergency", "fire_hydrant")])),
            None
        );
        assert_eq!(
            furniture_pictogram(&tags(&[("amenity", "waste_basket")])),
            Some(DecalKey::Pictogram("recycling"))
        );
        // Cabinet machines show their front, not the pictogram.
        for (t, front) in [
            (vec![("amenity", "atm")], "atm"),
            (
                vec![
                    ("amenity", "vending_machine"),
                    ("vending", "public_transport_tickets"),
                ],
                "ticket_machine",
            ),
            (
                vec![("amenity", "vending_machine"), ("vending", "drinks;sweets")],
                "vending_drinks",
            ),
            (vec![("amenity", "vending_machine")], "vending_snacks"),
        ] {
            let t = tags(&t);
            assert_eq!(machine_front(&t), Some(front), "{t:?}");
            assert_eq!(furniture_pictogram(&t), None, "{t:?}");
        }
        // Every vending machine has a front of its own, a dispenser's a small one.
        let bags = tags(&[
            ("amenity", "vending_machine"),
            ("vending", "excrement_bags"),
        ]);
        assert_eq!(machine_front(&bags), Some("dog_bags"));
        assert_eq!(furniture_pictogram(&bags), None);
        let coins = tags(&[
            ("amenity", "vending_machine"),
            ("vending", "elongated_coin"),
        ]);
        assert_eq!(machine_front(&coins), Some("coin_press"));
        let board = ProcessedNode {
            id: 1,
            tags: tags(&[("tourism", "information"), ("information", "map")]).into(),
            x: 5,
            z: 7,
        };
        assert_eq!(
            information_key(&board),
            Some(DecalKey::LocalMap { x: 5, z: 7 })
        );
        let guide = ProcessedNode {
            id: 1,
            tags: tags(&[("tourism", "information"), ("information", "guidepost")]).into(),
            x: 5,
            z: 7,
        };
        assert_eq!(
            information_key(&guide),
            Some(DecalKey::Pictogram("information"))
        );
    }

    #[test]
    fn advertising_variants_are_deterministic() {
        let t = tags(&[("advertising", "column")]);
        assert_eq!(advertising_keys(&t, 7), advertising_keys(&t, 7));
        assert_eq!(advertising_keys(&t, 7).len(), 4);
        assert_eq!(
            advertising_keys(&tags(&[("advertising", "billboard")]), 8),
            vec![DecalKey::Poster(2)]
        );
    }
}
