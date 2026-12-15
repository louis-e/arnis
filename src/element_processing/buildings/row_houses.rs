//! Old row houses where they really stand: painted Victorians, brick and brownstone
//! rows, greystones, bay-and-gables, British terraces and Main Street blocks. One kit
//! per run of attached houses, repeated per bay and storey.

use super::*;
use crate::osm_parser::{ProcessedElement, ProcessedNode};
use rand::seq::SliceRandom;

/// The nineteenth-century row-house tradition of a place.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Tradition {
    /// Painted Victorians: the Bay Area, New Orleans, Charleston, Savannah, Key West, Cape May.
    Painted,
    /// Brick and brownstone rows of Boston, New York, Philadelphia, Baltimore and Washington.
    EasternRow,
    /// Chicago greystones and brick flats.
    Greystone,
    /// Toronto bay-and-gables.
    BayAndGable,
    /// British Victorian terraces of brick and stucco.
    Terrace,
    /// Painted render terraces: Notting Hill, Brighton, Irish towns.
    PaintedTerrace,
}

impl Tradition {
    fn painted(self) -> bool {
        matches!(self, Tradition::Painted | Tradition::PaintedTerrace)
    }

    fn british(self) -> bool {
        matches!(self, Tradition::Terrace | Tradition::PaintedTerrace)
    }
}

/// The tradition of a place and the share of its old row fronts with a bay.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct RowPlace {
    pub(super) tradition: Tradition,
    pub(super) bay_share: f64,
}

// (south, north, west, east, tradition, bay share)
const PLACES: &[(f64, f64, f64, f64, Tradition, f64)] = &[
    // San Francisco east of the Sunset and outer Richmond.
    (37.735, 37.806, -122.462, -122.395, Tradition::Painted, 0.8),
    // West Oakland, Alameda.
    (37.755, 37.815, -122.300, -122.230, Tradition::Painted, 0.5),
    (29.910, 29.980, -90.140, -90.020, Tradition::Painted, 0.15),
    (32.760, 32.810, -79.960, -79.920, Tradition::Painted, 0.1),
    (32.060, 32.085, -81.110, -81.080, Tradition::Painted, 0.2),
    (24.540, 24.570, -81.820, -81.770, Tradition::Painted, 0.1),
    (38.925, 38.945, -74.935, -74.900, Tradition::Painted, 0.3),
    // Back Bay, South End, Beacon Hill and Bay Village: bow fronts.
    (
        42.330,
        42.370,
        -71.100,
        -71.050,
        Tradition::EasternRow,
        0.55,
    ),
    // Manhattan, Brooklyn and Hoboken: mostly flat fronts.
    (
        40.570,
        40.880,
        -74.050,
        -73.850,
        Tradition::EasternRow,
        0.12,
    ),
    (
        39.900,
        40.000,
        -75.230,
        -75.120,
        Tradition::EasternRow,
        0.05,
    ),
    (
        39.250,
        39.330,
        -76.670,
        -76.550,
        Tradition::EasternRow,
        0.05,
    ),
    (38.880, 38.940, -77.060, -76.980, Tradition::EasternRow, 0.6),
    (41.750, 42.020, -87.800, -87.600, Tradition::Greystone, 0.6),
    (
        43.630,
        43.700,
        -79.480,
        -79.300,
        Tradition::BayAndGable,
        // Its bays are gabled timber; a stone stack reads as a gate.
        0.0,
    ),
    // Notting Hill and North Kensington, Brighton and Hove.
    (
        51.505,
        51.525,
        -0.215,
        -0.190,
        Tradition::PaintedTerrace,
        0.2,
    ),
    (
        50.815,
        50.840,
        -0.200,
        -0.100,
        Tradition::PaintedTerrace,
        0.4,
    ),
];

/// The row tradition at a place, if old rows there have a kit of their own.
pub(crate) fn place_at(lat: f64, lon: f64) -> Option<RowPlace> {
    let listed = PLACES
        .iter()
        .find(|p| (p.0..=p.1).contains(&lat) && (p.2..=p.3).contains(&lon))
        .map(|p| RowPlace {
            tradition: p.4,
            bay_share: p.5,
        });
    if listed.is_some() {
        return listed;
    }
    if MaterialRegion::at(lat, lon) != MaterialRegion::BritishIsles {
        return None;
    }
    // Ireland's towns are rendered in colour; Dublin and Belfast are of brick. Kintyre is Scotland.
    let kintyre = lat > 55.24 && lon > -6.0;
    let ireland = lon < -5.45 && (51.3..55.45).contains(&lat) && !kintyre;
    let brick_city = (53.28..53.42).contains(&lat) && (-6.40..-6.10).contains(&lon)
        || (54.53..54.66).contains(&lat) && (-6.05..-5.80).contains(&lon);
    Some(if ireland && !brick_city {
        RowPlace {
            tradition: Tradition::PaintedTerrace,
            bay_share: 0.1,
        }
    } else {
        RowPlace {
            tradition: Tradition::Terrace,
            bay_share: 0.45,
        }
    })
}

/// Whether a generated area may hold old rows, so the run prepass is worth making.
pub(crate) fn rows_possible(region: BuildingRegion, lat: f64, lon: f64) -> bool {
    region == BuildingRegion::NorthAmerica
        || MaterialRegion::at(lat, lon) == MaterialRegion::BritishIsles
}

/// Painted Victorian walls in sand, lavender, grey-blue and pale pink.
pub(super) const PAINTED_ROW_WALLS: WallPool = &[
    (SMOOTH_SANDSTONE, 9),
    (LIGHT_BLUE_TERRACOTTA, 9),
    (CLAY, 9),
    (WHITE_TERRACOTTA, 8),
];

/// Stucco terraces in warm cream, with the odd pastel house.
pub(super) const PAINTED_TERRACE_WALLS: WallPool = &[
    (MUSHROOM_STEM, 16),
    (SMOOTH_SANDSTONE, 4),
    (WHITE_TERRACOTTA, 5),
    (WHITE_CONCRETE, 3),
    (LIGHT_BLUE_TERRACOTTA, 3),
    (CLAY, 3),
];

/// Whether a wall is one of the painted colours.
#[cfg(test)]
fn is_painted_wall(wall: Block) -> bool {
    PAINTED_ROW_WALLS
        .iter()
        .chain(PAINTED_TERRACE_WALLS)
        .any(|&(b, _)| b == wall)
}

/// Share of runs left exactly as they were.
const PLAIN_SHARE: f64 = 0.25;
/// Share of the runs that may raise a false front that do.
const FALSE_FRONT_SHARE: f64 = 0.5;
/// Share of painted-terrace runs that are painted; the rest keep the regional walls.
const TERRACE_PAINT_SHARE: f64 = 0.4;

/// What one run rolled, drawn in one fixed order so all its houses read the same rolls.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct RunRolls {
    plain: bool,
    bay: f64,
    front: f64,
    ornament: u32,
    garden: f64,
    paint: f64,
}

impl RunRolls {
    pub(super) fn draw(seed: u64) -> Self {
        let mut rng = element_rng(seed ^ 0x2085_4A11_0000_0001);
        Self {
            plain: rng.random::<f64>() < PLAIN_SHARE,
            bay: rng.random(),
            front: rng.random(),
            ornament: rng.random_range(0..100),
            garden: rng.random(),
            paint: rng.random(),
        }
    }
}

/// An old row house of a row-house place whose run takes a kit, as known before its wall.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct RowRun {
    place: RowPlace,
    rolls: RunRolls,
    order: (u64, u32),
}

/// What decides whether a building is an old row house, all known before its wall is chosen.
pub(super) struct RowFacts<'a> {
    pub place: Option<RowPlace>,
    pub region: BuildingRegion,
    pub category: BuildingCategory,
    pub building_type: &'a str,
    pub era: ArchEra,
    pub start_year: Option<i32>,
    pub storeys: i32,
    pub attached: bool,
    /// Metres of wall along the street the front faces.
    pub frontage_m: f64,
    /// Footprint over the frontage squared: an old shop lot is long and narrow.
    pub depth_ratio: f64,
    pub footprint_m2: f64,
    /// At ground level, in normal condition, not a part or a tower.
    pub ordinary: bool,
    /// The class of street it fronts.
    pub road: Road,
    pub rolls: RunRolls,
    /// Its attached cluster's seed and its place along the cluster.
    pub order: (u64, u32),
}

fn old(era: ArchEra) -> bool {
    matches!(
        era,
        ArchEra::HistoricOrnate | ArchEra::TraditionalPreWar | ArchEra::Unknown
    )
}

/// The tradition an old row house follows, whatever its run rolled.
fn tradition_of(f: &RowFacts) -> Option<Tradition> {
    if !f.ordinary || !old(f.era) || f.frontage_m < 5.0 || f.road != Road::Local {
        return None;
    }
    let housing = matches!(
        f.category,
        BuildingCategory::House | BuildingCategory::Residential | BuildingCategory::Default
    );
    f.place.map(|p| p.tradition).filter(|&t| {
        let (max_storeys, detached_frontage) = match t {
            Tradition::Painted => (4, 12.0),
            Tradition::EasternRow => (5, 0.0),
            Tradition::Greystone => (4, 10.0),
            Tradition::BayAndGable => (3, 10.0),
            Tradition::Terrace | Tradition::PaintedTerrace => (3, 0.0),
        };
        // A British terrace is Victorian by its date, a listing or its mapping as a terrace.
        let victorian = !t.british()
            || f.start_year.map_or(
                f.era == ArchEra::HistoricOrnate || f.building_type == "terrace",
                |y| y < 1914,
            );
        // A row house stands on a lot or two, 15 m of street at most.
        housing
            && victorian
            && (2..=max_storeys).contains(&f.storeys)
            && f.footprint_m2 <= 800.0
            && f.frontage_m <= 15.0
            && (f.attached || f.frontage_m <= detached_frontage)
    })
}

/// The run of an old row house, unless its run is one left as it was.
pub(super) fn row_run(f: &RowFacts) -> Option<RowRun> {
    tradition_of(f).filter(|_| !f.rolls.plain)?;
    Some(RowRun {
        place: f.place?,
        rolls: f.rolls,
        order: f.order,
    })
}

/// A painted kit house's colour, shuffled along its cluster so neighbours differ.
pub(super) fn painted_wall(
    ctx: &RoofContext,
    kit: &RowKit,
    category: BuildingCategory,
    typology: Option<WallTypology>,
    building_height: i32,
) -> Option<Block> {
    kit.tradition.filter(|t| t.painted())?;
    let pool = painted_pool(ctx, category, typology, building_height)?;
    let run = ctx.row?;
    let (cluster, slot) = run.order;
    if run.place.tradition == Tradition::PaintedTerrace {
        // Mostly cream, the odd pastel house.
        let mut rng =
            element_rng(cluster ^ u64::from(slot).rotate_left(17) ^ 0x2085_4A11_0000_0005);
        let total: u32 = pool.iter().map(|&(_, w)| u32::from(w)).sum();
        let mut roll = rng.random_range(0..total);
        return pool.iter().find_map(|&(b, w)| {
            let hit = roll < u32::from(w);
            roll = roll.saturating_sub(u32::from(w));
            hit.then_some(b)
        });
    }
    let mut colours: Vec<Block> = pool.iter().map(|&(b, _)| b).collect();
    colours.shuffle(&mut element_rng(cluster ^ 0x2085_4A11_0000_0004));
    Some(colours[slot as usize % colours.len()])
}

/// The painted pool an old row house of a painted place draws its wall from.
fn painted_pool(
    ctx: &RoofContext,
    category: BuildingCategory,
    typology: Option<WallTypology>,
    building_height: i32,
) -> Option<WallPool> {
    let run = ctx.row?;
    if !run.place.tradition.painted()
        || !matches!(
            typology,
            Some(WallTypology::House | WallTypology::Traditional)
        )
        || !matches!(
            category,
            BuildingCategory::House | BuildingCategory::Residential | BuildingCategory::Default
        )
        || f64::from(building_height) > 14.0 * ctx.scale
    {
        return None;
    }
    match run.place.tradition {
        Tradition::Painted => Some(PAINTED_ROW_WALLS),
        _ => (run.rolls.paint < TERRACE_PAINT_SHARE).then_some(PAINTED_TERRACE_WALLS),
    }
}

/// A parapet's coping; on a painted house plain grey flashing, never a coloured ring.
pub(super) fn coping(config: &BuildingConfig) -> Block {
    if config.row.is_some_and(|k| k.painted) {
        SMOOTH_STONE_SLAB
    } else {
        rooftops::coping_for(config.wall_block, config.accent_block, config.style_seed)
    }
}

/// How high a bay rises.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum BayReach {
    /// Up every storey to the top of the wall.
    Full,
    /// Ground and first floor under a sloping cap, as on a British terrace.
    TwoStoreys,
}

/// The kit of one old row house.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct RowKit {
    /// None for a Main Street block outside the listed places.
    pub(super) tradition: Option<Tradition>,
    pub(super) bays: Option<BayReach>,
    /// The street front rises over a flat roof to a bracket cornice.
    pub(super) false_front: bool,
    /// A slab hood over every street window.
    pub(super) heads: bool,
    /// A trim ledge at every floor line.
    pub(super) courses: bool,
    /// A front garden where there is room before the street.
    pub(super) garden: bool,
    /// Its wall is painted over main's own, which every other choice is judged on.
    pub(super) painted: bool,
    pub(super) main_wall: Block,
}

/// What decides a row house's kit once its wall and ground floor are known.
pub(super) struct KitFacts<'a> {
    pub row: RowFacts<'a>,
    /// The wall main builds it of.
    pub wall: Block,
    pub dressed: bool,
    pub has_windows: bool,
    pub flat_roof: bool,
    /// The building faces streets on two sides.
    pub corner: bool,
    /// A shop is mapped or the ground floor is a shopfront.
    pub shop: bool,
    /// Shutters or pilasters dress its piers already, so its windows take no hood.
    pub dressed_piers: bool,
    /// A label saw its windows bare.
    pub bare_windows: bool,
    /// Whether a label saw bay windows on the front.
    pub bay_seen: Option<bool>,
    /// A label saw a parapet end the front.
    pub parapet_seen: bool,
}

/// The kit of an old row house or Main Street block; the run's rolls, filtered by its facts.
pub(super) fn row_kit(f: &KitFacts) -> Option<RowKit> {
    let r = &f.row;
    // A primary road's buildings stay as they are.
    if r.rolls.plain
        || r.road == Road::Major
        || !f.dressed
        || !f.has_windows
        || r.footprint_m2 > 1500.0
    {
        return None;
    }
    let tradition = tradition_of(r);
    let commercial = r.category == BuildingCategory::Commercial
        || (f.shop && r.category == BuildingCategory::Default);
    let main_street = tradition.is_none()
        && r.ordinary
        && old(r.era)
        && r.region == BuildingRegion::NorthAmerica
        && commercial
        && r.attached
        && (2..=4).contains(&r.storeys)
        && (5.0..=15.0).contains(&r.frontage_m)
        && r.depth_ratio >= 1.5;
    if tradition.is_none() && !main_street {
        return None;
    }
    let rolls = r.rolls;
    let bays = tradition.and_then(|t| {
        let reach = match t {
            Tradition::Terrace | Tradition::PaintedTerrace => BayReach::TwoStoreys,
            _ if r.storeys <= 4 => BayReach::Full,
            _ => return None,
        };
        let share = r.place.map_or(0.0, |p| p.bay_share);
        // A label decides where the place builds bays at all.
        let bay = match f.bay_seen {
            Some(seen) => seen && share > 0.0,
            None => rolls.bay < share,
        };
        (r.frontage_m >= 6.0 && bay).then_some(reach)
    });
    // Western Italianate rows and Main Street raise a false front; brick rows keep their cornice.
    let fronted = match tradition {
        None => true,
        Some(Tradition::Painted) => bays.is_none(),
        Some(_) => false,
    };
    // A corner keeps its cornice running round both streets.
    let false_front =
        fronted && f.flat_roof && !f.corner && (f.parapet_seen || rolls.front < FALSE_FRONT_SHARE);
    let (heads_below, courses_below) = match tradition {
        // Main Street windows take hoods; a band would run into the next block's hoods.
        None => (65, 65),
        // A painted front keeps main's dressing and its colour.
        Some(Tradition::Painted | Tradition::PaintedTerrace) => (0, 0),
        Some(Tradition::EasternRow) => (55, 80),
        Some(Tradition::Greystone) => (35, 80),
        // Cabbagetown keeps its shutters: a ledge at most.
        Some(Tradition::BayAndGable) => (0, 40),
        Some(_) => (55, 75),
    };
    Some(RowKit {
        tradition,
        bays,
        false_front,
        heads: rolls.ornament < heads_below && !f.dressed_piers && !f.bare_windows,
        courses: (heads_below..courses_below).contains(&rolls.ornament),
        garden: tradition.is_some() && rolls.garden < 0.65,
        painted: false,
        main_wall: f.wall,
    })
}

/// How far from a street a building may stand and still front it.
const STREET_REACH_M: f64 = 30.0;
/// Most houses in one run: the few a builder put up together.
const RUN_HOUSES: usize = 4;
/// Buildings this close stand against each other, as the facade plan reads a party wall.
const ATTACHED_GAP: f64 = 2.0;
/// Ways meeting end to end within 30° of straight run on as one street.
const STRAIGHT_ON: f64 = 0.866;
const GRID: i32 = 64;

/// The class of street a building fronts.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Road {
    Local,
    /// A secondary road: its blocks may be Main Street's, never row houses.
    Main,
    /// A primary road or above, whose buildings stay as they are.
    Major,
}

/// What the street a building fronts is, as far as shops at its foot go.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Frontage {
    /// No street within reach, or none read.
    #[default]
    Unknown,
    /// A street of homes: `residential` or `living_street`.
    Homes,
    /// A through road below the main ones.
    Through,
    /// A main road or a pedestrian street.
    Main,
}

fn frontage_of(tags: &HashMap<String, String>) -> Frontage {
    match tags.get("highway").map(String::as_str) {
        Some("residential" | "living_street") => Frontage::Homes,
        Some(
            "trunk" | "trunk_link" | "primary" | "primary_link" | "secondary" | "secondary_link"
            | "pedestrian",
        ) => Frontage::Main,
        _ => Frontage::Through,
    }
}

/// Street and run of every building fronting a street, read once from the whole map.
#[derive(Default)]
pub struct RowRuns {
    /// Each building's run, its place along its cluster and the street it fronts.
    by_way: FnvHashMap<u64, (u32, u32, Frontage)>,
    runs: Vec<RunInfo>,
}

#[derive(Clone, Copy)]
struct RunInfo {
    street: Option<u64>,
    run: u64,
    cluster: u64,
    road: Road,
}

/// Where a building stands along its street.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RunId {
    /// Its street and the side of it; None in One World, whose pieces see part of a street.
    pub street: Option<u64>,
    pub run: u64,
    /// Its attached cluster along that side, and its place in it.
    pub cluster: u64,
    pub slot: u32,
    pub road: Road,
    pub frontage: Frontage,
}

/// Highways a house fronts, by class.
fn street_class(tags: &HashMap<String, String>) -> Option<Road> {
    if tags.contains_key("tunnel") || tags.get("bridge").is_some_and(|b| b != "no") {
        return None;
    }
    match tags.get("highway")?.as_str() {
        "motorway" | "trunk" | "primary" | "motorway_link" | "trunk_link" | "primary_link" => {
            Some(Road::Major)
        }
        "secondary" | "secondary_link" => Some(Road::Main),
        "tertiary" | "tertiary_link" | "unclassified" | "residential" | "living_street"
        | "pedestrian" | "road" => Some(Road::Local),
        _ => None,
    }
}

type Pt = (f64, f64);

fn pt(n: &ProcessedNode) -> Pt {
    (f64::from(n.x), f64::from(n.z))
}

fn unit(a: Pt, b: Pt) -> Pt {
    let (dx, dz) = (b.0 - a.0, b.1 - a.1);
    let len = dx.hypot(dz);
    if len > 0.0 {
        (dx / len, dz / len)
    } else {
        (0.0, 0.0)
    }
}

fn point_seg(p: Pt, a: Pt, b: Pt) -> (f64, f64) {
    let (ex, ez) = (b.0 - a.0, b.1 - a.1);
    let len2 = ex * ex + ez * ez;
    let t = if len2 > 0.0 {
        (((p.0 - a.0) * ex + (p.1 - a.1) * ez) / len2).clamp(0.0, 1.0)
    } else {
        0.0
    };
    ((p.0 - a.0 - t * ex).hypot(p.1 - a.1 - t * ez), t)
}

fn seg_seg(a: Pt, b: Pt, c: Pt, d: Pt) -> f64 {
    let cross = |o: Pt, p: Pt, q: Pt| (p.0 - o.0) * (q.1 - o.1) - (p.1 - o.1) * (q.0 - o.0);
    let (d1, d2) = (cross(a, b, c), cross(a, b, d));
    let (d3, d4) = (cross(c, d, a), cross(c, d, b));
    if d1 * d2 < 0.0 && d3 * d4 < 0.0 {
        return 0.0;
    }
    point_seg(a, c, d)
        .0
        .min(point_seg(b, c, d).0)
        .min(point_seg(c, a, b).0)
        .min(point_seg(d, a, b).0)
}

fn ring_ring(a: &[ProcessedNode], b: &[ProcessedNode]) -> f64 {
    let mut best = f64::MAX;
    for e in a.windows(2) {
        for f in b.windows(2) {
            best = best.min(seg_seg(pt(&e[0]), pt(&e[1]), pt(&f[0]), pt(&f[1])));
        }
    }
    best
}

fn cells_of(bbox: [f64; 4], pad: f64) -> impl Iterator<Item = (i32, i32)> {
    let c = |v: f64| (v.floor() as i32).div_euclid(GRID);
    let (x0, z0, x1, z1) = (
        c(bbox[0] - pad),
        c(bbox[1] - pad),
        c(bbox[2] + pad),
        c(bbox[3] + pad),
    );
    (x0..=x1).flat_map(move |x| (z0..=z1).map(move |z| (x, z)))
}

fn mix(a: u64, b: u64) -> u64 {
    element_rng(a ^ b.rotate_left(29) ^ 0x57EE_7000_0000_0000).random()
}

fn root(parent: &mut [usize], mut i: usize) -> usize {
    while parent[i] != i {
        parent[i] = parent[parent[i]];
        i = parent[i];
    }
    i
}

fn join(parent: &mut [usize], i: usize, j: usize) {
    let (ri, rj) = (root(parent, i), root(parent, j));
    if ri != rj {
        parent[ri.max(rj)] = ri.min(rj);
    }
}

/// One street mapped as several ways: one name, or ends meeting nearly straight on.
/// Each way's street (its lowest way id) and whether it runs against that way.
fn street_groups(streets: &[&ProcessedWay]) -> Vec<(u64, bool)> {
    let mut parent: Vec<usize> = (0..streets.len()).collect();
    let mut by_name: FnvHashMap<&str, usize> = FnvHashMap::default();
    let mut ends: FnvHashMap<u64, Vec<(usize, Pt)>> = FnvHashMap::default();
    for (i, w) in streets.iter().enumerate() {
        if let Some(name) = w.tags.get("name") {
            let first = *by_name.entry(name.as_str()).or_insert(i);
            join(&mut parent, i, first);
        }
        let n = w.nodes.len();
        for (end, next) in [(0, 1), (n - 1, n - 2)] {
            let away = unit(pt(&w.nodes[end]), pt(&w.nodes[next]));
            ends.entry(w.nodes[end].id).or_default().push((i, away));
        }
    }
    let mut meets: Vec<&Vec<(usize, Pt)>> = ends.values().collect();
    meets.sort_unstable_by_key(|m| m[0].0);
    for m in meets {
        for (k, &(i, a)) in m.iter().enumerate() {
            for &(j, b) in &m[k + 1..] {
                // A street running on leaves the shared node both ways.
                if i != j && a.0 * b.0 + a.1 * b.1 <= -STRAIGHT_ON {
                    join(&mut parent, i, j);
                }
            }
        }
    }
    let overall = |w: &ProcessedWay| unit(pt(&w.nodes[0]), pt(&w.nodes[w.nodes.len() - 1]));
    (0..streets.len())
        .map(|i| {
            let r = root(&mut parent, i);
            let (a, b) = (overall(streets[i]), overall(streets[r]));
            (streets[r].id, a.0 * b.0 + a.1 * b.1 < 0.0)
        })
        .collect()
}

struct Fronting<'a> {
    id: u64,
    nodes: &'a [ProcessedNode],
    bbox: [f64; 4],
    street: u64,
    road: Road,
    frontage: Frontage,
    centre: Pt,
    /// The street's direction where the building fronts it.
    dir: Pt,
}

impl RowRuns {
    pub fn get(&self, id: u64) -> Option<RunId> {
        let &(run, slot, frontage) = self.by_way.get(&id)?;
        let r = self.runs[run as usize];
        Some(RunId {
            street: r.street,
            run: r.run,
            cluster: r.cluster,
            slot,
            road: r.road,
            frontage,
        })
    }

    /// In One World each building rolls alone, so the pieces either side of a seam agree.
    pub fn build(
        elements: &[ProcessedElement],
        xzbbox: &crate::coordinate_system::cartesian::XZBBox,
        scale: f64,
        one_world: bool,
    ) -> Self {
        use rayon::prelude::*;
        let mut streets: Vec<&ProcessedWay> = elements
            .iter()
            .filter_map(|e| match e {
                ProcessedElement::Way(w)
                    if w.nodes.len() >= 2 && street_class(&w.tags).is_some() =>
                {
                    Some(w)
                }
                _ => None,
            })
            .collect();
        streets.sort_unstable_by_key(|w| w.id);
        streets.dedup_by_key(|w| w.id);
        if streets.is_empty() {
            return Self::default();
        }
        let groups = street_groups(&streets);
        // Street segments, each run the way its street runs: street index, ends.
        let mut segs: Vec<(u32, Pt, Pt)> = Vec::new();
        for (i, w) in streets.iter().enumerate() {
            for p in w.nodes.windows(2) {
                let (a, b) = if groups[i].1 {
                    (pt(&p[1]), pt(&p[0]))
                } else {
                    (pt(&p[0]), pt(&p[1]))
                };
                if a != b {
                    segs.push((i as u32, a, b));
                }
            }
        }
        let mut seg_grid: FnvHashMap<(i32, i32), Vec<u32>> = FnvHashMap::default();
        for (i, s) in segs.iter().enumerate() {
            let bbox = [
                s.1 .0.min(s.2 .0),
                s.1 .1.min(s.2 .1),
                s.1 .0.max(s.2 .0),
                s.1 .1.max(s.2 .1),
            ];
            for cell in cells_of(bbox, 0.0) {
                seg_grid.entry(cell).or_default().push(i as u32);
            }
        }
        let reach = STREET_REACH_M * scale;
        let (min_area, max_area) = (10.0 * scale * scale, 1500.0 * scale * scale);
        // Relation buildings, under the ids and tags their rings are built with.
        let relation_ways: Vec<ProcessedWay> = elements
            .iter()
            .filter_map(|e| match e {
                ProcessedElement::Relation(r) if r.tags.contains_key("building") => Some(r),
                _ => None,
            })
            .flat_map(|r| {
                relation_outer_rings(r, xzbbox)
                    .into_iter()
                    .map(|(id, nodes)| ProcessedWay {
                        id,
                        tags: r.tags.clone(),
                        nodes,
                    })
            })
            .collect();
        let mut ways: Vec<&ProcessedWay> = elements
            .iter()
            .filter_map(|e| match e {
                ProcessedElement::Way(w)
                    if w.nodes.first().map(|n| n.id) == w.nodes.last().map(|n| n.id) =>
                {
                    Some(w)
                }
                _ => None,
            })
            .chain(&relation_ways)
            .filter(|w| {
                w.nodes.len() >= 4
                    && w.tags.contains_key("building")
                    && !w.tags.contains_key("building:part")
                    && !is_underground_building(&w.tags)
                    && (min_area..=max_area).contains(&ring_area_blocks(&w.nodes))
            })
            .collect();
        ways.sort_unstable_by_key(|w| w.id);
        ways.dedup_by_key(|w| w.id);
        // Each building's nearest street and the side of it.
        let fronting: Vec<Fronting> = ways
            .par_iter()
            .filter_map(|w| {
                let bbox = w
                    .nodes
                    .iter()
                    .map(pt)
                    .fold([f64::MAX, f64::MAX, f64::MIN, f64::MIN], |b, p| {
                        [b[0].min(p.0), b[1].min(p.1), b[2].max(p.0), b[3].max(p.1)]
                    });
                let mut near: Vec<u32> = cells_of(bbox, reach)
                    .filter_map(|c| seg_grid.get(&c))
                    .flatten()
                    .copied()
                    .collect();
                near.sort_unstable();
                near.dedup();
                let (dist, i) = near
                    .iter()
                    .map(|&i| {
                        let s = &segs[i as usize];
                        let d = w
                            .nodes
                            .windows(2)
                            .map(|e| seg_seg(pt(&e[0]), pt(&e[1]), s.1, s.2))
                            .fold(f64::MAX, f64::min);
                        (d, i)
                    })
                    .min_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)))?;
                if dist > reach {
                    return None;
                }
                let (street, a, b) = segs[i as usize];
                let n = (w.nodes.len() - 1) as f64;
                let centre = w.nodes[1..]
                    .iter()
                    .map(pt)
                    .fold((0.0, 0.0), |c, p| (c.0 + p.0 / n, c.1 + p.1 / n));
                let side = (b.0 - a.0) * (centre.1 - a.1) - (b.1 - a.1) * (centre.0 - a.0) >= 0.0;
                Some(Fronting {
                    id: w.id,
                    nodes: &w.nodes,
                    bbox,
                    street: mix(groups[street as usize].0, u64::from(side)),
                    road: street_class(&streets[street as usize].tags).unwrap_or(Road::Local),
                    frontage: frontage_of(&streets[street as usize].tags),
                    centre,
                    dir: unit(a, b),
                })
            })
            .collect();
        let mut out = Self::default();
        if one_world {
            for f in &fronting {
                out.by_way
                    .insert(f.id, (out.runs.len() as u32, 0, f.frontage));
                out.runs.push(RunInfo {
                    street: None,
                    run: mix(f.id, 0x501E),
                    cluster: mix(f.id, 0xC1),
                    road: f.road,
                });
            }
            return out;
        }
        // Attached clusters along one side of one street.
        let mut parent: Vec<usize> = (0..fronting.len()).collect();
        let mut grid: FnvHashMap<(i32, i32), Vec<usize>> = FnvHashMap::default();
        for (i, f) in fronting.iter().enumerate() {
            for cell in cells_of(f.bbox, 0.0) {
                grid.entry(cell).or_default().push(i);
            }
        }
        let pairs: Vec<(usize, usize)> = (0..fronting.len())
            .into_par_iter()
            .flat_map_iter(|i| {
                let a = &fronting[i];
                let mut near: Vec<usize> = cells_of(a.bbox, ATTACHED_GAP)
                    .filter_map(|c| grid.get(&c))
                    .flatten()
                    .copied()
                    .filter(|&j| j > i && fronting[j].street == a.street)
                    .collect();
                near.sort_unstable();
                near.dedup();
                near.into_iter()
                    .filter(|&j| {
                        let b = &fronting[j];
                        b.bbox[0] <= a.bbox[2] + ATTACHED_GAP
                            && a.bbox[0] <= b.bbox[2] + ATTACHED_GAP
                            && b.bbox[1] <= a.bbox[3] + ATTACHED_GAP
                            && a.bbox[1] <= b.bbox[3] + ATTACHED_GAP
                            && ring_ring(a.nodes, b.nodes) <= ATTACHED_GAP
                    })
                    .map(move |j| (i, j))
                    .collect::<Vec<_>>()
            })
            .collect();
        for (i, j) in pairs {
            join(&mut parent, i, j);
        }
        let mut clusters: FnvHashMap<usize, Vec<usize>> = FnvHashMap::default();
        for i in 0..fronting.len() {
            let r = root(&mut parent, i);
            clusters.entry(r).or_default().push(i);
        }
        let mut roots: Vec<usize> = clusters.keys().copied().collect();
        roots.sort_unstable();
        // A long cluster splits into even runs, counted so rounding never moves a split.
        for r in roots {
            let members = clusters.get_mut(&r).unwrap();
            let lowest = *members.iter().min_by_key(|&&m| fronting[m].id).unwrap();
            let d = fronting[lowest].dir;
            let along = |m: usize| fronting[m].centre.0 * d.0 + fronting[m].centre.1 * d.1;
            members.sort_by(|&a, &b| {
                along(a)
                    .total_cmp(&along(b))
                    .then(fronting[a].id.cmp(&fronting[b].id))
            });
            let street = fronting[lowest].street;
            let cluster = mix(street, fronting[lowest].id ^ 0xC1);
            let size = members.len().div_ceil(members.len().div_ceil(RUN_HOUSES));
            for (k, chunk) in members.chunks(size).enumerate() {
                let first = chunk.iter().map(|&m| fronting[m].id).min().unwrap_or(0);
                let index = out.runs.len() as u32;
                out.runs.push(RunInfo {
                    street: Some(street),
                    run: mix(street, first),
                    cluster,
                    road: chunk
                        .iter()
                        .map(|&m| fronting[m].road)
                        .max()
                        .unwrap_or(Road::Local),
                });
                for (i, &m) in chunk.iter().enumerate() {
                    out.by_way.insert(
                        fronting[m].id,
                        (index, (k * size + i) as u32, fronting[m].frontage),
                    );
                }
            }
        }
        out
    }
}

/// An empty `RowRuns`, for contexts without one.
#[cfg(test)]
pub(crate) fn no_row_runs() -> &'static RowRuns {
    static EMPTY: std::sync::OnceLock<RowRuns> = std::sync::OnceLock::new();
    EMPTY.get_or_init(RowRuns::default)
}

/// One projecting bay: wall columns `from..=to` of one straight run, and its rows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Bay {
    run: usize,
    from: i32,
    to: i32,
    /// First and last wall row it covers.
    bottom: i32,
    top: i32,
    reach: BayReach,
}

/// Columns of one run in order along it, one per position.
fn run_columns(columns: &[WallColumn], run: usize) -> Vec<WallColumn> {
    let mut out: Vec<WallColumn> = columns.iter().filter(|c| c.run == run).copied().collect();
    out.sort_by_key(|c| c.pos);
    out.dedup_by_key(|c| c.pos);
    out
}

/// The run of the front segment.
fn front_run(columns: &[WallColumn], facade: &FacadePlan) -> Option<usize> {
    facade
        .front_segment
        .and_then(|f| columns.iter().find(|c| c.seg == f))
        .map(|c| c.run)
}

/// Bays of the street front clear of the door: from the ground behind a garden, else on corbels.
pub(super) fn plan_bays(
    editor: &WorldEditor,
    element: &ProcessedWay,
    config: &BuildingConfig,
    facade: &FacadePlan,
    road_mask: &CoordinateBitmap,
    footprints: &CoordinateBitmap,
    passages: &CoordinateBitmap,
) -> Vec<Bay> {
    let Some(reach) = config.row.and_then(|k| k.bays) else {
        return Vec::new();
    };
    // A fire escape takes the front instead.
    if !config.punched_windows() || config.fire_escape {
        return Vec::new();
    }
    let columns = facade_columns(&element.nodes, config);
    let Some(run) = front_run(&columns, facade) else {
        return Vec::new();
    };
    let cols = run_columns(&columns, run);
    let len = cols.len() as i32;
    if len < 6 || cols.iter().any(|c| c.stepped || c.normal == (0, 0)) {
        return Vec::new();
    }
    let n = cols[0].normal;
    // A bay may stand against the party line at either end of the front.
    let clear = |c: &WallColumn| {
        let out = [(c.x + n.0, c.z + n.1), (c.x + 2 * n.0, c.z + 2 * n.1)];
        (!facade.is_party(c.x, c.z) || c.pos == 0 || c.pos == len - 1)
            && !passages.contains(c.x, c.z)
            && out
                .iter()
                .all(|&(x, z)| !editor.on_carriageway(x, z) && !footprints.contains(x, z))
    };
    let doors: Vec<i32> = cols
        .iter()
        .filter(|c| facade.is_door(c.x, c.z))
        .map(|c| c.pos)
        .collect();
    // Window spans: (from, to) with a pier either side.
    let mut spans: Vec<(i32, i32)> = Vec::new();
    for c in &cols {
        if let BaySlot::Window { k: 0, width, .. } = c.slot() {
            let (from, to) = (c.pos - 1, c.pos + width);
            if width >= 2 && from >= 0 && to < len {
                spans.push((from, to));
            }
        }
    }
    let door_gap = |&(from, to): &(i32, i32)| {
        doors
            .iter()
            .map(|&d| (from - d).max(d - to))
            .min()
            .unwrap_or(i32::MAX)
    };
    // Open to the street either side too: never in the corner of a wing.
    let t = (cols[1].x - cols[0].x, cols[1].z - cols[0].z);
    let open_beside = |&(from, to): &(i32, i32)| {
        let (a, b) = (cols[from as usize], cols[to as usize]);
        [(a.x - t.0, a.z - t.1), (b.x + t.0, b.z + t.1)]
            .iter()
            .all(|&(x, z)| !footprints.contains(x + n.0, z + n.1))
    };
    spans.retain(|s| {
        door_gap(s) >= 3 && open_beside(s) && cols[s.0 as usize..=s.1 as usize].iter().all(&clear)
    });
    spans.sort_by_key(|s| std::cmp::Reverse((door_gap(s).min(64), s.0)));
    // One bay, or on a long front a pair mirrored about its middle.
    let mut chosen: Vec<(i32, i32)> = Vec::new();
    if len >= 14 {
        let mut by_pos = spans.clone();
        by_pos.sort_unstable();
        'pair: for (i, &a) in by_pos.iter().enumerate() {
            for &b in by_pos[i + 1..].iter().rev() {
                if b.0 > a.1 + 2 && (a.0 - (len - 1 - b.1)).abs() <= 1 {
                    chosen = vec![a, b];
                    break 'pair;
                }
            }
        }
    }
    if chosen.is_empty() {
        chosen.extend(spans.first());
    }
    let gft = config.ground_floor_top();
    let top_h = config.start_y_offset + config.building_height;
    let shop = config.shopfront_column(cols[0].facade(facade));
    // Over a sidewalk a bay starts at the first floor.
    let set_back = chosen.iter().all(|&(from, to)| {
        cols[from as usize..=to as usize]
            .iter()
            .all(|c| !road_mask.contains(c.x + n.0, c.z + n.1))
    });
    let from_ground = set_back && !shop && config.ground == GroundFloor::Plain;
    let bottom = if from_ground {
        config.start_y_offset + 1
    } else {
        gft + 1
    };
    let top = match reach {
        BayReach::Full => top_h,
        BayReach::TwoStoreys => (gft + config.floor_cycle).min(top_h - 1),
    };
    // Two storeys at least, or it is a box stuck on the wall.
    if top - bottom + 1 < 2 * config.floor_cycle || (reach == BayReach::TwoStoreys && !from_ground)
    {
        return Vec::new();
    }
    // Glass on every storey and over half its face, or from the street it reads as a box.
    let storeys_glazed = |&(from, _): &(i32, i32)| {
        let col = cols[from as usize + 1].facade(facade);
        let mut h = bottom;
        while h <= top {
            let storey_top = (h + config.floor_cycle - 1).min(top);
            if !(h..=storey_top).any(|y| glazed_at(y, config, col)) {
                return false;
            }
            h = storey_top + 1;
        }
        let from = bottom.max(config.start_y_offset + config.base_course_rows() + 1);
        let glazed = (from..=top).filter(|&y| glazed_at(y, config, col)).count() as i32;
        2 * glazed > top - from
    };
    chosen.retain(storeys_glazed);
    chosen
        .into_iter()
        .map(|(from, to)| Bay {
            run,
            from,
            to,
            bottom,
            top,
            reach,
        })
        .collect()
}

/// Marks the wall columns behind the bays, which every other facade pass leaves alone.
pub(super) fn mark_bays(
    element: &ProcessedWay,
    config: &BuildingConfig,
    facade: &mut FacadePlan,
    bays: &[Bay],
) {
    let columns = facade_columns(&element.nodes, config);
    for bay in bays {
        for c in columns.iter().filter(|c| c.run == bay.run) {
            if (bay.from..=bay.to).contains(&c.pos) {
                facade.bay_columns.insert((c.x, c.z));
            }
        }
    }
}

/// Cells of a ring one block round a bay at one row, each with the facing its stair takes.
fn ring_cells(
    cols: &[WallColumn],
    bay: &Bay,
    out: i32,
    facade: &FacadePlan,
) -> Vec<((i32, i32), &'static str)> {
    let n = cols[0].normal;
    let along = |p: i32| cols.get(p as usize).map(|c| (c.x, c.z));
    let (Some(a), Some(b)) = (along(bay.from), along(bay.to)) else {
        return Vec::new();
    };
    let t = ((b.0 - a.0).signum(), (b.1 - a.1).signum());
    let front = facing_for_normal(n.0, n.1);
    let mut cells = Vec::new();
    for p in bay.from..=bay.to {
        if let Some((x, z)) = along(p) {
            cells.push(((x + n.0 * (out + 1), z + n.1 * (out + 1)), front));
        }
    }
    for (end, dir, beside) in [(a, (-t.0, -t.1), bay.from - 1), (b, t, bay.to + 1)] {
        if cols
            .get(beside as usize)
            .filter(|_| beside >= 0)
            .is_none_or(|c| facade.is_party(c.x, c.z))
        {
            continue;
        }
        let side = facing_for_normal(dir.0, dir.1);
        for d in 1..=out + 1 {
            cells.push(((end.0 + dir.0 + n.0 * d, end.1 + dir.1 + n.1 * d), side));
        }
    }
    cells
}

/// Builds the bays: piers and glass a block out, corbels under a raised one, a cap on a short one.
pub(super) fn build_bays(
    editor: &mut WorldEditor,
    element: &ProcessedWay,
    config: &BuildingConfig,
    facade: &FacadePlan,
    bays: &[Bay],
) {
    if config.row.is_none() {
        return;
    }
    let abs = config.abs_terrain_offset;
    let columns = facade_columns(&element.nodes, config);
    let base = config.base_course_block.unwrap_or(STONE_BRICKS);
    let mut placed: Vec<(i32, i32, i32)> = Vec::new();
    for bay in bays {
        let cols = run_columns(&columns, bay.run);
        let n = cols[0].normal;
        let outward = facing_for_normal(n.0, n.1);
        for p in bay.from..=bay.to {
            let c = cols[p as usize];
            let col = c.facade(facade);
            let (bx, bz) = (c.x + n.0, c.z + n.1);
            let end = p == bay.from || p == bay.to;
            // A bay on the ground stands on the plinth, down to the terrain.
            if bay.bottom == config.start_y_offset + 1 {
                let descent = feature_descent(editor, config, c.x, c.z, bx, bz);
                for h in (config.start_y_offset + 1 - descent)..=config.start_y_offset {
                    editor.set_block_absolute(base, bx, h + abs, bz, None, Some(&[]));
                }
            }
            for h in bay.bottom..=bay.top {
                let glazed = !end && glazed_at(h, config, col);
                let plinth = bay.bottom == config.start_y_offset + 1
                    && h <= config.start_y_offset + config.base_course_rows()
                    && !glazed;
                let block = if plinth {
                    base
                } else if end {
                    config.trim_block
                } else if glazed {
                    config.window_block
                } else {
                    config.wall_block
                };
                editor.set_block_absolute(block, bx, h + abs, bz, None, Some(&[]));
                if glazed {
                    // The room opens into the bay.
                    editor.set_block_absolute(AIR, c.x, h + abs, c.z, None, Some(&[]));
                    let inner = (c.x - n.0, c.z - n.1);
                    if editor
                        .get_block_absolute(inner.0, h + abs, inner.1)
                        .is_some_and(|b| b == config.window_block || b == GLASS)
                    {
                        editor.set_block_absolute(AIR, inner.0, h + abs, inner.1, None, Some(&[]));
                    }
                }
            }
            if bay.bottom > config.start_y_offset + 1 {
                // Corbels carry a bay that starts above the ground.
                let corbel = upside_down_stair(trim_stair(config.trim_block), outward);
                editor.set_block_with_properties_absolute(
                    corbel,
                    bx,
                    bay.bottom - 1 + abs,
                    bz,
                    Some(&[AIR]),
                    None,
                );
                placed.push((bx, bay.bottom - 1 + abs, bz));
            }
        }
        if bay.reach == BayReach::TwoStoreys {
            // A sloping cap in the trim stone, high against the wall.
            let slope = create_stair_with_properties(
                trim_stair(config.trim_block),
                stair_facing_toward(-n.0, -n.1),
                StairShape::Straight,
            );
            for p in bay.from..=bay.to {
                let c = cols[p as usize];
                editor.set_block_with_properties_absolute(
                    slope.clone(),
                    c.x + n.0,
                    bay.top + 1 + abs,
                    c.z + n.1,
                    Some(&[AIR]),
                    None,
                );
            }
        }
    }
    settle_stair_corners(editor, &placed);
}

/// Runs the cornice round the bays that reach the top, capped in trim slabs under no eave.
pub(super) fn crown_bays(
    editor: &mut WorldEditor,
    element: &ProcessedWay,
    config: &BuildingConfig,
    facade: &FacadePlan,
    bays: &[Bay],
    sloped: bool,
) {
    let abs = config.abs_terrain_offset;
    let columns = facade_columns(&element.nodes, config);
    let stair = trim_stair(config.trim_block);
    let cap = rooftops::bottom_slab(trim_slab(config.trim_block));
    let mut placed: Vec<(i32, i32, i32)> = Vec::new();
    for bay in bays.iter().filter(|b| b.reach == BayReach::Full) {
        let cols = run_columns(&columns, bay.run);
        let n = cols[0].normal;
        let h = bay.top;
        for ((x, z), facing) in ring_cells(&cols, bay, 1, facade) {
            editor.set_block_with_properties_absolute(
                upside_down_stair(stair, facing),
                x,
                h + abs,
                z,
                Some(&[AIR]),
                None,
            );
            placed.push((x, h + abs, z));
            if !sloped {
                editor.set_block_with_properties_absolute(
                    cap.clone(),
                    x,
                    h + 1 + abs,
                    z,
                    Some(&[AIR]),
                    None,
                );
            }
        }
        for p in (bay.from..=bay.to).filter(|_| !sloped) {
            let c = cols[p as usize];
            editor.set_block_with_properties_absolute(
                cap.clone(),
                c.x + n.0,
                h + 1 + abs,
                c.z + n.1,
                Some(&[AIR]),
                None,
            );
        }
    }
    settle_stair_corners(editor, &placed);
}

/// The stair facing whose high side is toward (dx, dz).
fn stair_facing_toward(dx: i32, dz: i32) -> StairFacing {
    match (dx, dz) {
        (1, _) => StairFacing::East,
        (-1, _) => StairFacing::West,
        (_, 1) => StairFacing::South,
        _ => StairFacing::North,
    }
}

/// Whether a side wall beside the front stands free, where a false front would end in mid-air.
pub(super) fn free_corner(
    element: &ProcessedWay,
    config: &BuildingConfig,
    facade: &FacadePlan,
    footprints: &CoordinateBitmap,
) -> bool {
    let columns = facade_columns(&element.nodes, config);
    let runs = columns.iter().map(|c| c.run + 1).max().unwrap_or(0);
    let Some(front) = front_run(&columns, facade) else {
        return true;
    };
    if runs < 2 {
        return true;
    }
    let next = (front + 1) % runs;
    let prev = (front + runs - 1) % runs;
    let prev_len = run_columns(&columns, prev).len() as i32;
    columns.iter().any(|c| {
        ((c.run == next && c.pos <= 1) || (c.run == prev && c.pos >= prev_len - 2))
            && !facade.is_party(c.x, c.z)
            && !footprints.contains(c.x + c.normal.0, c.z + c.normal.1)
    })
}

/// Columns a false front raises: a flat-roofed front between neighbours, lot line to lot line.
pub(super) fn plan_false_front(
    element: &ProcessedWay,
    config: &BuildingConfig,
    facade: &FacadePlan,
    footprints: &CoordinateBitmap,
    sloped: bool,
) -> Vec<(i32, i32)> {
    if sloped || !config.row.is_some_and(|k| k.false_front) {
        return Vec::new();
    }
    let columns = facade_columns(&element.nodes, config);
    let Some(run) = front_run(&columns, facade) else {
        return Vec::new();
    };
    let cols = run_columns(&columns, run);
    let len = cols.len() as i32;
    if len < 5
        || cols.iter().any(|c| c.stepped || c.normal == (0, 0))
        || free_corner(element, config, facade, footprints)
    {
        return Vec::new();
    }
    cols.iter()
        .filter(|c| !facade.is_party(c.x, c.z) || c.pos == 0 || c.pos == len - 1)
        .map(|c| (c.x, c.z))
        .collect()
}

/// Raises the planned false front two rows over the roof to a cornice on brackets.
pub(super) fn false_front(
    editor: &mut WorldEditor,
    element: &ProcessedWay,
    config: &BuildingConfig,
    facade: &FacadePlan,
) {
    if facade.false_front_columns.is_empty() {
        return;
    }
    let abs = config.abs_terrain_offset;
    let top = config.start_y_offset + config.building_height + 3;
    let columns = facade_columns(&element.nodes, config);
    let Some(run) = front_run(&columns, facade) else {
        return;
    };
    let cols = run_columns(&columns, run);
    let len = cols.len() as i32;
    let stair = trim_stair(config.trim_block);
    let cap = rooftops::bottom_slab(trim_slab(config.trim_block));
    let mut placed: Vec<(i32, i32, i32)> = Vec::new();
    for c in cols.iter().filter(|c| facade.is_false_front(c.x, c.z)) {
        let n = c.normal;
        for h in (top - 1)..=top {
            editor.set_block_absolute(config.wall_block, c.x, h + abs, c.z, None, Some(&[]));
        }
        let (fx, fz) = (c.x + n.0, c.z + n.1);
        let facing = facing_for_normal(n.0, n.1);
        // Brackets every other block, clear of the ends.
        if c.pos > 0 && c.pos < len - 1 && c.pos % 2 == 1 {
            editor.set_block_with_properties_absolute(
                upside_down_stair(stair, facing),
                fx,
                top - 1 + abs,
                fz,
                Some(&[AIR]),
                None,
            );
            placed.push((fx, top - 1 + abs, fz));
        }
        editor.set_block_with_properties_absolute(
            upside_down_stair(stair, facing),
            fx,
            top + abs,
            fz,
            Some(&[AIR]),
            None,
        );
        placed.push((fx, top + abs, fz));
        for (x, z) in [(c.x, c.z), (fx, fz)] {
            editor.set_block_with_properties_absolute(
                cap.clone(),
                x,
                top + 1 + abs,
                z,
                None,
                Some(&[]),
            );
        }
    }
    settle_stair_corners(editor, &placed);
}

/// Street windows two wide or more a kit hoods, a pier either side, clear of bays and ends.
fn head_spans(
    element: &ProcessedWay,
    config: &BuildingConfig,
    facade: &FacadePlan,
    passages: &CoordinateBitmap,
) -> Vec<(WallColumn, Vec<WallColumn>)> {
    if !config.row.is_some_and(|k| k.heads) {
        return Vec::new();
    }
    let columns = facade_columns(&element.nodes, config);
    let runs = columns.iter().map(|c| c.run + 1).max().unwrap_or(0);
    let mut out = Vec::new();
    for r in 0..runs {
        let cols = run_columns(&columns, r);
        let len = cols.len() as i32;
        for c in &cols {
            let BaySlot::Window { k: 0, width, .. } = c.slot() else {
                continue;
            };
            let (from, to) = (c.pos - 1, c.pos + width);
            if width < 2 || from < 1 || to > len - 2 {
                continue;
            }
            let span = &cols[from as usize..=to as usize];
            if span.iter().any(|w| {
                !street_segment(facade, w.seg)
                    || w.stepped
                    || facade.is_bay(w.x, w.z)
                    || facade.is_door(w.x, w.z)
                    || front_blocked(w, config, passages, facade, None)
            }) || [cols[(from - 1) as usize], cols[(to + 1) as usize]]
                .iter()
                .any(|w| facade.is_bay(w.x, w.z))
            {
                continue;
            }
            out.push((*c, span.to_vec()));
        }
    }
    out
}

/// A trim stair hood a pier wider than each planned window, whole or not at all, above any shop.
pub(super) fn window_heads(
    editor: &mut WorldEditor,
    element: &ProcessedWay,
    config: &BuildingConfig,
    facade: &FacadePlan,
    passages: &CoordinateBitmap,
) {
    let abs = config.abs_terrain_offset;
    let top_h = config.start_y_offset + config.building_height;
    let stair = trim_stair(config.trim_block);
    let mut placed: Vec<(i32, i32, i32)> = Vec::new();
    for (c, span) in head_spans(element, config, facade, passages) {
        let col = c.facade(facade);
        let from = if config.shopfront_column(col) {
            config.lobby_top() + 2
        } else {
            (config.ground_floor_top() + 2).min(config.start_y_offset + 3)
        };
        let facing = facing_for_normal(c.normal.0, c.normal.1);
        let cells: Vec<(i32, i32)> = span
            .iter()
            .map(|w| (w.x + w.normal.0, w.z + w.normal.1))
            .collect();
        for h in from..=top_h {
            if !(glazed_at(h - 1, config, col)
                && !glazed_at(h, config, col)
                && !glazed_at(h + 1, config, col))
            {
                continue;
            }
            // Main's own hood is the same stair; anything else keeps the window as main built it.
            if cells.iter().any(|&(x, z)| {
                editor
                    .get_block_absolute(x, h + abs, z)
                    .is_some_and(|b| b != AIR && b != stair)
            }) {
                continue;
            }
            for &(x, z) in &cells {
                editor.set_block_with_properties_absolute(
                    upside_down_stair(stair, facing),
                    x,
                    h + abs,
                    z,
                    Some(&[AIR, stair]),
                    None,
                );
                placed.push((x, h + abs, z));
            }
        }
    }
    settle_stair_corners(editor, &placed);
}

/// Whether a painted row house paints its door crimson, as nearly half of them do.
pub(super) fn painted_door(config: &BuildingConfig, seed: u64) -> bool {
    config.row.is_some_and(|k| k.painted)
        && element_rng(seed ^ 0x2085_4A11_0000_0003).random_bool(0.45)
}

/// Whether the kit is a Main Street block's.
pub(super) fn main_street(config: &BuildingConfig) -> bool {
    config.row.is_some_and(|k| k.tradition.is_none())
}

/// What closes a front garden on the sidewalk.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Boundary {
    Open,
    /// Iron bars between piers.
    Railing,
    /// A low wall of this wall block.
    LowWall(Block),
}

fn boundary_for(tradition: Tradition, painted: bool) -> Boundary {
    match tradition {
        Tradition::EasternRow | Tradition::Greystone | Tradition::BayAndGable => Boundary::Railing,
        Tradition::Terrace | Tradition::PaintedTerrace if painted => {
            Boundary::LowWall(SANDSTONE_WALL)
        }
        Tradition::Terrace | Tradition::PaintedTerrace => Boundary::LowWall(STONE_BRICK_WALL),
        // A Victorian of the West sits behind its steps, unfenced.
        Tradition::Painted => Boundary::Open,
    }
}

/// The piers of a railing, in the house's own material.
fn railing_pier(wall: Block) -> Block {
    match wall {
        SANDSTONE | SMOOTH_SANDSTONE | CUT_SANDSTONE => SANDSTONE_WALL,
        BRICK | TERRACOTTA | RED_TERRACOTTA | ORANGE_TERRACOTTA | BROWN_TERRACOTTA | MUD_BRICKS => {
            BRICK_WALL
        }
        _ => STONE_BRICK_WALL,
    }
}

/// Front gardens before a house set back from the sidewalk, fenced on across the lot lines.
#[allow(clippy::too_many_arguments)]
pub(super) fn front_gardens(
    editor: &mut WorldEditor,
    element: &ProcessedWay,
    config: &BuildingConfig,
    facade: &FacadePlan,
    road_mask: &CoordinateBitmap,
    footprints: &CoordinateBitmap,
    passages: &CoordinateBitmap,
) {
    let Some(tradition) = config.row.filter(|k| k.garden).and_then(|k| k.tradition) else {
        return;
    };
    // A shop opens onto the sidewalk.
    if config.ground != GroundFloor::Plain {
        return;
    }
    let boundary = boundary_for(tradition, config.row.is_some_and(|k| k.painted));
    let columns = facade_columns(&element.nodes, config);
    let runs = columns.iter().map(|c| c.run + 1).max().unwrap_or(0);
    let free = |editor: &WorldEditor, x: i32, z: i32| {
        !road_mask.contains(x, z)
            && !footprints.contains(x, z)
            && !passages.contains(x, z)
            && !editor.on_carriageway(x, z)
            && !editor.on_sunk_street(x, z)
    };
    let mut fence: Vec<(i32, i32)> = Vec::new();
    let mut lot_lines: FnvHashSet<(i32, i32)> = FnvHashSet::default();
    for r in 0..runs {
        let cols = run_columns(&columns, r);
        if cols.len() < 4 || !street_segment(facade, cols[cols.len() / 2].seg) {
            continue;
        }
        let n = cols[0].normal;
        if n == (0, 0) || cols.iter().any(|c| c.stepped) {
            continue;
        }
        let len = cols.len() as i32;
        // The party columns at either end are the lot lines, shared with the next garden.
        let lot_line =
            |c: &WallColumn| facade.is_party(c.x, c.z) && (c.pos == 0 || c.pos == len - 1);
        let reach = |editor: &WorldEditor, c: &WallColumn| {
            (1..=6)
                .take_while(|&d| free(editor, c.x + n.0 * d, c.z + n.1 * d))
                .count() as i32
        };
        // One depth for every garden, so neighbouring fences run in one line.
        let depth = 3;
        if cols
            .iter()
            .any(|c| !facade.is_party(c.x, c.z) && reach(editor, c) < depth)
        {
            continue;
        }
        for c in cols
            .iter()
            .filter(|c| !facade.is_party(c.x, c.z) || lot_line(c))
        {
            let shared = lot_line(c);
            if shared && reach(editor, c) < depth {
                continue;
            }
            let on_path = facade.is_door(c.x, c.z);
            for d in 1..=depth {
                let (x, z) = (c.x + n.0 * d, c.z + n.1 * d);
                let surface = if on_path { SMOOTH_STONE } else { GRASS_BLOCK };
                editor.set_block(surface, x, 0, z, None, None);
                if d == depth && boundary != Boundary::Open && !on_path {
                    fence.push((x, z));
                    if shared {
                        lot_lines.insert((x, z));
                    }
                    continue;
                }
                // The lot line takes lawn alone, the same from either house.
                if on_path
                    || shared
                    || editor.block_exists_absolute(x, editor.get_absolute_y(x, 1, z), z)
                {
                    continue;
                }
                if d == 1 && c.pos % 3 == 1 {
                    let leaves = if rooftops::hash2(config.style_seed, x, z).is_multiple_of(3) {
                        FLOWERING_AZALEA_LEAVES
                    } else {
                        AZALEA_LEAVES
                    };
                    editor.set_block(leaves, x, 1, z, None, None);
                } else if rooftops::hash2(config.style_seed ^ 0xF10, x, z).is_multiple_of(4) {
                    crate::ground_decoration::place_bed_flower(editor, x, z);
                }
            }
        }
    }
    // A fence runs three blocks at least between piers; the path is a gap between two.
    let fenced: FnvHashSet<(i32, i32)> = fence.iter().copied().collect();
    let mut seen: FnvHashSet<(i32, i32)> = FnvHashSet::default();
    for &start in &fence {
        if !seen.insert(start) {
            continue;
        }
        let mut run = vec![start];
        let mut i = 0;
        while i < run.len() {
            let (x, z) = run[i];
            for (dx, dz) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
                let c = (x + dx, z + dz);
                if fenced.contains(&c) && seen.insert(c) {
                    run.push(c);
                }
            }
            i += 1;
        }
        if run.len() < 3 {
            continue;
        }
        let in_run: FnvHashSet<(i32, i32)> = run.iter().copied().collect();
        for &(x, z) in &run {
            let y = editor.get_absolute_y(x, 1, z);
            let block = match boundary {
                Boundary::LowWall(wall) => wall,
                Boundary::Railing => {
                    let around = [(1, 0), (-1, 0), (0, 1), (0, -1)]
                        .iter()
                        .filter(|&&(dx, dz)| in_run.contains(&(x + dx, z + dz)))
                        .count();
                    // A pier on each lot line and at each end.
                    if around < 2 || lot_lines.contains(&(x, z)) {
                        railing_pier(config.own_wall())
                    } else {
                        IRON_BARS
                    }
                }
                Boundary::Open => continue,
            };
            crate::element_processing::connected_blocks::place_connected(editor, block, x, y, z);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn facts(place: Option<RowPlace>, region: BuildingRegion) -> KitFacts<'static> {
        KitFacts {
            row: RowFacts {
                place,
                region,
                category: BuildingCategory::Residential,
                building_type: "yes",
                era: ArchEra::Unknown,
                start_year: None,
                storeys: 3,
                attached: true,
                frontage_m: 8.0,
                depth_ratio: 2.3,
                footprint_m2: 150.0,
                ordinary: true,
                road: Road::Local,
                rolls: unplain(7),
                order: (1, 0),
            },
            wall: BRICK,
            dressed: true,
            has_windows: true,
            flat_roof: true,
            corner: false,
            shop: false,
            dressed_piers: false,
            bare_windows: false,
            bay_seen: None,
            parapet_seen: false,
        }
    }

    /// The rolls of the first seed from `seed` on whose run is not left plain.
    fn unplain(seed: u64) -> RunRolls {
        (seed..).map(RunRolls::draw).find(|r| !r.plain).unwrap()
    }

    fn with(f: KitFacts<'static>, edit: impl FnOnce(&mut RowFacts<'static>)) -> KitFacts<'static> {
        let mut f = f;
        edit(&mut f.row);
        f
    }

    #[test]
    fn row_traditions_stand_where_those_rows_are() {
        let tradition = |lat, lon| place_at(lat, lon).map(|p| p.tradition);
        assert_eq!(tradition(37.776, -122.433), Some(Tradition::Painted));
        assert_eq!(tradition(42.343, -71.073), Some(Tradition::EasternRow));
        assert_eq!(tradition(40.673, -73.977), Some(Tradition::EasternRow));
        assert_eq!(tradition(41.927, -87.705), Some(Tradition::Greystone));
        assert_eq!(tradition(43.666, -79.364), Some(Tradition::BayAndGable));
        assert_eq!(tradition(51.513, -0.203), Some(Tradition::PaintedTerrace));
        assert_eq!(tradition(53.48, -2.24), Some(Tradition::Terrace));
        assert_eq!(tradition(53.35, -6.26), Some(Tradition::Terrace));
        assert_eq!(tradition(53.27, -9.05), Some(Tradition::PaintedTerrace));
        assert_eq!(tradition(55.20, -6.25), Some(Tradition::PaintedTerrace));
        // Campbeltown on Kintyre is Scotland.
        assert_eq!(tradition(55.425, -5.605), Some(Tradition::Terrace));
        // The Sunset's stucco, the suburbs, Munich and Seattle have none.
        assert_eq!(tradition(37.755, -122.49), None);
        assert_eq!(tradition(38.978, -77.537), None);
        assert_eq!(tradition(48.149, 11.568), None);
        assert_eq!(tradition(47.623, -122.338), None);
    }

    #[test]
    fn only_old_ordinary_rows_take_a_kit() {
        let sf = place_at(37.776, -122.433);
        let na = BuildingRegion::NorthAmerica;
        assert!(row_kit(&facts(sf, na)).is_some_and(|k| k.tradition == Some(Tradition::Painted)));
        for era in [ArchEra::PostWarPanel, ArchEra::Contemporary] {
            assert!(row_kit(&with(facts(sf, na), |r| r.era = era)).is_none());
        }
        assert!(row_kit(&KitFacts {
            dressed: false,
            ..facts(sf, na)
        })
        .is_none());
        assert!(row_kit(&with(facts(sf, na), |r| r.ordinary = false)).is_none());
        assert!(row_kit(&with(facts(sf, na), |r| r.storeys = 7)).is_none());
        // A house on a main road stays as it was.
        assert!(row_kit(&with(facts(sf, na), |r| r.road = Road::Main)).is_none());
        // A detached house with a wide front is a suburban house, not a row.
        let detached = with(facts(sf, na), |r| {
            r.attached = false;
            r.frontage_m = 18.0;
        });
        assert!(row_kit(&detached).is_none());
        // A plain run stays as it was.
        let plain = (0..).map(RunRolls::draw).find(|r| r.plain).unwrap();
        assert!(row_kit(&with(facts(sf, na), |r| r.rolls = plain)).is_none());
        // No place: houses get nothing, a two-storey commercial row is Main Street.
        assert!(row_kit(&facts(None, na)).is_none());
        let shop = |f: &mut RowFacts| {
            f.category = BuildingCategory::Commercial;
            f.storeys = 2;
        };
        let main_st = with(facts(None, na), shop);
        assert!(row_kit(&main_st).is_some_and(|k| k.tradition.is_none() && !k.garden));
        // Main Street may run along a secondary road, never a primary one.
        assert!(row_kit(&with(with(facts(None, na), shop), |r| r.road = Road::Main)).is_some());
        assert!(row_kit(&with(with(facts(None, na), shop), |r| r.road = Road::Major)).is_none());
        // Its false fronts come at the same share as anywhere.
        let fronts: Vec<bool> = (0..400)
            .filter_map(|seed| {
                row_kit(&with(with(facts(None, na), shop), |r| {
                    r.rolls = RunRolls::draw(seed)
                }))
            })
            .map(|k| k.false_front)
            .collect();
        let share = fronts.iter().filter(|&&f| f).count() as f64 / fronts.len() as f64;
        assert!((0.35..0.65).contains(&share), "{share}");
        assert!(row_kit(&with(with(facts(None, na), shop), |r| r.storeys = 1)).is_none());
        assert!(row_kit(&with(with(facts(None, na), shop), |r| r.attached = false)).is_none());
        // A wide, shallow block is a modern shopping street, not an old shop lot.
        assert!(row_kit(&with(with(facts(None, na), shop), |r| r.depth_ratio = 1.0)).is_none());
        assert!(row_kit(&with(with(facts(None, na), shop), |r| r.frontage_m = 20.0)).is_none());
        assert!(row_kit(&facts(None, BuildingRegion::Europe)).is_none());
        let shop_in_europe = with(with(facts(None, na), shop), |r| {
            r.region = BuildingRegion::Europe
        });
        assert!(row_kit(&shop_in_europe).is_none());
    }

    #[test]
    fn british_terraces_need_a_victorian_date_or_a_terrace_tag() {
        let manchester = place_at(53.48, -2.24);
        let uk = BuildingRegion::Europe;
        let house = |f: &mut RowFacts| f.building_type = "house";
        // An undated estate stays as it is.
        assert!(row_kit(&with(facts(manchester, uk), house)).is_none());
        assert!(row_kit(&with(with(facts(manchester, uk), house), |r| {
            r.start_year = Some(1995)
        }))
        .is_none());
        assert!(row_kit(&with(with(facts(manchester, uk), house), |r| {
            r.start_year = Some(1885)
        }))
        .is_some());
        assert!(row_kit(&with(facts(manchester, uk), |r| r.building_type = "terrace")).is_some());
        // A terrace dated after the war is an estate too.
        assert!(row_kit(&with(facts(manchester, uk), |r| {
            r.building_type = "terrace";
            r.start_year = Some(1962);
        }))
        .is_none());
    }

    #[test]
    fn a_house_s_own_facts_only_filter_its_run_s_rolls() {
        let boston = place_at(42.343, -71.073);
        let na = BuildingRegion::NorthAmerica;
        let mut shared = 0;
        for seed in 0..300 {
            let rolls = RunRolls::draw(seed);
            // The houses of a run differ in width, height and corner, never in what was rolled.
            let houses = [
                with(facts(boston, na), |r| {
                    r.rolls = rolls;
                    r.frontage_m = 5.2;
                }),
                with(facts(boston, na), |r| {
                    r.rolls = rolls;
                    r.frontage_m = 7.5;
                    r.storeys = 5;
                }),
                KitFacts {
                    corner: true,
                    flat_roof: false,
                    ..with(facts(boston, na), |r| r.rolls = rolls)
                },
            ];
            let kits: Vec<Option<RowKit>> = houses.iter().map(row_kit).collect();
            assert!(kits.iter().all(Option::is_some) || kits.iter().all(Option::is_none));
            let Some(first) = kits[0] else {
                continue;
            };
            shared += 1;
            for kit in kits.iter().flatten() {
                assert_eq!(
                    (kit.heads, kit.courses, kit.garden),
                    (first.heads, first.courses, first.garden)
                );
            }
            // A bay is the run's wherever the front is wide enough and the house low enough.
            assert!(kits[0].unwrap().bays.is_none());
            assert_eq!(kits[2].unwrap().bays.is_some(), rolls.bay < 0.55);
        }
        assert!(shared > 150, "{shared} kits of 300 runs");
    }

    #[test]
    fn a_kit_carries_one_window_dressing_and_keeps_european_rows_flat_topped() {
        let london = place_at(51.513, -0.203);
        let boston = place_at(42.343, -71.073);
        for seed in 0..200 {
            for (place, region) in [
                (london, BuildingRegion::Europe),
                (boston, BuildingRegion::NorthAmerica),
            ] {
                let Some(kit) = row_kit(&with(facts(place, region), |r| {
                    r.rolls = RunRolls::draw(seed);
                    r.building_type = "terrace";
                })) else {
                    continue;
                };
                assert!(!(kit.heads && kit.courses));
                if region == BuildingRegion::Europe {
                    assert!(!kit.false_front);
                    assert_ne!(kit.bays, Some(BayReach::Full));
                }
            }
        }
        // Shutters or pilasters keep the front's own dressing.
        for seed in 0..200 {
            let kit = row_kit(&KitFacts {
                dressed_piers: true,
                ..with(facts(boston, BuildingRegion::NorthAmerica), |r| {
                    r.rolls = RunRolls::draw(seed)
                })
            });
            assert!(kit.is_none_or(|k| !k.heads));
        }
    }

    #[test]
    fn a_bay_label_takes_the_place_of_the_bay_roll() {
        let sf = place_at(37.776, -122.433);
        let kit = |seed: u64, seen: Option<bool>| {
            let own = with(facts(sf, BuildingRegion::NorthAmerica), |r| {
                r.rolls = RunRolls::draw(seed)
            });
            row_kit(&KitFacts {
                bay_seen: seen,
                ..own
            })
        };
        let (mut bayed, mut flat) = (0, 0);
        for seed in 0..200 {
            let Some(own) = kit(seed, None) else {
                // A run left as it was takes no bay from a label either.
                assert!(kit(seed, Some(true)).is_none(), "seed {seed}");
                continue;
            };
            bayed += usize::from(own.bays.is_some());
            flat += usize::from(own.bays.is_none());
            assert_eq!(kit(seed, Some(false)).unwrap().bays, None, "seed {seed}");
            let seen = kit(seed, Some(true)).unwrap().bays;
            assert_eq!(seen, Some(BayReach::Full), "seed {seed}");
        }
        assert!(
            bayed > 0 && flat > 0,
            "{bayed} bays rolled, {flat} flat fronts"
        );
        // A front under six metres and a place that builds no bays take none.
        let bays = |place, front: f64| {
            let own = with(facts(place, BuildingRegion::NorthAmerica), |r| {
                r.rolls = unplain(7);
                r.frontage_m = front;
            });
            row_kit(&KitFacts {
                bay_seen: Some(true),
                ..own
            })
            .and_then(|k| k.bays)
        };
        assert_eq!(bays(sf, 8.0), Some(BayReach::Full));
        assert_eq!(bays(sf, 5.5), None);
        assert_eq!(bays(place_at(43.666, -79.364), 8.0), None);
        assert_eq!(bays(None, 8.0), None);
    }

    #[test]
    fn a_parapet_label_raises_the_false_front_its_run_may_raise() {
        let sf = place_at(37.776, -122.433);
        let kit = |seed: u64, seen: bool, flat_roof: bool, corner: bool| {
            let own = with(facts(sf, BuildingRegion::NorthAmerica), |r| {
                r.rolls = RunRolls::draw(seed)
            });
            row_kit(&KitFacts {
                parapet_seen: seen,
                bay_seen: Some(false),
                flat_roof,
                corner,
                ..own
            })
        };
        let mut rolled = 0;
        for seed in 0..100 {
            let Some(own) = kit(seed, false, true, false) else {
                continue;
            };
            rolled += usize::from(own.false_front);
            assert!(kit(seed, true, true, false).unwrap().false_front);
            // Not over a pitched roof, nor round a corner.
            assert!(!kit(seed, true, false, false).unwrap().false_front);
            assert!(!kit(seed, true, true, true).unwrap().false_front);
        }
        assert!((1..75).contains(&rolled), "{rolled} false fronts rolled");
    }

    #[test]
    fn a_bay_label_shows_on_the_street_front() {
        let key = crate::building_values::BAY_WINDOWS;
        // A bay stands a block before the wall up two storeys, three columns wide at least.
        let bay = |id: u64, word: Option<&str>| {
            let mut tags = HOUSE.to_vec();
            tags.extend(word.map(|w| (key, w)));
            let sf = row_house(37.776, -122.433, id, 35, &tags, no_row_runs());
            let full = |x: i32| (6..12).all(|y| sf.get(&(x, y, 19)).is_some_and(|&b| b != AIR));
            (21..33).any(|x| (x..x + 3).all(full))
        };
        let (mut rolled, mut seen) = (0, 0);
        for id in 900..930u64 {
            rolled += usize::from(bay(id, None));
            seen += usize::from(bay(id, Some("one")));
            assert!(!bay(id, Some("none")), "way {id}: a bay on none");
            assert!(bay(id, Some("several")) == bay(id, Some("one")), "way {id}");
            assert!(
                bay(id, Some("two")) == bay(id, None),
                "way {id}: an unknown word read"
            );
        }
        assert!(seen > rolled, "{seen} bays on one, {rolled} rolled");
    }

    #[test]
    fn bare_windows_take_no_heads() {
        let boston = place_at(42.343, -71.073);
        let mut headed = 0;
        for seed in 0..200 {
            let own = with(facts(boston, BuildingRegion::NorthAmerica), |r| {
                r.rolls = RunRolls::draw(seed)
            });
            headed += usize::from(row_kit(&own).is_some_and(|k| k.heads));
            let bare = row_kit(&KitFacts {
                bare_windows: true,
                ..own
            });
            assert!(bare.is_none_or(|k| !k.heads), "seed {seed}");
        }
        assert!(headed > 0, "no heads on 200 Boston runs");
    }

    #[test]
    fn painted_walls_belong_to_painted_runs() {
        let na = BuildingRegion::NorthAmerica;
        let ctx = |lat, lon| {
            let f = facts(place_at(lat, lon), na);
            RoofContext {
                region: na,
                row: row_run(&f.row),
                ..RoofContext::default()
            }
        };
        let sf = ctx(37.776, -122.433);
        let traditional = Some(WallTypology::Traditional);
        let pool = painted_pool(&sf, BuildingCategory::Residential, traditional, 12);
        assert_eq!(pool, Some(PAINTED_ROW_WALLS));
        let kit = row_kit(&facts(place_at(37.776, -122.433), na)).unwrap();
        for typology in [Some(WallTypology::Modern), Some(WallTypology::Civic), None] {
            assert!(painted_pool(&sf, BuildingCategory::Residential, typology, 12).is_none());
        }
        for category in [BuildingCategory::Office, BuildingCategory::Commercial] {
            assert!(painted_pool(&sf, category, traditional, 12).is_none());
        }
        assert!(painted_pool(&sf, BuildingCategory::Residential, traditional, 30).is_none());
        let boston = ctx(42.343, -71.073);
        assert!(painted_pool(&boston, BuildingCategory::Residential, traditional, 12).is_none());
        // Neighbours along a cluster never share a colour.
        let walls: Vec<Block> = (0..8)
            .map(|slot| {
                let row = sf.row.map(|r| RowRun {
                    order: (9, slot),
                    ..r
                });
                let ctx = RoofContext { row, ..sf };
                painted_wall(&ctx, &kit, BuildingCategory::Residential, traditional, 12).unwrap()
            })
            .collect();
        assert!(walls.windows(2).all(|w| w[0] != w[1]), "{walls:?}");
        // A painted terrace is mostly cream, with the odd pastel house.
        let terrace = with(
            facts(place_at(51.513, -0.203), BuildingRegion::Europe),
            |r| {
                r.building_type = "terrace";
                r.rolls = (0..)
                    .map(RunRolls::draw)
                    .find(|r| !r.plain && r.paint < TERRACE_PAINT_SHARE)
                    .unwrap();
            },
        );
        let nh = RoofContext {
            region: BuildingRegion::Europe,
            row: row_run(&terrace.row),
            ..RoofContext::default()
        };
        let nh_kit = row_kit(&terrace).unwrap();
        let cream = (0..200)
            .filter(|&slot| {
                let row = nh.row.map(|r| RowRun {
                    order: (9, slot),
                    ..r
                });
                let ctx = RoofContext { row, ..nh };
                painted_wall(&ctx, &nh_kit, BuildingCategory::Residential, traditional, 9)
                    == Some(MUSHROOM_STEM)
            })
            .count();
        assert!((70..130).contains(&cream), "{cream} cream of 200");
        // A Main Street kit is never painted.
        let main_st = RowKit {
            tradition: None,
            ..kit
        };
        assert!(painted_wall(
            &sf,
            &main_st,
            BuildingCategory::Residential,
            traditional,
            12
        )
        .is_none());
        // A warehouse, a big block or a lone wide building of the place is not a row house.
        let sf_place = place_at(37.776, -122.433);
        for edit in [
            (|r: &mut RowFacts| r.category = BuildingCategory::Warehouse) as fn(&mut RowFacts),
            |r| r.footprint_m2 = 2500.0,
            |r| {
                r.attached = false;
                r.frontage_m = 30.0;
            },
            |r| r.storeys = 6,
            |r| r.frontage_m = 20.0,
            |r| r.era = ArchEra::Contemporary,
        ] {
            assert!(row_run(&with(facts(sf_place, na), edit).row).is_none());
        }
    }

    /// Rows of houses `w` wide either side of a street `deg` degrees off, a gap every `split`.
    fn street_row(deg: f64, houses: usize, w: f64, split: usize) -> Vec<ProcessedElement> {
        use crate::osm_parser::ProcessedNode;
        let (s, c) = deg.to_radians().sin_cos();
        let at = |u: f64, v: f64, id: u64| ProcessedNode {
            id,
            tags: HashMap::new(),
            x: (500.0 + u * c - v * s).round() as i32,
            z: (500.0 + u * s + v * c).round() as i32,
        };
        let way = |id: u64, nodes: Vec<ProcessedNode>, tags: &[(&str, &str)]| {
            ProcessedElement::Way(ProcessedWay {
                id,
                nodes,
                tags: tags
                    .iter()
                    .map(|&(k, v)| (k.to_string(), v.to_string()))
                    .collect(),
            })
        };
        let mut out = vec![way(
            7,
            vec![at(-20.0, 0.0, 1), at(houses as f64 * w + 40.0, 0.0, 2)],
            &[("highway", "residential")],
        )];
        for (side, v0) in [(0u64, 4.0), (1, -19.0)] {
            let mut u = 0.0;
            for i in 0..houses {
                if i > 0 && i % split == 0 {
                    u += 4.0;
                }
                // Neighbours share their party-wall nodes.
                let base = 1000 + side * 1000 + i as u64 * 2;
                let (a, b) = (base, base + 2);
                let nodes = vec![
                    at(u, v0, a),
                    at(u + w, v0, b),
                    at(u + w, v0 + 15.0, b + 1),
                    at(u, v0 + 15.0, a + 1),
                    at(u, v0, a),
                ];
                out.push(way(
                    100 + side * 100 + i as u64,
                    nodes,
                    &[("building", "house")],
                ));
                u += w;
            }
        }
        out
    }

    fn area() -> crate::coordinate_system::cartesian::XZBBox {
        crate::coordinate_system::cartesian::XZBBox::rect_from_xz_lengths(2000.0, 2000.0).unwrap()
    }

    #[test]
    fn a_relation_house_joins_its_row_and_reads_its_road() {
        use crate::osm_parser::{ProcessedMember, ProcessedMemberRole, ProcessedRelation};
        let mut elements = street_row(0.0, 12, 6.0, 12);
        if let ProcessedElement::Way(street) = &mut elements[0] {
            street.tags.insert("highway".into(), "primary".into());
        }
        // House 103 mapped as a multipolygon instead of a way.
        let pos = elements
            .iter()
            .position(|e| matches!(e, ProcessedElement::Way(w) if w.id == 103))
            .unwrap();
        let ProcessedElement::Way(mut outline) = elements.remove(pos) else {
            unreachable!()
        };
        let tags = std::mem::take(&mut outline.tags);
        elements.push(ProcessedElement::Relation(ProcessedRelation {
            id: 55,
            tags: [("type", "multipolygon")]
                .into_iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .chain(tags)
                .collect(),
            members: vec![ProcessedMember {
                role: ProcessedMemberRole::Outer,
                way: std::sync::Arc::new(outline),
            }],
        }));
        let runs = RowRuns::build(&elements, &area(), 1.0, false);
        let house = runs
            .get(relation_ring_id(55, 0))
            .expect("relation house has a run");
        let neighbour = runs.get(102).unwrap();
        assert_eq!(house.road, Road::Major);
        assert_eq!((house.street, house.run), (neighbour.street, neighbour.run));
        assert_eq!(house.slot, 3);
    }

    #[test]
    fn runs_follow_the_street_at_any_angle_and_any_order() {
        for deg in [0.0, 30.0, 45.0] {
            let elements = street_row(deg, 12, 6.0, 6);
            let runs = RowRuns::build(&elements, &area(), 1.0, false);
            let pair = |id| runs.get(id).map(|r| (r.street, r.run)).unwrap();
            let near: Vec<(Option<u64>, u64)> = (100..112).map(pair).collect();
            let far: Vec<(Option<u64>, u64)> = (200..212).map(pair).collect();
            // Neighbours take their places in turn along the street.
            for side in [100..106, 106..112, 200..206, 206..212] {
                let slots: Vec<u32> = side.map(|id| runs.get(id).unwrap().slot).collect();
                assert_eq!(slots, (0..6).collect::<Vec<u32>>(), "{deg}°");
            }
            // One street seed per side.
            assert!(near.iter().all(|r| r.0 == near[0].0), "{deg}°");
            assert!(far.iter().all(|r| r.0 == far[0].0), "{deg}°");
            assert_ne!(near[0].0, far[0].0);
            // The gap splits the row; each half of six makes two runs of three.
            for side in [&near, &far] {
                for (a, b) in [(0, 2), (3, 5), (6, 8), (9, 11)] {
                    assert!(side[a..=b].iter().all(|r| r.1 == side[a].1), "{deg}°");
                }
                let distinct: FnvHashSet<u64> = side.iter().map(|r| r.1).collect();
                assert_eq!(distinct.len(), 4, "{deg}°");
            }
            // Any order of the map gives the same runs.
            let mut shuffled = elements;
            shuffled.reverse();
            shuffled.rotate_left(5);
            let again = RowRuns::build(&shuffled, &area(), 1.0, false);
            for id in (100..112).chain(200..212) {
                assert_eq!(again.get(id), runs.get(id), "{deg}°, way {id}");
            }
        }
    }

    /// `street_row` with its street mapped as two ways, the second drawn backwards and joined
    /// by a shared node or else by a name, and a cross street with a row of its own.
    fn split_street_row(deg: f64, shared: bool) -> Vec<ProcessedElement> {
        use crate::osm_parser::ProcessedNode;
        let (s, c) = deg.to_radians().sin_cos();
        let at = |u: f64, v: f64, id: u64| ProcessedNode {
            id,
            tags: HashMap::new(),
            x: (500.0 + u * c - v * s).round() as i32,
            z: (500.0 + u * s + v * c).round() as i32,
        };
        let way = |id: u64, nodes: Vec<ProcessedNode>, tags: &[(&str, &str)]| {
            ProcessedElement::Way(ProcessedWay {
                id,
                nodes,
                tags: tags
                    .iter()
                    .map(|&(k, v)| (k.to_string(), v.to_string()))
                    .collect(),
            })
        };
        let named: &[(&str, &str)] = if shared {
            &[("highway", "residential")]
        } else {
            &[("highway", "residential"), ("name", "Elm Street")]
        };
        let mut out: Vec<ProcessedElement> = street_row(deg, 12, 6.0, 6)
            .into_iter()
            .filter(|e| !matches!(e, ProcessedElement::Way(w) if w.id == 7))
            .collect();
        out.push(way(7, vec![at(-20.0, 0.0, 1), at(38.0, 0.0, 3)], named));
        let mid = if shared { 3 } else { 4 };
        out.push(way(8, vec![at(112.0, 0.0, 2), at(38.0, 0.0, mid)], named));
        out.push(way(
            9,
            vec![at(200.0, -60.0, 5), at(200.0, 60.0, 6)],
            &[("highway", "residential")],
        ));
        for i in 0..4u64 {
            let (a, b) = (3000 + i * 2, 3002 + i * 2);
            let v = -12.0 + 6.0 * i as f64;
            out.push(way(
                300 + i,
                vec![
                    at(204.0, v, a),
                    at(219.0, v, a + 1),
                    at(219.0, v + 6.0, b + 1),
                    at(204.0, v + 6.0, b),
                    at(204.0, v, a),
                ],
                &[("building", "house")],
            ));
        }
        out
    }

    #[test]
    fn a_street_mapped_in_pieces_is_one_street() {
        for deg in [0.0, 30.0, 45.0] {
            let single = RowRuns::build(&street_row(deg, 12, 6.0, 6), &area(), 1.0, false);
            for shared in [true, false] {
                let elements = split_street_row(deg, shared);
                let runs = RowRuns::build(&elements, &area(), 1.0, false);
                // The row runs on across the join as if its street were one way.
                for id in (100..112).chain(200..212) {
                    assert_eq!(runs.get(id), single.get(id), "{deg}°, {shared}, way {id}");
                }
                // The cross street has its own street and its houses their places along it.
                let cross: Vec<RunId> = (300..304).map(|id| runs.get(id).unwrap()).collect();
                assert!(cross.iter().all(|r| r.street == cross[0].street));
                assert_ne!(cross[0].street, runs.get(100).unwrap().street);
                assert_eq!(
                    cross.iter().map(|r| r.slot).collect::<Vec<u32>>(),
                    vec![0, 1, 2, 3],
                    "{deg}°"
                );
                // Any order of the map gives the same runs.
                let mut shuffled = elements;
                shuffled.reverse();
                shuffled.rotate_left(7);
                let again = RowRuns::build(&shuffled, &area(), 1.0, false);
                for id in (100..112).chain(200..212).chain(300..304) {
                    assert_eq!(again.get(id), runs.get(id), "{deg}°, way {id}");
                }
            }
        }
    }

    #[test]
    fn one_world_pieces_roll_each_house_alike() {
        let all = street_row(0.0, 12, 6.0, 12);
        let clip = |ids: std::ops::Range<u64>| -> Vec<ProcessedElement> {
            all.iter()
                .filter(
                    |e| matches!(e, ProcessedElement::Way(w) if w.id == 7 || ids.contains(&w.id)),
                )
                .cloned()
                .collect()
        };
        let (a, b) = (clip(100..108), clip(104..112));
        // Runs read from each piece split the terrace where the piece ends.
        let (wa, wb) = (
            RowRuns::build(&a, &area(), 1.0, false),
            RowRuns::build(&b, &area(), 1.0, false),
        );
        assert!((104..108).any(|id| wa.get(id) != wb.get(id)));
        let (ra, rb) = (
            RowRuns::build(&a, &area(), 1.0, true),
            RowRuns::build(&b, &area(), 1.0, true),
        );
        let london = place_at(51.513, -0.203);
        let kit = |r: RunId| {
            row_kit(&with(facts(london, BuildingRegion::Europe), |f| {
                f.building_type = "terrace";
                f.rolls = RunRolls::draw(r.run);
                f.order = (r.cluster, r.slot);
            }))
        };
        let mut kits = 0;
        for id in 104..108 {
            let (x, y) = (ra.get(id).unwrap(), rb.get(id).unwrap());
            assert_eq!(x, y, "way {id}");
            assert_eq!(kit(x), kit(y), "way {id}");
            kits += usize::from(kit(x).is_some());
        }
        assert!(kits > 0);
    }

    #[test]
    fn houses_of_one_run_share_their_kit() {
        // A street row, each house built through the run the map gives it.
        let runs = RowRuns::build(&street_row(0.0, 12, 6.0, 12), &area(), 1.0, false);
        let dated: &[(&str, &str)] = &[
            ("building", "house"),
            ("building:levels", "3"),
            ("roof:shape", "flat"),
            ("start_date", "1890"),
        ];
        let ids = || (100..112u64).chain(200..212);
        // A Boston garden railing is the run's, whatever main rolled for each house.
        let mut by_run: FnvHashMap<u64, Vec<bool>> = FnvHashMap::default();
        for id in ids() {
            let w = row_house(42.343, -71.073, id, 35, dated, &runs);
            let railing =
                (20..=35).any(|x| (-2..40).any(|y| w.get(&(x, y, 17)) == Some(&IRON_BARS)));
            by_run
                .entry(runs.get(id).unwrap().run)
                .or_default()
                .push(railing);
        }
        assert_eq!(by_run.len(), 6);
        assert!(
            by_run.values().all(|h| h.iter().all(|&r| r == h[0])),
            "{by_run:?}"
        );
        assert!(by_run.values().any(|h| h[0]), "{by_run:?}");
        // San Francisco neighbours of one cluster are painted apart.
        let paint = |id: u64| {
            let w = row_house(37.776, -122.433, id, 35, dated, &runs);
            let mut counts: FnvHashMap<Block, usize> = FnvHashMap::default();
            for (&(_, _, z), &b) in &w {
                if z == 20 && is_painted_wall(b) {
                    *counts.entry(b).or_default() += 1;
                }
            }
            counts
                .into_iter()
                .max_by_key(|&(b, n)| (n, b.name().to_string()))
                .map(|(b, _)| b)
        };
        let walls: Vec<Option<Block>> = (100..112).map(paint).collect();
        assert!(
            walls.iter().filter(|w| w.is_some()).count() >= 4,
            "{walls:?}"
        );
        for pair in walls.windows(2) {
            if let [Some(a), Some(b)] = pair {
                assert_ne!(a, b, "{walls:?}");
            }
        }
    }

    /// Every block placed by a house in a row at (20, 20)-(x1, 40), its street six blocks north.
    fn row_house(
        lat: f64,
        lon: f64,
        id: u64,
        x1: i32,
        tags: &[(&str, &str)],
        runs: &RowRuns,
    ) -> FnvHashMap<(i32, i32, i32), Block> {
        use crate::coordinate_system::cartesian::XZBBox;
        use crate::coordinate_system::geographic::LLBBox;
        use crate::element_processing::building_test_support::{
            bitmap_with_rect, flat_ground_args, rect_way, test_editor_at,
        };
        let dz = 8 * (id % 40) as i32;
        let xz = XZBBox::rect_from_xz_lengths(60.0, 380.0).unwrap();
        let ll = LLBBox::new(lat, lon, lat + 0.004, lon + 0.002).unwrap();
        let mut editor = test_editor_at(&xz, ll);
        let road = bitmap_with_rect(&xz, 0, 10 + dz, 59, 13 + dz);
        let footprints = bitmap_with_rect(&xz, 10, 20 + dz, 45, 40 + dz);
        let way = rect_way(id, 20, 20 + dz, x1, 40 + dz, tags);
        let cache = FloodFillCache::new();
        let passages = CoordinateBitmap::new_empty();
        let groups: FnvHashMap<u64, Vec<u64>> = FnvHashMap::default();
        let ctx = BuildingContext {
            flood_fill_cache: &cache,
            building_passages: &passages,
            rail_passages: crate::element_processing::railways::RailPassages::none(),
            road_mask: &road,
            building_footprints: &footprints,
            group_members: &groups,
            relation_part_groups: &Default::default(),
            neighbour_heights: no_neighbour_heights(),
            party_tops: no_party_tops(),
            inset_plan: no_inset_plan(),
            row_runs: runs,
            streets: None,
            eras: None,
            interior_uses:
                crate::element_processing::subprocessor::interior::InteriorUseIndex::empty(),
        };
        generate_buildings(&mut editor, &way, &flat_ground_args(), None, None, &ctx, id);
        let mut out = FnvHashMap::default();
        for x in 0..60 {
            for z in 0..60 {
                for y in -2..40 {
                    if let Some(b) = editor.get_block_absolute(x, y, z + dz) {
                        out.insert((x, y, z), b);
                    }
                }
            }
        }
        out
    }

    const HOUSE: &[(&str, &str)] = &[
        ("building", "house"),
        ("building:levels", "3"),
        ("roof:shape", "flat"),
        ("start_date", "1895"),
    ];

    /// Highest row of a block at a cell that passes `keep`.
    fn top_at(
        world: &FnvHashMap<(i32, i32, i32), Block>,
        x: i32,
        z: i32,
        keep: impl Fn(Block) -> bool,
    ) -> i32 {
        (-2..40)
            .rev()
            .find(|&y| world.get(&(x, y, z)).is_some_and(|&b| keep(b)))
            .unwrap_or(-2)
    }

    #[test]
    fn san_francisco_rows_wear_the_kit_and_berlin_rows_do_not() {
        let (mut bays, mut fronts, mut crimson) = (0, 0, 0);
        for id in 900..930u64 {
            let sf = row_house(37.776, -122.433, id, 35, HOUSE, no_row_runs());
            let count = |b: Block| sf.values().filter(|&&w| w == b).count();
            crimson += usize::from(count(CRIMSON_DOOR) > 0);
            // A bay's piers stand a block before the wall up two storeys, unlike a hood or sill.
            bays += usize::from(
                (21..35).any(|x| (6..12).all(|y| sf.get(&(x, y, 19)).is_some_and(|&b| b != AIR))),
            );
            // The roof is the highest block in the middle of the lot.
            let roof = top_at(&sf, 27, 30, |_| true);
            let wall = |b: Block| is_painted_wall(b) || b.name().contains("brick");
            // A false front: the street wall two rows over the roof under a cornice stair.
            let front = (22..=33)
                .filter(|&x| {
                    top_at(&sf, x, 20, wall) >= roof + 2
                        && sf
                            .get(&(x, top_at(&sf, x, 20, wall), 19))
                            .is_some_and(|b| b.name().ends_with("_stairs"))
                })
                .count();
            fronts += usize::from(front >= 10);
            // Never on the back wall, in any wall block of the pools.
            for x in 20..=35 {
                let back = top_at(&sf, x, 40, wall);
                assert!(
                    back <= roof + 1,
                    "way {id}: back wall at {x} rose to {back} over {roof}"
                );
            }
            // Nothing stands in the houses next door.
            assert!(
                !sf.keys()
                    .any(|&(x, y, z)| y > 0 && (20..=40).contains(&z) && !(20..=35).contains(&x)),
                "way {id} reaches into its neighbours"
            );
            // A mapped material or colour is never painted over, even one Arnis can't read.
            for tag in [
                ("building:material", "brick"),
                ("building:material", "unobtainium"),
                ("building:walls", "unobtainium"),
                ("building:colour", "oxblood-ish"),
            ] {
                let mapped = [HOUSE, &[tag]].concat();
                let built = row_house(37.776, -122.433, id, 35, &mapped, no_row_runs());
                assert!(
                    !built.values().any(|&w| w == CRIMSON_DOOR),
                    "way {id}: mapped {tag:?}"
                );
            }
            let berlin = row_house(52.53, 13.41, id, 35, HOUSE, no_row_runs());
            assert!(
                !berlin.values().any(|&w| w == CRIMSON_DOOR),
                "way {id}: Berlin"
            );
            let denver = row_house(39.74, -104.99, id, 35, HOUSE, no_row_runs());
            assert!(
                !denver.values().any(|&w| w == CRIMSON_DOOR),
                "way {id}: Denver"
            );
        }
        assert!(bays >= 2, "{bays} bays of 30");
        assert!(fronts >= 2, "{fronts} false fronts of 30");
        assert!((3..=20).contains(&crimson), "{crimson} crimson doors of 30");
    }

    #[test]
    fn a_main_street_block_raises_a_false_front_over_its_street_wall() {
        let block: &[(&str, &str)] = &[
            ("building", "commercial"),
            ("building:levels", "2"),
            ("building:material", "brick"),
        ];
        let mut fronts = 0;
        for id in 940..980u64 {
            // A narrow front on a deep lot.
            let world = row_house(39.74, -104.99, id, 31, block, no_row_runs());
            let brick = |b: Block| b == BRICK;
            let roof = top_at(&world, 25, 30, |_| true);
            let back = (20..=31)
                .map(|x| top_at(&world, x, 40, brick))
                .max()
                .unwrap();
            assert!(
                back <= roof + 1,
                "way {id}: the back wall rose over the roof"
            );
            // The whole front rises, to the lot lines at both ends.
            let raised = (20..=31)
                .filter(|&x| top_at(&world, x, 20, brick) >= roof + 2)
                .count();
            assert!(
                raised == 0 || raised == 12,
                "way {id}: {raised} of 12 columns raised"
            );
            fronts += usize::from(raised == 12);
        }
        assert!(fronts >= 6, "{fronts} false fronts of 40");
    }
}
