//! Ski runs from `piste:type`: groomed snow, forest aisles, edge poles and a board at the top.

use crate::block_definitions::*;
use crate::coordinate_system::cartesian::XZBBox;
use crate::decals::region::SignRegion;
use crate::decals::{DecalKey, PisteColour, PisteMark, PisteSymbol};
use crate::floodfill_cache::CoordinateBitmap;
use crate::ground_decoration::LOOSE_PLANTS;
use crate::ground_generation::patch_noise;
use crate::osm_parser::{ProcessedElement, ProcessedMemberRole, ProcessedNode, ProcessedWay};
use crate::world_editor::WorldEditor;
use std::collections::{BTreeMap, HashMap};

const SALT_WIDTH: u32 = 0x5157_E001;
const SALT_EDGE: u32 = 0x5157_E002;
const SALT_ROUGH: u32 = 0x5157_E003;

/// What a piste is built as.
#[derive(Clone, Copy, PartialEq, Eq, Debug, PartialOrd, Ord)]
pub enum Kind {
    Downhill,
    Nordic,
    Sled,
    /// A short link between runs and lifts.
    Connection,
    /// Ski school grounds and snow parks.
    Playground,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Difficulty {
    Novice,
    Easy,
    Intermediate,
    Advanced,
    Expert,
    Freeride,
    Unknown,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Grooming {
    Groomed,
    Classic,
    Skating,
    ClassicSkating,
    Scooter,
    Mogul,
    Backcountry,
}

/// Whose rules a run is marked by.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Convention {
    Europe,
    /// Austria, Switzerland and Germany mark ski routes orange.
    Alps,
    NorthAmerica,
    Japan,
}

impl Convention {
    pub fn of(region: SignRegion) -> Self {
        match region {
            SignRegion::NorthAmerica | SignRegion::Canada | SignRegion::Oceania => {
                Convention::NorthAmerica
            }
            SignRegion::Japan => Convention::Japan,
            SignRegion::Germanic => Convention::Alps,
            SignRegion::Europe | SignRegion::UkIreland => Convention::Europe,
        }
    }
}

/// A piste's tags, read once.
#[derive(Clone, Debug, PartialEq)]
pub struct Spec {
    pub kind: Kind,
    pub difficulty: Difficulty,
    pub grooming: Grooming,
    /// Mapped width in metres.
    pub width_m: Option<f64>,
    pub name: Option<String>,
    pub number: Option<String>,
    pub indoor: bool,
    /// On a bridge or in a tunnel, so off the ground below.
    pub off_ground: bool,
    /// Follows a road or path, whose width a downhill run on it keeps.
    pub on_road: bool,
    /// Follows a road for cars, which only winter grooms.
    pub car_road: bool,
}

fn tag<'a>(tags: &'a HashMap<String, String>, key: &str) -> Option<&'a str> {
    tags.get(key).map(|v| v.trim()).filter(|v| !v.is_empty())
}

fn parse_width(raw: &str) -> Option<f64> {
    let digits = raw.trim().trim_end_matches('m').trim().replace(',', ".");
    digits
        .parse::<f64>()
        .ok()
        .filter(|w| w.is_finite() && *w > 0.0)
        .map(|w| w.clamp(1.5, 150.0))
}

/// The piste a way or area stands for, or `None` for one with nothing groomed to build.
pub fn spec(tags: &HashMap<String, String>) -> Option<Spec> {
    let kind = tag(tags, "piste:type")?
        .split(';')
        .find_map(|v| match v.trim() {
            "downhill" => Some(Kind::Downhill),
            "nordic" => Some(Kind::Nordic),
            "sled" => Some(Kind::Sled),
            "connection" => Some(Kind::Connection),
            "playground" | "snow_park" => Some(Kind::Playground),
            _ => None,
        })?;
    let difficulty = match tag(tags, "piste:difficulty") {
        Some("novice") => Difficulty::Novice,
        Some("easy") => Difficulty::Easy,
        Some("intermediate") => Difficulty::Intermediate,
        Some("advanced") => Difficulty::Advanced,
        Some("expert") => Difficulty::Expert,
        Some("freeride" | "extreme") => Difficulty::Freeride,
        _ => Difficulty::Unknown,
    };
    let grooming = match tag(tags, "piste:grooming").map(|g| g.replace(' ', "")) {
        Some(g) => {
            let parts: Vec<&str> = g.split([';', '+', ',']).collect();
            let classic = parts.contains(&"classic");
            let skating = parts.contains(&"skating");
            if classic && skating {
                Grooming::ClassicSkating
            } else if classic {
                Grooming::Classic
            } else if skating {
                Grooming::Skating
            } else if parts.contains(&"scooter") {
                Grooming::Scooter
            } else if parts.contains(&"mogul") {
                Grooming::Mogul
            } else if parts
                .iter()
                .any(|p| matches!(*p, "backcountry" | "no" | "none" | "ungroomed" | "freeride"))
            {
                Grooming::Backcountry
            } else {
                Grooming::Groomed
            }
        }
        None if kind == Kind::Downhill && difficulty == Difficulty::Freeride => {
            Grooming::Backcountry
        }
        None => Grooming::Groomed,
    };
    let grooming = match (kind, grooming) {
        // Nothing is groomed on these, so there is no track to show.
        (
            Kind::Nordic | Kind::Sled | Kind::Connection | Kind::Playground,
            Grooming::Backcountry,
        ) => return None,
        (Kind::Nordic, Grooming::Groomed | Grooming::Mogul) => Grooming::Classic,
        (Kind::Downhill, Grooming::Classic | Grooming::Skating | Grooming::ClassicSkating) => {
            Grooming::Groomed
        }
        (Kind::Downhill | Kind::Sled | Kind::Connection | Kind::Playground, Grooming::Scooter) => {
            Grooming::Groomed
        }
        (_, g) => g,
    };
    // A road's own name, ref and width are the road's.
    let road = tags.contains_key("highway") || tags.contains_key("aerialway");
    let own = |piste_key: &str, key: &str| {
        tag(tags, piste_key)
            .or_else(|| (!road).then(|| tag(tags, key)).flatten())
            .map(str::to_string)
    };
    let yes = |key: &str| tag(tags, key).is_some_and(|v| v != "no");
    Some(Spec {
        kind,
        difficulty,
        grooming,
        width_m: own("piste:width", "width").and_then(|w| parse_width(&w)),
        name: own("piste:name", "name"),
        number: own("piste:ref", "ref").filter(|r| r.chars().count() <= 6),
        indoor: tag(tags, "indoor") == Some("yes"),
        off_ground: yes("bridge") || yes("tunnel"),
        on_road: tags.contains_key("highway"),
        car_road: tag(tags, "highway")
            .is_some_and(crate::element_processing::highways::is_carriageway),
    })
}

impl Spec {
    /// Width in metres: as mapped, else what such a run usually has.
    pub fn width(&self) -> f64 {
        self.width_m.unwrap_or(match self.kind {
            // A ski road: the road's width, groomed.
            Kind::Downhill | Kind::Connection if self.on_road => 6.0,
            Kind::Downhill if self.grooming == Grooming::Backcountry => 14.0,
            Kind::Downhill => match self.difficulty {
                Difficulty::Novice => 40.0,
                Difficulty::Easy => 32.0,
                Difficulty::Intermediate | Difficulty::Unknown => 28.0,
                Difficulty::Advanced => 22.0,
                Difficulty::Expert => 18.0,
                Difficulty::Freeride => 14.0,
            },
            Kind::Nordic => match self.grooming {
                Grooming::Skating => 5.0,
                Grooming::ClassicSkating => 8.0,
                Grooming::Scooter => 2.5,
                _ => 4.0,
            },
            Kind::Sled => 3.5,
            Kind::Connection => 8.0,
            Kind::Playground => 20.0,
        })
    }

    fn rough(&self) -> bool {
        self.kind == Kind::Downhill
            && matches!(self.grooming, Grooming::Mogul | Grooming::Backcountry)
    }

    /// Glades and ski routes are skied among the trees, so none are cleared for them.
    fn keeps_trees(&self) -> bool {
        self.grooming == Grooming::Backcountry || self.difficulty == Difficulty::Freeride
    }

    /// Room cleared of trunks past the run's edge, in metres.
    fn aisle_margin(&self) -> f64 {
        match self.kind {
            Kind::Downhill | Kind::Playground => 4.0,
            Kind::Connection | Kind::Nordic | Kind::Sled => 3.0,
        }
    }

    /// The colour a run is rated by in Europe and Japan.
    fn colour(&self, conv: Convention) -> PisteColour {
        if conv == Convention::Japan {
            return match self.difficulty {
                Difficulty::Novice | Difficulty::Easy => PisteColour::Green,
                Difficulty::Intermediate | Difficulty::Unknown => PisteColour::Red,
                _ => PisteColour::Black,
            };
        }
        // Marked but ungroomed ski routes.
        if self.kind == Kind::Downhill && self.grooming == Grooming::Backcountry {
            return if conv == Convention::Alps {
                PisteColour::Orange
            } else {
                PisteColour::Yellow
            };
        }
        match self.difficulty {
            Difficulty::Novice => PisteColour::Green,
            Difficulty::Easy => PisteColour::Blue,
            Difficulty::Intermediate => PisteColour::Red,
            Difficulty::Unknown if self.kind == Kind::Downhill => PisteColour::Red,
            Difficulty::Unknown => PisteColour::Blue,
            Difficulty::Advanced | Difficulty::Expert => PisteColour::Black,
            Difficulty::Freeride => PisteColour::Yellow,
        }
    }

    /// The rating as the board at the top shows it.
    pub fn mark(&self, conv: Convention) -> PisteMark {
        if conv != Convention::NorthAmerica {
            return PisteMark::Plate(self.colour(conv));
        }
        PisteMark::Symbol(match self.difficulty {
            Difficulty::Novice | Difficulty::Easy => PisteSymbol::GreenCircle,
            Difficulty::Intermediate | Difficulty::Unknown => PisteSymbol::BlueSquare,
            Difficulty::Advanced => PisteSymbol::BlackDiamond,
            Difficulty::Expert => PisteSymbol::DoubleBlackDiamond,
            Difficulty::Freeride => PisteSymbol::OrangeOval,
        })
    }

    /// Lower and upper pane of an edge pole by the regional convention, if the run has poles.
    pub fn pole(&self, conv: Convention, right: bool) -> Option<(PisteColour, PisteColour)> {
        match self.kind {
            Kind::Downhill => {}
            // Cross-country trails have marker posts along one side.
            Kind::Nordic if right => {}
            _ => return None,
        }
        Some(match conv {
            Convention::NorthAmerica => (PisteColour::Orange, PisteColour::Orange),
            Convention::Japan => (PisteColour::Yellow, PisteColour::Black),
            Convention::Europe | Convention::Alps => {
                let own = self.colour(conv);
                let top = if right && self.kind == Kind::Downhill {
                    PisteColour::Orange
                } else {
                    own
                };
                (own, top)
            }
        })
    }

    /// Metres between the poles on one edge.
    fn pole_spacing(&self) -> f64 {
        match self.kind {
            Kind::Nordic => 60.0,
            _ => 32.0,
        }
    }

    /// The run's number on its marker plates.
    pub fn marker_key(&self, conv: Convention) -> Option<DecalKey> {
        let number = self.number.as_deref()?.trim();
        (self.kind == Kind::Downhill && !number.is_empty() && crate::decals::font::supports(number))
            .then(|| DecalKey::PisteMarker {
                colour: mark_colour(self.mark(conv)),
                number: number.to_string(),
            })
    }

    /// The decal on the board at the top, if the run is named or numbered.
    pub fn board_key(&self, conv: Convention) -> Option<DecalKey> {
        if self.name.is_none() && self.number.is_none() {
            return None;
        }
        let text = |s: &Option<String>| {
            s.as_deref()
                .map(|t| t.split_whitespace().collect::<Vec<_>>().join(" "))
                .unwrap_or_default()
        };
        let (number, name) = (text(&self.number), text(&self.name));
        let printable = |t: &str| t.is_empty() || crate::decals::font::supports(t);
        (printable(&number) && printable(&name)).then(|| DecalKey::PisteBoard {
            mark: self.mark(conv),
            number,
            name: name.chars().take(48).collect(),
        })
    }
}

/// The board and marker decals of a run that is built, for the signage pre-pass.
pub fn decal_keys(element: &ProcessedElement, region: SignRegion, winter: bool) -> Vec<DecalKey> {
    let ProcessedElement::Way(way) = element else {
        return Vec::new();
    };
    let Some((spec, Shape::Line)) = shape(way, winter) else {
        return Vec::new();
    };
    if spec.indoor {
        return Vec::new();
    }
    let conv = Convention::of(region);
    match spec.kind {
        Kind::Downhill | Kind::Nordic | Kind::Sled => spec
            .board_key(conv)
            .into_iter()
            .chain(spec.marker_key(conv))
            .collect(),
        _ => Vec::new(),
    }
}

pub fn pane(colour: PisteColour) -> Block {
    match colour {
        PisteColour::Green => GREEN_STAINED_GLASS_PANE,
        PisteColour::Blue => BLUE_STAINED_GLASS_PANE,
        PisteColour::Red => RED_STAINED_GLASS_PANE,
        PisteColour::Black => BLACK_STAINED_GLASS_PANE,
        PisteColour::Orange => ORANGE_STAINED_GLASS_PANE,
        PisteColour::Yellow => YELLOW_STAINED_GLASS_PANE,
    }
}

fn concrete(colour: PisteColour) -> Block {
    match colour {
        PisteColour::Green => GREEN_CONCRETE,
        PisteColour::Blue => BLUE_CONCRETE,
        PisteColour::Red => RED_CONCRETE,
        PisteColour::Black => BLACK_CONCRETE,
        PisteColour::Orange => ORANGE_CONCRETE,
        PisteColour::Yellow => YELLOW_CONCRETE,
    }
}

fn mark_colour(mark: PisteMark) -> PisteColour {
    match mark {
        PisteMark::Plate(c) => c,
        PisteMark::Symbol(PisteSymbol::GreenCircle) => PisteColour::Green,
        PisteMark::Symbol(PisteSymbol::BlueSquare) => PisteColour::Blue,
        PisteMark::Symbol(PisteSymbol::OrangeOval) => PisteColour::Orange,
        PisteMark::Symbol(_) => PisteColour::Black,
    }
}

/// The snow a run lays on a column.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum PisteGround {
    Groomed,
    /// A classic track's groove, pressed into the groomed snow.
    Groove,
    /// Moguls and ungroomed snow.
    Rough,
}

/// What the run needs from the rest of the area.
pub struct Inputs<'a> {
    pub xzbbox: &'a XZBBox,
    pub scale: f64,
    pub region: SignRegion,
    /// Winter grooms the car roads a run follows too; otherwise they stay roads.
    pub winter: bool,
    /// A piece of a larger job, whose neighbours must read a cut way alike.
    pub pieces: bool,
    pub carriageway: &'a CoordinateBitmap,
    pub footprints: &'a CoordinateBitmap,
    pub water: &'a CoordinateBitmap,
    /// Ground height, which tells which end of a downhill run is its top.
    pub height: &'a dyn Fn(i32, i32) -> i32,
}

struct Line {
    spec: Spec,
    pts: Vec<(f64, f64)>,
    /// The top was cut off at the edge of the area, so the run's real top is elsewhere.
    cut_top: bool,
    /// Blocks along the whole way before this piece starts, so pieces space poles alike.
    along: f64,
}

struct Area {
    spec: Spec,
    rings: Vec<Vec<(f64, f64)>>,
}

#[derive(Clone, Debug, PartialEq)]
struct Pole {
    x: i32,
    z: i32,
    lower: Block,
    upper: Block,
    /// Every few poles on the right edge carry the run's marker plate instead of a top.
    marker: Option<Marker>,
}

#[derive(Clone, Debug, PartialEq)]
struct Marker {
    plate: Block,
    /// Item frame facing of the plate's face, uphill.
    facing: i8,
    key: Option<DecalKey>,
}

#[derive(Clone, Debug, PartialEq)]
struct Board {
    x: i32,
    z: i32,
    /// Item frame facing of the board's face, uphill.
    facing: i8,
    colour: Block,
    key: Option<DecalKey>,
}

/// Cells by 64-block tile, so runs far apart keep no bits for the land between them.
struct Cells {
    x0: i32,
    z0: i32,
    cols: usize,
    rows: usize,
    tiles: Vec<Option<Box<[u64; 64]>>>,
}

impl Cells {
    fn new(bounds: &XZBBox) -> Self {
        let cols = ((bounds.max_x() - bounds.min_x()) as usize >> 6) + 1;
        let rows = ((bounds.max_z() - bounds.min_z()) as usize >> 6) + 1;
        Cells {
            x0: bounds.min_x(),
            z0: bounds.min_z(),
            cols,
            rows,
            tiles: (0..cols * rows).map(|_| None).collect(),
        }
    }

    #[inline]
    fn slot(&self, x: i32, z: i32) -> Option<(usize, usize, u32)> {
        let (dx, dz) = (x - self.x0, z - self.z0);
        if dx < 0 || dz < 0 {
            return None;
        }
        let (tx, tz) = (dx as usize >> 6, dz as usize >> 6);
        (tx < self.cols && tz < self.rows).then_some((
            tz * self.cols + tx,
            dz as usize & 63,
            (dx & 63) as u32,
        ))
    }

    fn set(&mut self, x: i32, z: i32) {
        if let Some((t, row, bit)) = self.slot(x, z) {
            self.tiles[t].get_or_insert_with(|| Box::new([0; 64]))[row] |= 1 << bit;
        }
    }

    fn clear(&mut self, x: i32, z: i32) {
        if let Some((t, row, bit)) = self.slot(x, z) {
            if let Some(tile) = self.tiles[t].as_mut() {
                tile[row] &= !(1 << bit);
            }
        }
    }

    #[inline]
    fn contains(&self, x: i32, z: i32) -> bool {
        self.slot(x, z).is_some_and(|(t, row, bit)| {
            self.tiles[t]
                .as_ref()
                .is_some_and(|tile| (tile[row] >> bit) & 1 == 1)
        })
    }

    fn count(&self) -> usize {
        self.tiles
            .iter()
            .flatten()
            .map(|t| t.iter().map(|w| w.count_ones() as usize).sum::<usize>())
            .sum()
    }

    fn is_empty(&self) -> bool {
        self.tiles
            .iter()
            .flatten()
            .all(|t| t.iter().all(|&w| w == 0))
    }
}

/// Every run of the area, planned once and shared with the tile editors.
#[derive(Default)]
pub struct PisteIndex {
    surface: Option<Cells>,
    groove: Option<Cells>,
    rough: Option<Cells>,
    aisle: Option<Cells>,
    indoor: Vec<(i32, i32)>,
    poles: Vec<Pole>,
    boards: Vec<Board>,
}

/// Cells of a band along segment ab, with each one's distance from it and the nearest point.
fn for_band(
    a: (f64, f64),
    b: (f64, f64),
    reach: f64,
    f: &mut impl FnMut(i32, i32, f64, (f64, f64)),
) {
    let (dx, dz) = (b.0 - a.0, b.1 - a.1);
    let len = dx.hypot(dz);
    // Long segments go in pieces no shorter than the reach, so no piece scans a large empty box.
    let pieces = ((len / reach.max(16.0)).ceil() as usize).max(1);
    let len2 = (dx * dx + dz * dz).max(1e-9);
    for k in 0..pieces {
        let t0 = k as f64 / pieces as f64;
        let t1 = (k + 1) as f64 / pieces as f64;
        let (pa, pb) = (
            (a.0 + dx * t0, a.1 + dz * t0),
            (a.0 + dx * t1, a.1 + dz * t1),
        );
        let x0 = (pa.0.min(pb.0) - reach).floor() as i32;
        let x1 = (pa.0.max(pb.0) + reach).ceil() as i32;
        let z0 = (pa.1.min(pb.1) - reach).floor() as i32;
        let z1 = (pa.1.max(pb.1) + reach).ceil() as i32;
        for x in x0..=x1 {
            for z in z0..=z1 {
                let (px, pz) = (x as f64, z as f64);
                let t = (((px - a.0) * dx + (pz - a.1) * dz) / len2).clamp(t0, t1);
                let q = (a.0 + dx * t, a.1 + dz * t);
                let d = (px - q.0).hypot(pz - q.1);
                if d <= reach {
                    f(x, z, d, q);
                }
            }
        }
    }
}

/// Cells inside `rings` by the even-odd rule, cell centres on whole coordinates.
fn fill_rings(rings: &[Vec<(f64, f64)>], f: &mut impl FnMut(i32, i32)) {
    let (mut z0, mut z1) = (f64::MAX, f64::MIN);
    for p in rings.iter().flatten() {
        z0 = z0.min(p.1);
        z1 = z1.max(p.1);
    }
    if z0 > z1 {
        return;
    }
    let mut xs: Vec<f64> = Vec::new();
    for z in z0.ceil() as i32..=z1.floor() as i32 {
        let zf = z as f64;
        xs.clear();
        for ring in rings {
            for w in ring.windows(2) {
                let ((ax, az), (bx, bz)) = (w[0], w[1]);
                if (az <= zf && zf < bz) || (bz <= zf && zf < az) {
                    xs.push(ax + (zf - az) * (bx - ax) / (bz - az));
                }
            }
        }
        xs.sort_by(f64::total_cmp);
        for &[a, b] in xs.as_chunks::<2>().0 {
            for x in a.ceil() as i32..=b.floor() as i32 {
                f(x, z);
            }
        }
    }
}

/// Unit normal to the right of travel, (-dz, dx), at each point, averaged at the bends.
fn normals(pts: &[(f64, f64)]) -> Vec<(f64, f64)> {
    let seg: Vec<(f64, f64)> = pts
        .windows(2)
        .map(|w| {
            let (dx, dz) = (w[1].0 - w[0].0, w[1].1 - w[0].1);
            let l = dx.hypot(dz).max(1e-9);
            (-dz / l, dx / l)
        })
        .collect();
    (0..pts.len())
        .map(|i| {
            let a = seg[i.saturating_sub(1).min(seg.len() - 1)];
            let b = seg[i.min(seg.len() - 1)];
            let (nx, nz) = (a.0 + b.0, a.1 + b.1);
            let l = nx.hypot(nz);
            if l < 1e-6 {
                b
            } else {
                (nx / l, nz / l)
            }
        })
        .collect()
}

fn round(p: (f64, f64)) -> (i32, i32) {
    (p.0.round() as i32, p.1.round() as i32)
}

impl PisteIndex {
    pub fn build(elements: &[ProcessedElement], inputs: &Inputs) -> PisteIndex {
        let (lines, areas) = collect(elements, inputs);
        if lines.is_empty() && areas.is_empty() {
            return PisteIndex::default();
        }
        let scale = inputs.scale;
        let conv = Convention::of(inputs.region);
        // The bitmaps span only the runs, clipped to the world.
        let reach =
            |spec: &Spec| (spec.width() / 2.0 * 1.1 + spec.aisle_margin() * 1.4) * scale + 3.0;
        let (mut x0, mut z0, mut x1, mut z1) = (i32::MAX, i32::MAX, i32::MIN, i32::MIN);
        let points = lines
            .iter()
            .flat_map(|l| l.pts.iter().map(move |p| (p, reach(&l.spec))))
            .chain(areas.iter().flat_map(|a| {
                a.rings
                    .iter()
                    .flatten()
                    .map(move |p| (p, a.spec.aisle_margin() * 1.4 * scale + 3.0))
            }));
        for (p, r) in points {
            x0 = x0.min((p.0 - r).floor() as i32);
            z0 = z0.min((p.1 - r).floor() as i32);
            x1 = x1.max((p.0 + r).ceil() as i32);
            z1 = z1.max((p.1 + r).ceil() as i32);
        }
        let xz = inputs.xzbbox;
        let Ok(bounds) = XZBBox::rect_from_min_max(
            x0.max(xz.min_x()),
            z0.max(xz.min_z()),
            x1.min(xz.max_x()),
            z1.min(xz.max_z()),
        ) else {
            return PisteIndex::default();
        };
        let mut surface = Cells::new(&bounds);
        let mut aisle = Cells::new(&bounds);
        let mut rough = Cells::new(&bounds);
        let mut groove = Cells::new(&bounds);
        let mut areas_mask = Cells::new(&bounds);
        let mut indoor: Vec<(i32, i32)> = Vec::new();
        let in_world = |x: i32, z: i32| {
            bounds.contains(&crate::coordinate_system::cartesian::XZPoint::new(x, z))
        };
        // Winter snows only the road a run follows; other roads under a run stay roads.
        let blocked = |spec: &Spec, x: i32, z: i32| {
            inputs.water.contains(x, z)
                || inputs.footprints.contains(x, z)
                || (inputs.carriageway.contains(x, z) && !(inputs.winter && spec.car_road))
        };
        let wobble = |x: i32, z: i32| 0.92 + 0.16 * patch_noise(x, z, 24, SALT_WIDTH);
        let margin = |spec: &Spec, x: i32, z: i32| {
            (spec.aisle_margin() * scale).max(1.0) * (0.6 + 0.8 * patch_noise(x, z, 7, SALT_EDGE))
        };

        // Rough runs first, so a groomed run laid over one smooths it.
        let mut order: Vec<usize> = (0..areas.len()).collect();
        order.sort_by_key(|&i| !areas[i].spec.rough());
        for i in order {
            let area = &areas[i];
            let spec = &area.spec;
            let mut mark = |x: i32, z: i32| {
                if !in_world(x, z) {
                    return;
                }
                if spec.indoor {
                    if inputs.footprints.contains(x, z) {
                        indoor.push((x, z));
                    }
                    return;
                }
                areas_mask.set(x, z);
                if !spec.keeps_trees() {
                    aisle.set(x, z);
                }
                if blocked(spec, x, z) {
                    return;
                }
                surface.set(x, z);
                if spec.rough() {
                    rough.set(x, z);
                } else {
                    rough.clear(x, z);
                }
            };
            fill_rings(&area.rings, &mut mark);
            for ring in &area.rings {
                for w in ring.windows(2) {
                    let (a, b) = (round(w[0]), round(w[1]));
                    for (x, _, z) in crate::bresenham::bresenham_line(a.0, 0, a.1, b.0, 0, b.1) {
                        mark(x, z);
                    }
                }
            }
            if spec.indoor || spec.keeps_trees() {
                continue;
            }
            let edge = spec.aisle_margin() * 1.4 * scale;
            for ring in &area.rings {
                for w in ring.windows(2) {
                    for_band(w[0], w[1], edge, &mut |x, z, d, _| {
                        if in_world(x, z) && d <= margin(spec, x, z) {
                            aisle.set(x, z);
                        }
                    });
                }
            }
        }

        let mut order: Vec<usize> = (0..lines.len()).collect();
        order.sort_by_key(|&i| !lines[i].spec.rough());
        for &i in &order {
            let line = &lines[i];
            let spec = &line.spec;
            let half = spec.width() * scale / 2.0;
            let core = (1.5 * scale).max(1.0).min(half);
            let reach = half * 1.08 + spec.aisle_margin() * 1.4 * scale;
            for w in line.pts.windows(2) {
                for_band(w[0], w[1], reach, &mut |x, z, d, q| {
                    if !in_world(x, z) {
                        return;
                    }
                    if spec.indoor {
                        if d <= half && inputs.footprints.contains(x, z) {
                            indoor.push((x, z));
                        }
                        return;
                    }
                    // Inside a mapped run area the area is the run's width.
                    let (qx, qz) = round(q);
                    let own = if areas_mask.contains(qx, qz) {
                        core
                    } else {
                        half * wobble(x, z)
                    };
                    if d <= own + margin(spec, x, z) && !spec.keeps_trees() {
                        aisle.set(x, z);
                    }
                    if d > own || blocked(spec, x, z) {
                        return;
                    }
                    surface.set(x, z);
                    if spec.rough() {
                        rough.set(x, z);
                    } else {
                        rough.clear(x, z);
                    }
                });
            }
        }

        // Two classic tracks, a groove each: on their own, or beside a skating lane.
        if scale >= 0.75 {
            for line in &lines {
                let offsets: &[f64] = match line.spec.grooming {
                    Grooming::Classic if line.spec.kind == Kind::Nordic => &[-1.0, 1.0],
                    Grooming::ClassicSkating => &[1.0, 3.0],
                    _ => continue,
                };
                if line.spec.indoor || line.spec.width() * scale < 3.0 {
                    continue;
                }
                let ns = normals(&line.pts);
                for (i, w) in line.pts.windows(2).enumerate() {
                    let len = (w[1].0 - w[0].0).hypot(w[1].1 - w[0].1);
                    let steps = (len * 2.0).ceil().max(1.0) as usize;
                    for k in 0..=steps {
                        let t = k as f64 / steps as f64;
                        let (nx, nz) = (
                            ns[i].0 * (1.0 - t) + ns[i + 1].0 * t,
                            ns[i].1 * (1.0 - t) + ns[i + 1].1 * t,
                        );
                        let p = (
                            w[0].0 + (w[1].0 - w[0].0) * t,
                            w[0].1 + (w[1].1 - w[0].1) * t,
                        );
                        for &o in offsets {
                            let o = o * scale;
                            let (x, z) = round((p.0 + nx * o, p.1 + nz * o));
                            if surface.contains(x, z) {
                                groove.set(x, z);
                            }
                        }
                    }
                }
            }
        }

        indoor.sort_unstable();
        indoor.dedup();
        let mut index = PisteIndex {
            poles: Vec::new(),
            boards: Vec::new(),
            indoor,
            surface: None,
            groove: None,
            rough: None,
            aisle: None,
        };
        index.poles = plan_poles(&lines, &surface, conv, scale, inputs);
        index.boards = plan_boards(&lines, &surface, conv, scale, inputs);
        let keep = |m: Cells| (!m.is_empty()).then_some(m);
        index.surface = keep(surface);
        index.groove = keep(groove);
        index.rough = keep(rough);
        index.aisle = keep(aisle);
        index
    }

    pub fn is_empty(&self) -> bool {
        self.surface.is_none() && self.aisle.is_none() && self.indoor.is_empty()
    }

    /// One line for the run log: how much snow, how many poles and boards.
    pub fn summary(&self) -> Option<String> {
        let snow = self.surface.as_ref().map_or(0, Cells::count) + self.indoor.len();
        (!self.is_empty()).then(|| {
            format!(
                "  Ski runs: {snow} blocks of snow, {} poles, {} boards",
                self.poles.len(),
                self.boards.len()
            )
        })
    }

    /// The snow a run lays at (x, z), if any.
    #[inline]
    pub fn ground(&self, x: i32, z: i32) -> Option<PisteGround> {
        if !self.surface.as_ref()?.contains(x, z) {
            return None;
        }
        Some(if self.groove.as_ref().is_some_and(|g| g.contains(x, z)) {
            PisteGround::Groove
        } else if self.rough.as_ref().is_some_and(|r| r.contains(x, z)) {
            PisteGround::Rough
        } else {
            PisteGround::Groomed
        })
    }

    /// True where a run or its cleared edge keeps trees off.
    #[inline]
    pub fn in_aisle(&self, x: i32, z: i32) -> bool {
        self.aisle.as_ref().is_some_and(|a| a.contains(x, z))
    }

    /// Places the poles, boards and indoor snow this editor owns.
    pub fn place(&self, editor: &mut WorldEditor) {
        if self.poles.is_empty() && self.boards.is_empty() && self.indoor.is_empty() {
            return;
        }
        for board in &self.boards {
            place_board(editor, board);
        }
        for pole in &self.poles {
            if !editor.owns(pole.x, pole.z) || !editor.in_bounds(pole.x, pole.z) {
                continue;
            }
            let y = editor.get_ground_level(pole.x, pole.z);
            if editor.is_lc_water(pole.x, pole.z)
                || editor.get_block_absolute(pole.x, y, pole.z) == Some(WATER)
                || (1..=2).any(|dy| occupied(editor, pole.x, y + dy, pole.z))
            {
                continue;
            }
            editor.set_block_absolute(pole.lower, pole.x, y + 1, pole.z, Some(LOOSE_PLANTS), None);
            match &pole.marker {
                Some(marker) => {
                    editor.set_block_absolute(
                        marker.plate,
                        pole.x,
                        y + 2,
                        pole.z,
                        Some(LOOSE_PLANTS),
                        None,
                    );
                    if let (Some(key), Some(ctx)) = (&marker.key, editor.signage()) {
                        if editor.place_decal_panel(
                            pole.x,
                            y + 2,
                            pole.z,
                            marker.facing,
                            key,
                            false,
                            true,
                        ) {
                            ctx.note("run markers", pole.x, y + 2, pole.z);
                        }
                    }
                }
                None => editor.set_block_absolute(
                    pole.upper,
                    pole.x,
                    y + 2,
                    pole.z,
                    Some(LOOSE_PLANTS),
                    None,
                ),
            }
        }
        for &(x, z) in &self.indoor {
            if editor.owns(x, z) {
                snow_indoor_floor(editor, x, z);
            }
        }
    }
}

/// The whole length of a piste way the area cuts, then each kept node's place along it.
pub const ALONG_TAG: &str = "arnis:piste_along";

/// Whether tags draw a run as a line, closed or not; `area=yes` and snow parks are areas.
fn is_run_line(tags: &HashMap<String, String>, closed: bool) -> bool {
    spec(tags).is_some_and(|s| {
        !(closed && (tags.get("area").is_some_and(|v| v == "yes") || s.kind == Kind::Playground))
    })
}

/// The nodes an area keeps of a run line, and the tag that places them on the whole way.
pub type KeptLine = (Vec<ProcessedNode>, Option<(String, String)>);

/// A run line clipped as a line, with the place tag when it reaches past the area's own box.
pub fn keep_line(
    tags: &HashMap<String, String>,
    nodes: &[ProcessedNode],
    clip: &XZBBox,
    own: &XZBBox,
) -> Option<KeptLine> {
    let closed = nodes.len() >= 4 && nodes.first().map(|n| n.id) == nodes.last().map(|n| n.id);
    if nodes.len() < 2 || !is_run_line(tags, closed) {
        return None;
    }
    let kept = crate::clipping::clip_line_to_bbox(nodes, clip);
    let outside = nodes
        .iter()
        .any(|n| !own.contains(&crate::coordinate_system::cartesian::XZPoint::new(n.x, n.z)));
    let along = (outside && !kept.is_empty()).then(|| along_tag(nodes, &kept));
    Some((kept, along))
}

/// A run line cut again at a later edge, its places still on the whole way.
pub fn recut_line(
    tags: &HashMap<String, String>,
    nodes: &[ProcessedNode],
    clip: &XZBBox,
) -> Option<KeptLine> {
    let Some((total, places)) = read_along(tags, nodes.len()) else {
        return keep_line(tags, nodes, clip, clip);
    };
    let kept = crate::clipping::clip_line_to_bbox(nodes, clip);
    if kept.is_empty() {
        return Some((kept, None));
    }
    let (at, on) = places_on(nodes, &kept);
    let whole = on.into_iter().map(|(i, p)| {
        let j = (i + 1).min(places.len() - 1);
        let len = at[j] - at[i];
        let t = if len > 0.0 {
            ((p - at[i]) / len).clamp(0.0, 1.0)
        } else {
            0.0
        };
        places[i] + (places[j] - places[i]) * t
    });
    let tag = along_value(total, whole);
    Some((kept, Some(tag)))
}

/// Each kept node's place along the whole way, found in order so a loop's ends stay apart.
fn along_tag(whole: &[ProcessedNode], kept: &[ProcessedNode]) -> (String, String) {
    let (at, on) = places_on(whole, kept);
    along_value(at[at.len() - 1], on.into_iter().map(|(_, p)| p))
}

fn along_value(total: f64, places: impl Iterator<Item = f64>) -> (String, String) {
    let places: Vec<String> = places.map(|p| format!("{p:.1}")).collect();
    (
        ALONG_TAG.to_string(),
        format!("{total:.1}|{}", places.join(",")),
    )
}

/// The way's length at each node, and each kept node's segment of it and place along it.
fn places_on(whole: &[ProcessedNode], kept: &[ProcessedNode]) -> (Vec<f64>, Vec<(usize, f64)>) {
    let w: Vec<(f64, f64)> = whole.iter().map(|n| (n.x as f64, n.z as f64)).collect();
    let mut at = vec![0.0];
    for s in w.windows(2) {
        at.push(at[at.len() - 1] + (s[1].0 - s[0].0).hypot(s[1].1 - s[0].1));
    }
    let mut from = 0;
    let mut places = Vec::with_capacity(kept.len());
    for n in kept {
        let p = (n.x as f64, n.z as f64);
        let mut best = (f64::MAX, from, 0.0);
        for i in from..w.len().saturating_sub(1) {
            let (a, b) = (w[i], w[i + 1]);
            let (dx, dz) = (b.0 - a.0, b.1 - a.1);
            let len2 = (dx * dx + dz * dz).max(1e-9);
            let t = (((p.0 - a.0) * dx + (p.1 - a.1) * dz) / len2).clamp(0.0, 1.0);
            let d = (p.0 - a.0 - dx * t).hypot(p.1 - a.1 - dz * t);
            if d < best.0 {
                best = (d, i, at[i] + len2.sqrt() * t);
            }
            // A clipped corner lies within rounding of the way.
            if d <= 1.5 {
                break;
            }
        }
        from = best.1;
        places.push((best.1, best.2));
    }
    (at, places)
}

/// The whole way's length and each node's place on it, from the tag.
fn read_along(tags: &HashMap<String, String>, nodes: usize) -> Option<(f64, Vec<f64>)> {
    let (total, places) = tags.get(ALONG_TAG)?.split_once('|')?;
    let places: Vec<f64> = places
        .split(',')
        .map(str::parse)
        .collect::<Result<_, _>>()
        .ok()?;
    (places.len() == nodes).then_some((total.parse().ok()?, places))
}

enum Shape {
    Line,
    Area,
}

/// How a piste way is built, or `None` where it is not: off the ground, or a road before winter.
fn shape(way: &ProcessedWay, winter: bool) -> Option<(Spec, Shape)> {
    if way.nodes.len() < 2 {
        return None;
    }
    let spec = spec(&way.tags)?;
    if spec.off_ground || (spec.car_road && !winter) {
        return None;
    }
    let (first, last) = (&way.nodes[0], &way.nodes[way.nodes.len() - 1]);
    let closed = way.nodes.len() >= 4 && (first.x, first.z) == (last.x, last.z);
    let area = closed
        && (way.tags.get("area").is_some_and(|v| v == "yes") || spec.kind == Kind::Playground);
    Some((spec, if area { Shape::Area } else { Shape::Line }))
}

/// One stretch of a run line, nodes `i0..=i1` of the way, turned to run downhill.
fn run_line(
    way: &ProcessedWay,
    spec: &Spec,
    pts: &[(f64, f64)],
    (i0, i1): (usize, usize),
    along: &Option<(f64, Vec<f64>)>,
    inputs: &Inputs,
) -> Line {
    let (first, last) = (&way.nodes[i0], &way.nodes[i1]);
    let invented = |n: &ProcessedNode| crate::clipping::is_invented_node_id(n.id);
    let cut = along.is_some() || way.nodes[i0..=i1].iter().any(invented);
    // An end is cut where the area, not the way, ends the stretch.
    let (start_cut, end_cut) = match along {
        Some((total, places)) => (places[i0] > 0.5, places[i1] < total - 0.5),
        None => (invented(first), invented(last)),
    };
    let h = |p: (f64, f64)| (inputs.height)(p.0 as i32, p.1 as i32);
    let rise = f64::from(h(pts[pts.len() - 1]) - h(pts[0]));
    let length: f64 = pts
        .windows(2)
        .map(|w| (w[1].0 - w[0].0).hypot(w[1].1 - w[0].1))
        .sum();
    let climbs = spec.kind == Kind::Downhill && rise > 2.0;
    // A whole way mapped uphill turns; a cut one only alone and clearly, as neighbours must agree.
    let turn = climbs && (!cut || (!inputs.pieces && rise > (0.05 * length).max(8.0)));
    let mut pts = pts.to_vec();
    let mut top = (first, start_cut);
    let mut from = along.as_ref().map_or(0.0, |(_, places)| places[i0]);
    if turn {
        pts.reverse();
        top = (last, end_cut);
        from = along
            .as_ref()
            .map_or(0.0, |(total, places)| total - places[i1]);
    }
    let xz = inputs.xzbbox;
    let (node, top_cut) = top;
    // A cut stretch that climbs as mapped and stays so has its top elsewhere.
    let cut_top = top_cut
        || (cut && climbs && !turn)
        || invented(node)
        || node.x <= xz.min_x()
        || node.x >= xz.max_x()
        || node.z <= xz.min_z()
        || node.z >= xz.max_z();
    Line {
        spec: spec.clone(),
        pts,
        cut_top,
        along: from,
    }
}

/// Every run as lines and areas, downhill lines turned to run downhill.
fn collect(elements: &[ProcessedElement], inputs: &Inputs) -> (Vec<Line>, Vec<Area>) {
    let mut lines = Vec::new();
    let mut areas = Vec::new();
    for element in elements {
        match element {
            ProcessedElement::Way(way) => {
                let Some((spec, shape)) = shape(way, inputs.winter) else {
                    continue;
                };
                let pts: Vec<(f64, f64)> =
                    way.nodes.iter().map(|n| (n.x as f64, n.z as f64)).collect();
                if let Shape::Area = shape {
                    areas.push(Area {
                        spec,
                        rings: vec![pts],
                    });
                    continue;
                }
                let along = read_along(&way.tags, way.nodes.len());
                // Where the way left the clip box and came back, each stretch is its own run.
                let mut breaks = vec![0];
                if let Some((_, places)) = &along {
                    for k in 1..pts.len() {
                        let step = (pts[k].0 - pts[k - 1].0).hypot(pts[k].1 - pts[k - 1].1);
                        if places[k] - places[k - 1] > step * 1.05 + 2.0 {
                            breaks.extend([k - 1, k]);
                        }
                    }
                }
                breaks.push(pts.len() - 1);
                for &[i0, i1] in breaks.as_chunks::<2>().0 {
                    if i1 > i0 {
                        lines.push(run_line(
                            way,
                            &spec,
                            &pts[i0..=i1],
                            (i0, i1),
                            &along,
                            inputs,
                        ));
                    }
                }
            }
            ProcessedElement::Relation(rel) => {
                let Some(spec) = spec(&rel.tags) else {
                    continue;
                };
                if spec.off_ground {
                    continue;
                }
                let rings: Vec<Vec<(f64, f64)>> = rel
                    .members
                    .iter()
                    .filter(|m| {
                        matches!(
                            m.role,
                            ProcessedMemberRole::Outer | ProcessedMemberRole::Inner
                        )
                    })
                    .filter(|m| {
                        let n = &m.way.nodes;
                        n.len() >= 4 && (n[0].x, n[0].z) == (n[n.len() - 1].x, n[n.len() - 1].z)
                    })
                    .map(|m| {
                        m.way
                            .nodes
                            .iter()
                            .map(|n| (n.x as f64, n.z as f64))
                            .collect()
                    })
                    .collect();
                if !rings.is_empty() {
                    areas.push(Area { spec, rings });
                }
            }
            _ => {}
        }
    }
    (lines, areas)
}

/// The last snow cell walking from p along `dir`, or `None` short of an edge or at the world's.
fn edge_cell(
    surface: &Cells,
    world: &XZBBox,
    p: (f64, f64),
    dir: (f64, f64),
    reach: f64,
) -> Option<(i32, i32)> {
    let start = round(p);
    if !surface.contains(start.0, start.1) {
        return None;
    }
    let mut last = start;
    let mut outside = 0;
    let mut k = 0.5;
    while k <= reach {
        let c = round((p.0 + dir.0 * k, p.1 + dir.1 * k));
        if !world.contains(&crate::coordinate_system::cartesian::XZPoint::new(c.0, c.1)) {
            return None;
        }
        if surface.contains(c.0, c.1) {
            last = c;
            outside = 0;
        } else {
            outside += 1;
            if outside >= 3 {
                return Some(last);
            }
        }
        k += 0.5;
    }
    None
}

/// Arc-length stations along a polyline: point, unit direction.
fn stations(pts: &[(f64, f64)], spacing: f64, offset: f64) -> Vec<((f64, f64), (f64, f64))> {
    let mut out = Vec::new();
    let mut next = offset;
    let mut walked = 0.0;
    for w in pts.windows(2) {
        let (dx, dz) = (w[1].0 - w[0].0, w[1].1 - w[0].1);
        let len = dx.hypot(dz);
        if len < 1e-6 {
            continue;
        }
        while next <= walked + len {
            let t = (next - walked) / len;
            out.push(((w[0].0 + dx * t, w[0].1 + dz * t), (dx / len, dz / len)));
            next += spacing;
        }
        walked += len;
    }
    out
}

fn plan_poles(
    lines: &[Line],
    surface: &Cells,
    conv: Convention,
    scale: f64,
    inputs: &Inputs,
) -> Vec<Pole> {
    let mut poles: Vec<Pole> = Vec::new();
    // Poles closer than this to another on the same edge are left out.
    let min_gap = (6.0 * scale).max(3.0);
    let cell = min_gap.ceil() as i32;
    let mut taken: HashMap<(i32, i32), Vec<(i32, i32)>> = HashMap::new();
    for line in lines {
        let spec = &line.spec;
        if spec.indoor {
            continue;
        }
        let half = spec.width() * scale / 2.0;
        let spacing = (spec.pole_spacing() * scale).max(8.0);
        // A line through a mapped area finds the area's edges further out.
        let reach = (half * 1.5 + 6.0).max(70.0 * scale);
        for (right, offset) in [(true, spacing * 0.25), (false, spacing * 0.75)] {
            let Some((lower, upper)) = spec.pole(conv, right) else {
                continue;
            };
            let plate = spec.mark(conv);
            let marker_key = spec.marker_key(conv);
            // Stations keep the whole way's spacing, wherever this piece of it starts.
            let phase = (offset - line.along).rem_euclid(spacing);
            for (i, (p, t)) in stations(&line.pts, spacing, phase).into_iter().enumerate() {
                let i = ((line.along + phase - offset) / spacing).round() as i64 + i as i64;
                let side = if right { (-t.1, t.0) } else { (t.1, -t.0) };
                let Some((x, z)) = edge_cell(surface, inputs.xzbbox, p, side, reach) else {
                    continue;
                };
                if inputs.water.contains(x, z) {
                    continue;
                }
                let key = (x.div_euclid(cell), z.div_euclid(cell));
                let near = (-1..=1).any(|dx| {
                    (-1..=1).any(|dz| {
                        taken.get(&(key.0 + dx, key.1 + dz)).is_some_and(|v| {
                            v.iter().any(|&(ox, oz)| {
                                (((ox - x).pow(2) + (oz - z).pow(2)) as f64).sqrt() < min_gap
                            })
                        })
                    })
                });
                if near {
                    continue;
                }
                taken.entry(key).or_default().push((x, z));
                let marker =
                    (right && spec.kind == Kind::Downhill && i.rem_euclid(3) == 1).then(|| {
                        Marker {
                            plate: concrete(mark_colour(plate)),
                            facing: uphill_facing(t),
                            key: marker_key.clone(),
                        }
                    });
                poles.push(Pole {
                    x,
                    z,
                    lower: pane(if marker.is_some() {
                        mark_colour(plate)
                    } else {
                        lower
                    }),
                    upper: pane(upper),
                    marker,
                });
            }
        }
    }
    poles
}

/// A board at the top of each named or numbered run, beside its right edge, facing uphill.
fn plan_boards(
    lines: &[Line],
    surface: &Cells,
    conv: Convention,
    scale: f64,
    inputs: &Inputs,
) -> Vec<Board> {
    // A run mapped as several ways is one run: its top is the start no other way ends at.
    let mut runs: BTreeMap<(Kind, String, String), Vec<&Line>> = BTreeMap::new();
    for line in lines {
        let spec = &line.spec;
        if spec.indoor || !matches!(spec.kind, Kind::Downhill | Kind::Nordic | Kind::Sled) {
            continue;
        }
        if spec.name.is_none() && spec.number.is_none() {
            continue;
        }
        let key = (
            spec.kind,
            spec.name.clone().unwrap_or_default(),
            spec.number.clone().unwrap_or_default(),
        );
        runs.entry(key).or_default().push(line);
    }
    let mut boards = Vec::new();
    for parts in runs.values() {
        let height = |l: &&&Line| (inputs.height)(l.pts[0].0 as i32, l.pts[0].1 as i32);
        // A start another part ends at is no top; a loop that only meets itself keeps its own.
        let top = parts
            .iter()
            .enumerate()
            .filter(|&(i, l)| {
                let s = l.pts[0];
                !parts.iter().enumerate().any(|(j, o)| {
                    let e = o.pts[o.pts.len() - 1];
                    j != i && (e.0 - s.0).hypot(e.1 - s.1) < 3.0
                })
            })
            .map(|(_, l)| l)
            .max_by_key(height)
            .or_else(|| parts.iter().max_by_key(height));
        let Some(line) = top.filter(|l| !l.cut_top) else {
            continue;
        };
        let spec = &line.spec;
        // The first spot below the top on the run's own snow: a top station's hall is not.
        let step = scale.max(1.0);
        let Some(((px, pz), t)) = stations(&line.pts, 2.0 * step, 3.0 * step)
            .into_iter()
            .take(30)
            .find(|&(p, _)| {
                let (x, z) = round(p);
                surface.contains(x, z)
            })
        else {
            continue;
        };
        let half = spec.width() * scale / 2.0;
        let facing = uphill_facing(t);
        let (rx, rz) = board_right(facing);
        // Off the snow and off any road, a few blocks past the edge.
        let free = |x: i32, z: i32| {
            !surface.contains(x, z)
                && !inputs.water.contains(x, z)
                && !inputs.carriageway.contains(x, z)
                && !inputs.footprints.contains(x, z)
        };
        let edges: Vec<((f64, f64), (i32, i32))> = [(-t.1, t.0), (t.1, -t.0)]
            .into_iter()
            .filter_map(|side| {
                edge_cell(
                    surface,
                    inputs.xzbbox,
                    (px, pz),
                    side,
                    (half * 1.5 + 6.0).max(70.0 * scale),
                )
                .map(|e| (side, e))
            })
            .collect();
        let beside = edges.iter().find_map(|&(side, edge)| {
            (2..=4).find_map(|k| {
                let off = k as f64 * scale.max(1.0);
                let c = round((edge.0 as f64 + side.0 * off, edge.1 as f64 + side.1 * off));
                (free(c.0, c.1) && free(c.0 + rx, c.1 + rz)).then_some(c)
            })
        });
        // Where other runs crowd the top, the board stands on the run's own edge.
        let on_edge = || {
            let road = |x: i32, z: i32| {
                inputs.carriageway.contains(x, z) || inputs.footprints.contains(x, z)
            };
            edges
                .iter()
                .map(|&(_, e)| e)
                .find(|&(x, z)| !road(x, z) && !road(x + rx, z + rz))
        };
        let placed = beside.or_else(on_edge);
        let Some((x, z)) = placed else {
            continue;
        };
        let mark = spec.mark(conv);
        boards.push(Board {
            x,
            z,
            facing,
            colour: concrete(mark_colour(mark)),
            key: spec.board_key(conv),
        });
    }
    boards
}

/// Item frame facing of a face turned uphill, against the run's direction `t`.
fn uphill_facing(t: (f64, f64)) -> i8 {
    let up = (-t.0, -t.1);
    if up.0.abs() >= up.1.abs() {
        if up.0 >= 0.0 {
            5
        } else {
            4
        }
    } else if up.1 >= 0.0 {
        3
    } else {
        2
    }
}

/// Along the board, to the viewer's right of a face pointing `facing`.
fn board_right(facing: i8) -> (i32, i32) {
    match facing {
        2 => (-1, 0),
        3 => (1, 0),
        4 => (0, 1),
        _ => (0, -1),
    }
}

/// Two spruce posts and a two-block plate in the run's colour, its decal facing uphill.
fn place_board(editor: &mut WorldEditor, board: &Board) {
    let (rx, rz) = board_right(board.facing);
    let cols = [(board.x, board.z), (board.x + rx, board.z + rz)];
    if !editor.owns(board.x, board.z) || cols.iter().any(|&(x, z)| !editor.in_bounds(x, z)) {
        return;
    }
    let grounds: Vec<i32> = cols
        .iter()
        .map(|&(x, z)| editor.get_ground_level(x, z))
        .collect();
    let plate_y = grounds.iter().copied().max().unwrap_or(0) + 3;
    let free = cols.iter().zip(&grounds).all(|(&(x, z), &g)| {
        editor.get_block_absolute(x, g, z) != Some(WATER)
            && (g + 1..=plate_y).all(|y| !occupied(editor, x, y, z))
    });
    if !free {
        return;
    }
    for (&(x, z), &g) in cols.iter().zip(&grounds) {
        for y in g + 1..plate_y {
            editor.set_block_absolute(SPRUCE_FENCE, x, y, z, Some(LOOSE_PLANTS), None);
        }
        editor.set_block_absolute(board.colour, x, plate_y, z, Some(LOOSE_PLANTS), None);
    }
    if let (Some(key), Some(ctx)) = (&board.key, editor.signage()) {
        if editor.place_decal_panel(board.x, plate_y, board.z, board.facing, key, false, true) {
            ctx.note("ski run boards", board.x, plate_y, board.z);
        }
    }
}

/// Whether a cell holds anything but air or a loose plant, which a pole may replace.
fn occupied(editor: &WorldEditor, x: i32, y: i32, z: i32) -> bool {
    editor
        .get_block_absolute(x, y, z)
        .is_some_and(|b| b != AIR && !LOOSE_PLANTS.contains(&b))
}

/// A thin cover of snow on the floor of an indoor run's hall.
fn snow_indoor_floor(editor: &mut WorldEditor, x: i32, z: i32) {
    let ground = editor.get_ground_level(x, z);
    for y in ground..ground + 24 {
        let here = editor.get_block_absolute(x, y, z);
        if here.is_some_and(|b| b != AIR) {
            continue;
        }
        let floor = editor.get_block_absolute(x, y - 1, z);
        if floor.is_some_and(|b| b != AIR && !LOOSE_PLANTS.contains(&b)) {
            editor.set_block_absolute(SNOW_LAYERS[1], x, y, z, None, None);
        }
        return;
    }
}

/// Blocks a run's snow never replaces.
const KEEP: &[Block] = &[WATER, BEDROCK];

/// Lays a run's snow on a column: a snow block and the layers that follow the true slope.
pub fn lay_snow(
    editor: &mut WorldEditor,
    x: i32,
    ground_y: i32,
    z: i32,
    rise: Option<f64>,
    kind: PisteGround,
) {
    editor.set_block_absolute(SNOW_BLOCK, x, ground_y, z, None, Some(KEEP));
    if editor.get_block_absolute(x, ground_y, z) != Some(SNOW_BLOCK) {
        return;
    }
    // What grew here before the run was laid goes under the snow.
    for dy in [2, 1] {
        editor.set_block_absolute(AIR, x, ground_y + dy, z, Some(LOOSE_PLANTS), None);
    }
    // A column whose block falls short of the true ground takes the deepest layer, not none.
    let smooth = rise.map_or(0, |r| ((r * 8.0).round() as i32).clamp(0, 7));
    let eighths = match kind {
        PisteGround::Groomed => smooth,
        PisteGround::Groove => smooth - 3,
        PisteGround::Rough => {
            let bump = patch_noise(x, z, 3, SALT_ROUGH);
            smooth + ((bump - 0.5) * 7.0).round() as i32
        }
    }
    .clamp(-7, 7);
    if eighths > 0 {
        editor.set_block_absolute(
            SNOW_LAYERS[eighths as usize - 1],
            x,
            ground_y + 1,
            z,
            None,
            None,
        );
    } else if eighths < 0 {
        editor.set_block_absolute(
            SNOW_LAYERS[(8 + eighths) as usize - 1],
            x,
            ground_y,
            z,
            Some(&[SNOW_BLOCK]),
            None,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::osm_parser::{ProcessedNode, ProcessedWay};

    fn tags(pairs: &[(&str, &str)]) -> HashMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    fn way(id: u64, pts: &[(i32, i32)], t: &[(&str, &str)]) -> ProcessedElement {
        ProcessedElement::Way(ProcessedWay {
            id,
            nodes: pts
                .iter()
                .enumerate()
                .map(|(i, &(x, z))| ProcessedNode {
                    id: id * 100 + i as u64,
                    tags: Default::default(),
                    x,
                    z,
                })
                .collect(),
            tags: tags(t),
        })
    }

    struct World {
        bbox: XZBBox,
        empty: CoordinateBitmap,
        roads: CoordinateBitmap,
        pieces: bool,
        height: fn(i32, i32) -> i32,
    }

    impl World {
        fn new() -> Self {
            let bbox = XZBBox::rect_from_min_max(0, 0, 399, 399).unwrap();
            World {
                empty: CoordinateBitmap::new(&bbox),
                roads: CoordinateBitmap::new(&bbox),
                bbox,
                pieces: false,
                // Ground falls to the south, so a run mapped southwards runs downhill.
                height: |_x, z| 400 - z,
            }
        }

        fn build(&self, elements: &[ProcessedElement], winter: bool) -> PisteIndex {
            self.build_in(elements, &self.bbox, winter)
        }

        /// As one piece of a larger job would plan it: only its own box is its world.
        fn build_in(
            &self,
            elements: &[ProcessedElement],
            world: &XZBBox,
            winter: bool,
        ) -> PisteIndex {
            let height = |x: i32, z: i32| (self.height)(x, z);
            PisteIndex::build(
                elements,
                &Inputs {
                    xzbbox: world,
                    scale: 1.0,
                    region: SignRegion::Germanic,
                    winter,
                    pieces: self.pieces,
                    carriageway: &self.roads,
                    footprints: &self.empty,
                    water: &self.empty,
                    height: &height,
                },
            )
        }
    }

    #[test]
    fn width_follows_the_tags_then_the_difficulty() {
        let s = |t: &[(&str, &str)]| spec(&tags(t)).unwrap();
        let blue = s(&[("piste:type", "downhill"), ("piste:difficulty", "easy")]);
        let black = s(&[("piste:type", "downhill"), ("piste:difficulty", "advanced")]);
        assert!(blue.width() > black.width());
        let mapped = s(&[("piste:type", "downhill"), ("piste:width", "45 m")]);
        assert_eq!(mapped.width(), 45.0);
        // A road's width is the road's, not the run's.
        let track = s(&[
            ("piste:type", "nordic"),
            ("highway", "track"),
            ("width", "3"),
        ]);
        assert_eq!(track.width(), 4.0);
        let both = s(&[
            ("piste:type", "nordic"),
            ("piste:grooming", "classic+skating"),
        ]);
        assert_eq!(both.grooming, Grooming::ClassicSkating);
        assert!(both.width() > track.width());
        assert!(s(&[("piste:type", "sled")]).width() < 5.0);
    }

    #[test]
    fn ungroomed_and_unbuilt_types_are_skipped() {
        let none = |t: &[(&str, &str)]| spec(&tags(t)).is_none();
        assert!(none(&[("piste:type", "skitour")]));
        assert!(none(&[("piste:type", "hike")]));
        assert!(none(&[("piste:type", "fatbike")]));
        assert!(none(&[
            ("piste:type", "nordic"),
            ("piste:grooming", "backcountry")
        ]));
        assert!(none(&[("highway", "track")]));
        let route = spec(&tags(&[
            ("piste:type", "downhill"),
            ("piste:difficulty", "freeride"),
        ]));
        assert_eq!(route.unwrap().grooming, Grooming::Backcountry);
        let shared = spec(&tags(&[("piste:type", "hike;downhill")])).unwrap();
        assert_eq!(shared.kind, Kind::Downhill);
    }

    #[test]
    fn difficulty_colours_follow_the_region() {
        let s = |d: &str| {
            spec(&tags(&[
                ("piste:type", "downhill"),
                ("piste:difficulty", d),
            ]))
            .unwrap()
        };
        use PisteColour::*;
        assert_eq!(
            s("easy").pole(Convention::Europe, false),
            Some((Blue, Blue))
        );
        assert_eq!(
            s("easy").pole(Convention::Europe, true),
            Some((Blue, Orange))
        );
        assert_eq!(
            s("intermediate").pole(Convention::Alps, false),
            Some((Red, Red))
        );
        assert_eq!(
            s("advanced").pole(Convention::Europe, false),
            Some((Black, Black))
        );
        assert_eq!(
            s("expert").pole(Convention::Alps, false),
            Some((Black, Black))
        );
        // Ski routes are orange in the Alps, yellow elsewhere in Europe.
        assert_eq!(
            s("freeride").pole(Convention::Alps, false),
            Some((Orange, Orange))
        );
        assert_eq!(
            s("freeride").pole(Convention::Europe, false),
            Some((Yellow, Yellow))
        );
        assert_eq!(
            s("expert").pole(Convention::Europe, false),
            Some((Black, Black))
        );
        assert_eq!(
            s("novice").pole(Convention::Europe, false),
            Some((Green, Green))
        );
        // North America marks every edge orange and rates on the board.
        assert_eq!(
            s("easy").pole(Convention::NorthAmerica, false),
            Some((Orange, Orange))
        );
        assert_eq!(
            s("easy").mark(Convention::NorthAmerica),
            PisteMark::Symbol(PisteSymbol::GreenCircle)
        );
        assert_eq!(
            s("intermediate").mark(Convention::NorthAmerica),
            PisteMark::Symbol(PisteSymbol::BlueSquare)
        );
        assert_eq!(
            s("expert").mark(Convention::NorthAmerica),
            PisteMark::Symbol(PisteSymbol::DoubleBlackDiamond)
        );
        // Japan rates green, red and black.
        assert_eq!(s("easy").mark(Convention::Japan), PisteMark::Plate(Green));
        assert_eq!(
            s("intermediate").mark(Convention::Japan),
            PisteMark::Plate(Red)
        );
        assert_eq!(
            s("easy").pole(Convention::Japan, true),
            Some((Yellow, Black))
        );
        assert_eq!(Convention::of(SignRegion::Canada), Convention::NorthAmerica);
        assert_eq!(Convention::of(SignRegion::Germanic), Convention::Alps);
        // Sled runs get no poles, nordic ones only on one side.
        let sled = spec(&tags(&[("piste:type", "sled")])).unwrap();
        assert_eq!(sled.pole(Convention::Europe, true), None);
        let nordic = spec(&tags(&[("piste:type", "nordic")])).unwrap();
        assert!(nordic.pole(Convention::Europe, true).is_some());
        assert_eq!(nordic.pole(Convention::Europe, false), None);
    }

    #[test]
    fn a_run_is_snow_its_width_and_keeps_trees_further_off() {
        let w = World::new();
        let run = way(
            1,
            &[(200, 60), (200, 380)],
            &[("piste:type", "downhill"), ("piste:difficulty", "easy")],
        );
        let index = w.build(&[run], false);
        assert_eq!(index.ground(200, 200), Some(PisteGround::Groomed));
        assert!(index.ground(212, 200).is_some() && index.ground(188, 200).is_some());
        assert!(index.ground(220, 200).is_none());
        // Trunks stay off the snow and a few blocks past its edge.
        for x in 180..=220 {
            if index.ground(x, 200).is_some() {
                assert!(index.in_aisle(x, 200));
            }
        }
        let edge = (200..260)
            .find(|&x| index.ground(x, 200).is_none())
            .unwrap();
        assert!(index.in_aisle(edge, 200) && !index.in_aisle(edge + 20, 200));
        // The clearing ends with the run: snow at its top, forest well beyond it.
        assert!(index.ground(200, 62).is_some() && index.in_aisle(200, 50));
        assert!(!index.in_aisle(200, 30) && index.ground(200, 30).is_none());
    }

    /// The way as an area sees it: clipped to its padded box, as the parser does.
    fn piece_of(element: &ProcessedElement, clip: &XZBBox, own: &XZBBox) -> ProcessedElement {
        let ProcessedElement::Way(w) = element else {
            unreachable!()
        };
        let (nodes, along) = keep_line(&w.tags, &w.nodes, clip, own).unwrap();
        let mut tags = w.tags.clone();
        tags.extend(along);
        ProcessedElement::Way(ProcessedWay {
            id: w.id,
            nodes,
            tags,
        })
    }

    #[test]
    fn aisles_hold_across_tile_seams() {
        let mut w = World::new();
        w.pieces = true;
        let run = way(1, &[(10, 10), (390, 390)], &[("piste:type", "downhill")]);
        let whole = w.build(std::slice::from_ref(&run), false);
        let rect = |x0, x1| XZBBox::rect_from_min_max(x0, 0, x1, 399).unwrap();
        let (west, east) = (rect(0, 199), rect(200, 399));
        let west_plan = w.build_in(&[piece_of(&run, &rect(-32, 231), &west)], &west, false);
        let east_plan = w.build_in(&[piece_of(&run, &rect(168, 431), &east)], &east, false);
        // Each piece plans its own side of the seam as the whole area would.
        let mut snow = 0;
        for z in 0..400 {
            for x in 190..210 {
                let piece = if x < 200 { &west_plan } else { &east_plan };
                assert_eq!(piece.ground(x, z), whole.ground(x, z), "snow at {x},{z}");
                assert_eq!(
                    piece.in_aisle(x, z),
                    whole.in_aisle(x, z),
                    "aisle at {x},{z}"
                );
                snow += usize::from(whole.ground(x, z).is_some());
            }
        }
        assert!(snow > 300, "{snow}");
    }

    #[test]
    fn poles_keep_off_the_border_and_their_spacing_across_pieces() {
        let mut w = World::new();
        w.pieces = true;
        // The run's band runs past the west border, which is no edge of the run.
        let border = way(1, &[(5, 20), (5, 380)], &[("piste:type", "downhill")]);
        let index = w.build(&[border], false);
        assert!(index.poles.iter().any(|p| p.x > 10));
        assert!(index.poles.iter().all(|p| p.x > 2), "a pole at the border");

        let run = way(
            2,
            &[(200, 20), (200, 380)],
            &[("piste:type", "downhill"), ("piste:ref", "7")],
        );
        let whole = w.build(std::slice::from_ref(&run), false);
        let south = XZBBox::rect_from_min_max(0, 200, 399, 399).unwrap();
        let clip = XZBBox::rect_from_min_max(-32, 168, 431, 431).unwrap();
        let piece = w.build_in(&[piece_of(&run, &clip, &south)], &south, false);
        let poles = |index: &PisteIndex| {
            let mut v: Vec<(i32, i32, bool)> = index
                .poles
                .iter()
                .filter(|p| p.z >= 200)
                .map(|p| (p.x, p.z, p.marker.is_some()))
                .collect();
            v.sort_unstable();
            v
        };
        assert!(poles(&whole).len() >= 8);
        assert_eq!(poles(&piece), poles(&whole));
    }

    fn orange_tops(index: &PisteIndex) -> Vec<i32> {
        index
            .poles
            .iter()
            .filter(|p| p.upper == ORANGE_STAINED_GLASS_PANE)
            .map(|p| p.x)
            .collect()
    }

    #[test]
    fn a_cut_run_mapped_uphill_is_read_alike_and_gets_no_board_at_its_foot() {
        let named = [
            ("piste:type", "downhill"),
            ("piste:name", "Streif"),
            ("piste:ref", "21"),
        ];
        // One area: the run, mapped from its foot, leaves it at the top and is turned.
        let mut w = World::new();
        let up = way(1, &[(200, 380), (200, -100)], &named);
        let index = w.build(&[piece_of(&up, &w.bbox, &w.bbox)], false);
        assert!(index.boards.is_empty());
        let tops = orange_tops(&index);
        assert!(tops.len() >= 4 && tops.iter().all(|&x| x < 200), "{tops:?}");
        assert!(index
            .poles
            .iter()
            .filter_map(|p| p.marker.as_ref())
            .all(|m| m.facing == 2));

        // A run mapped downhill whose top lies outside and whose foot rises a little stays as mapped.
        let mut flat = World::new();
        flat.height = |_x, z| 100 + z.max(0) / 100;
        let down = way(3, &[(200, -100), (200, 395)], &named);
        let index = flat.build(&[piece_of(&down, &flat.bbox, &flat.bbox)], false);
        assert!(index.boards.is_empty(), "a board at the foot");
        let tops = orange_tops(&index);
        assert!(tops.len() >= 4 && tops.iter().all(|&x| x < 200), "{tops:?}");

        // Two pieces of a job, one holding the whole way in its padding: both read it as mapped.
        w.pieces = true;
        let rect = |z0, z1| XZBBox::rect_from_min_max(0, z0, 399, z1).unwrap();
        let (north, south) = (rect(0, 199), rect(200, 399));
        let up = way(2, &[(200, 390), (200, 150)], &named);
        let pad = |r: &XZBBox| {
            XZBBox::rect_from_min_max(
                r.min_x() - 64,
                r.min_z() - 64,
                r.max_x() + 64,
                r.max_z() + 64,
            )
            .unwrap()
        };
        let plans: Vec<PisteIndex> = [north, south]
            .iter()
            .map(|own| w.build_in(&[piece_of(&up, &pad(own), own)], own, false))
            .collect();
        let tops: Vec<i32> = plans.iter().flat_map(orange_tops).collect();
        assert!(tops.len() >= 4, "{tops:?}");
        assert!(
            tops.iter().all(|&x| x > 200) || tops.iter().all(|&x| x < 200),
            "the orange edge switches sides at the seam: {tops:?}"
        );
        assert!(plans.iter().all(|p| p.boards.is_empty()));
    }

    #[test]
    fn a_way_that_leaves_and_comes_back_keeps_its_spacing_and_lays_no_chord() {
        let mut w = World::new();
        w.pieces = true;
        let run = way(
            1,
            &[(100, 100), (600, 100), (600, 600), (250, 600), (250, 300)],
            &[("piste:type", "downhill"), ("piste:ref", "5")],
        );
        let big = XZBBox::rect_from_min_max(-400, -400, 800, 800).unwrap();
        let whole = w.build_in(std::slice::from_ref(&run), &big, false);
        let clip = XZBBox::rect_from_min_max(-32, -32, 431, 431).unwrap();
        let piece = w.build_in(&[piece_of(&run, &clip, &w.bbox)], &w.bbox, false);
        // The clip leaves at (431, 100) and comes back at (250, 431); nothing runs between.
        assert!(whole.ground(250, 320).is_some());
        assert!(piece.ground(340, 265).is_none() && !piece.in_aisle(340, 265));
        let inner = |index: &PisteIndex| {
            let mut v: Vec<(i32, i32, bool)> = index
                .poles
                .iter()
                .filter(|p| (40..=360).contains(&p.x) && (40..=360).contains(&p.z))
                .map(|p| (p.x, p.z, p.marker.is_some()))
                .collect();
            v.sort_unstable();
            v
        };
        assert!(inner(&whole).len() >= 10);
        assert_eq!(inner(&piece), inner(&whole));
    }

    #[test]
    fn a_loop_the_area_cuts_lays_no_snow_along_the_border() {
        let w = World::new();
        let ring = way(
            1,
            &[(100, 100), (500, 100), (500, 300), (100, 300), (100, 100)],
            &[("piste:type", "nordic"), ("piste:name", "Rundloipe")],
        );
        let index = w.build(&[piece_of(&ring, &w.bbox, &w.bbox)], false);
        assert!(index.ground(250, 100).is_some() && index.ground(250, 300).is_some());
        for z in 120..280 {
            for x in 390..400 {
                assert!(index.ground(x, z).is_none(), "snow at {x},{z}");
            }
        }
    }

    #[test]
    fn a_loop_gets_its_board() {
        let w = World::new();
        let named = [
            ("piste:type", "nordic"),
            ("piste:name", "Rundloipe"),
            ("piste:grooming", "classic"),
        ];
        let loop_way = way(
            1,
            &[(100, 100), (300, 100), (300, 300), (100, 300), (100, 100)],
            &named,
        );
        let index = w.build(&[loop_way], false);
        assert_eq!(index.boards.len(), 1);
        // Two parts that close a loop between them get one board too.
        let a = way(2, &[(100, 100), (300, 100), (300, 300)], &named);
        let b = way(3, &[(300, 300), (100, 300), (100, 100)], &named);
        assert_eq!(w.build(&[a, b], false).boards.len(), 1);
    }

    #[test]
    fn car_roads_stay_roads_unless_it_is_winter() {
        let mut w = World::new();
        for x in 0..400 {
            for z in 198..=202 {
                w.roads.set(x, z);
            }
        }
        let run = way(1, &[(200, 20), (200, 380)], &[("piste:type", "downhill")]);
        let summer = w.build(std::slice::from_ref(&run), false);
        assert!(summer.ground(200, 200).is_none());
        assert!(summer.ground(200, 190).is_some());
        // Winter snows only the road a run follows, not one it crosses.
        let winter = w.build(std::slice::from_ref(&run), true);
        assert!(winter.ground(200, 200).is_none());
        let ski_road = way(
            2,
            &[(20, 200), (380, 200)],
            &[("piste:type", "nordic"), ("highway", "unclassified")],
        );
        let both = w.build(&[run, ski_road], true);
        assert!(both.ground(100, 200).is_some());
    }

    #[test]
    fn a_ski_road_on_a_car_road_waits_for_winter() {
        let w = World::new();
        let road = way(
            1,
            &[(200, 20), (200, 380)],
            &[("piste:type", "downhill"), ("highway", "service")],
        );
        assert!(w.build(std::slice::from_ref(&road), false).is_empty());
        let winter = w.build(&[road], true);
        assert!(winter.ground(200, 200).is_some());
        // A ski road keeps about the road's width.
        assert!(winter.ground(206, 200).is_none());
    }

    #[test]
    fn a_track_shared_with_a_nordic_trail_is_groomed_with_grooves() {
        let w = World::new();
        let trail = way(
            1,
            &[(20, 200), (380, 200)],
            &[
                ("piste:type", "nordic"),
                ("highway", "track"),
                ("piste:grooming", "classic"),
            ],
        );
        let index = w.build(&[trail], false);
        assert_eq!(index.ground(100, 200), Some(PisteGround::Groomed));
        assert_eq!(index.ground(100, 199), Some(PisteGround::Groove));
        assert_eq!(index.ground(100, 201), Some(PisteGround::Groove));
        assert!(index.ground(100, 205).is_none());
    }

    #[test]
    fn a_mapped_area_sets_the_width_of_the_line_through_it() {
        let w = World::new();
        let area = way(
            1,
            &[(150, 100), (250, 100), (250, 300), (150, 300), (150, 100)],
            &[("piste:type", "downhill"), ("area", "yes")],
        );
        let line = way(2, &[(160, 50), (160, 350)], &[("piste:type", "downhill")]);
        let index = w.build(&[area, line], false);
        assert!(index.ground(240, 200).is_some());
        // Inside the area the line adds no band past its edge, though its own width would.
        for x in 147..150 {
            for z in 150..250 {
                assert!(index.ground(x, z).is_none(), "snow at {x},{z}");
            }
        }
        // Outside it the line has its own width.
        assert!(index.ground(148, 60).is_some());
    }

    #[test]
    fn poles_stand_on_both_edges_and_a_board_at_the_top() {
        let w = World::new();
        let upper = way(
            1,
            &[(200, 20), (200, 200)],
            &[
                ("piste:type", "downhill"),
                ("piste:ref", "21"),
                ("piste:name", "Streif"),
            ],
        );
        // Mapped uphill: the run is turned before it is planned.
        let lower = way(
            2,
            &[(200, 380), (200, 200)],
            &[
                ("piste:type", "downhill"),
                ("piste:ref", "21"),
                ("piste:name", "Streif"),
            ],
        );
        let index = w.build(&[upper, lower], false);
        let east = index.poles.iter().filter(|p| p.x > 200).count();
        let west = index.poles.iter().filter(|p| p.x < 200).count();
        assert!(east >= 8 && west >= 8, "{east} {west}");
        // Running south, the right edge is the west one, with the orange tops.
        assert!(index
            .poles
            .iter()
            .filter(|p| p.x < 200)
            .all(|p| p.upper == ORANGE_STAINED_GLASS_PANE));
        assert!(index.poles.iter().all(|p| index.ground(p.x, p.z).is_some()));
        assert_eq!(index.boards.len(), 1);
        let board = &index.boards[0];
        assert!(board.z < 40 && index.ground(board.x, board.z).is_none());
        // It faces uphill, to the north.
        assert_eq!(board.facing, 2);
        assert!(matches!(
            &board.key,
            Some(DecalKey::PisteBoard { number, name, .. }) if number == "21" && name == "Streif"
        ));
    }

    #[test]
    fn trees_and_bushes_stay_off_the_run_and_its_edge() {
        use crate::coordinate_system::geographic::LLBBox;
        use crate::element_processing::bush::{place_bush, BushKind};
        use crate::element_processing::tree::{Tree, TreeType};
        use std::sync::Arc;
        let w = World::new();
        let run = way(1, &[(200, 20), (200, 380)], &[("piste:type", "downhill")]);
        let index = Arc::new(w.build(&[run], false));
        let llbbox = LLBBox::new(47.4, 12.3, 47.41, 12.31).unwrap();
        let mut editor = WorldEditor::new(std::env::temp_dir(), &w.bbox, llbbox);
        editor.set_pistes(Arc::clone(&index));
        let column =
            |e: &WorldEditor, x: i32, z: i32| (0..40).any(|y| e.block_exists_absolute(x, y, z));
        let edge = (195..260).find(|&x| !index.in_aisle(x, 100)).unwrap();
        Tree::create(&mut editor, (200, 0, 100), None, None);
        Tree::create(&mut editor, (edge - 1, 0, 100), None, None);
        place_bush(&mut editor, 205, 150, BushKind::Wild);
        assert!(!column(&editor, 200, 100) && !column(&editor, edge - 1, 100));
        assert!(!column(&editor, 205, 150));
        // Past the aisle the forest stands as before.
        Tree::create(&mut editor, (edge + 8, 0, 100), None, None);
        assert!(column(&editor, edge + 8, 100));
        // A tree OSM maps stands even on the run.
        Tree::create_of_type(
            &mut editor,
            (198, 0, 250),
            TreeType::Oak,
            None,
            None,
            true,
            false,
        );
        assert!(column(&editor, 198, 250));
    }

    #[test]
    fn glades_and_ski_routes_keep_their_trees() {
        let w = World::new();
        let glade = way(
            1,
            &[(100, 100), (300, 100), (300, 300), (100, 300), (100, 100)],
            &[
                ("piste:type", "downhill"),
                ("area", "yes"),
                ("piste:difficulty", "freeride"),
            ],
        );
        let route = way(
            2,
            &[(50, 20), (50, 380)],
            &[
                ("piste:type", "downhill"),
                ("piste:grooming", "backcountry"),
            ],
        );
        let groomed = way(3, &[(350, 20), (350, 380)], &[("piste:type", "downhill")]);
        let index = w.build(&[glade, route, groomed], false);
        assert!(index.ground(200, 200).is_some() && !index.in_aisle(200, 200));
        assert!(index.ground(50, 200).is_some() && !index.in_aisle(50, 200));
        assert!(index.in_aisle(350, 200));
    }

    #[test]
    fn snow_follows_the_slope_and_grooves_sit_lower() {
        use crate::coordinate_system::geographic::LLBBox;
        let bbox = XZBBox::rect_from_min_max(0, 0, 15, 15).unwrap();
        let llbbox = LLBBox::new(47.4, 12.3, 47.41, 12.31).unwrap();
        let mut editor = WorldEditor::new(std::env::temp_dir(), &bbox, llbbox);
        editor.set_block_absolute(GRASS, 1, 11, 1, None, None);
        lay_snow(&mut editor, 1, 10, 1, Some(0.5), PisteGround::Groomed);
        assert_eq!(editor.get_block_absolute(1, 10, 1), Some(SNOW_BLOCK));
        assert_eq!(editor.get_block_absolute(1, 11, 1), Some(SNOW_LAYERS[3]));
        lay_snow(&mut editor, 2, 10, 1, Some(0.1), PisteGround::Groove);
        assert_eq!(editor.get_block_absolute(2, 10, 1), Some(SNOW_LAYERS[5]));
        assert!(!editor.block_exists_absolute(2, 11, 1));
        lay_snow(&mut editor, 3, 10, 1, None, PisteGround::Groomed);
        assert!(!editor.block_exists_absolute(3, 11, 1));
        // A block that falls short of the true ground is topped up, not left as a pit.
        lay_snow(&mut editor, 5, 10, 1, Some(1.3), PisteGround::Groomed);
        assert_eq!(editor.get_block_absolute(5, 11, 1), Some(SNOW_LAYERS[6]));
        // Water stays water.
        editor.set_block_absolute(WATER, 4, 10, 1, None, None);
        lay_snow(&mut editor, 4, 10, 1, Some(0.5), PisteGround::Groomed);
        assert_eq!(editor.get_block_absolute(4, 10, 1), Some(WATER));
    }

    #[test]
    fn only_runs_that_are_built_ask_for_board_images() {
        let named = |extra: &[(&'static str, &'static str)]| {
            let mut t = vec![
                ("piste:type", "downhill"),
                ("piste:name", "Streif"),
                ("piste:ref", "21"),
            ];
            t.extend_from_slice(extra);
            way(1, &[(200, 20), (200, 380)], &t)
        };
        let keys = |e: &ProcessedElement, winter| decal_keys(e, SignRegion::Germanic, winter);
        assert_eq!(keys(&named(&[]), false).len(), 2);
        assert!(keys(&named(&[("bridge", "yes")]), true).is_empty());
        assert!(keys(&named(&[("tunnel", "yes")]), true).is_empty());
        let road = named(&[("highway", "secondary")]);
        assert!(keys(&road, false).is_empty());
        assert!(!keys(&road, true).is_empty());
        let area = way(
            2,
            &[(10, 10), (50, 10), (50, 50), (10, 50), (10, 10)],
            &[
                ("piste:type", "downhill"),
                ("area", "yes"),
                ("name", "Fleck"),
            ],
        );
        assert!(keys(&area, false).is_empty());
        // Every image the plan places was asked for under the same region.
        let w = World::new();
        let run = named(&[]);
        let index = w.build(std::slice::from_ref(&run), false);
        let asked = keys(&run, false);
        let placed = index.boards.iter().filter_map(|b| b.key.clone()).chain(
            index
                .poles
                .iter()
                .filter_map(|p| p.marker.as_ref()?.key.clone()),
        );
        let mut n = 0;
        for key in placed {
            assert!(asked.contains(&key), "{key:?}");
            n += 1;
        }
        assert!(n >= 2);
    }

    #[test]
    fn bands_scan_each_cell_a_few_times_and_far_runs_keep_no_land_between() {
        let mut visits: HashMap<(i32, i32), u32> = HashMap::new();
        for_band((0.0, 0.0), (1000.0, 0.0), 100.0, &mut |x, z, _, _| {
            *visits.entry((x, z)).or_default() += 1;
        });
        let most = visits.values().copied().max().unwrap();
        assert!(most <= 4, "a cell scanned {most} times");

        let bounds = XZBBox::rect_from_min_max(0, 0, 99_999, 99_999).unwrap();
        let mut cells = Cells::new(&bounds);
        cells.set(3, 5);
        cells.set(99_990, 99_998);
        assert!(cells.contains(3, 5) && cells.contains(99_990, 99_998));
        assert!(!cells.contains(4, 5) && !cells.contains(-1, 5) && !cells.contains(3, 100_000));
        assert_eq!(cells.tiles.iter().flatten().count(), 2);
        cells.clear(3, 5);
        assert_eq!(cells.count(), 1);
    }

    #[test]
    fn no_pistes_cost_nothing() {
        let w = World::new();
        let road = way(1, &[(0, 0), (100, 0)], &[("highway", "residential")]);
        let index = w.build(&[road], false);
        assert!(index.is_empty());
        assert!(index.ground(0, 0).is_none() && !index.in_aisle(0, 0));
    }

    #[test]
    fn indoor_runs_snow_the_hall_floor_only() {
        let mut w = World::new();
        let mut hall = CoordinateBitmap::new(&w.bbox);
        for x in 100..=140 {
            for z in 100..=300 {
                hall.set(x, z);
            }
        }
        w.empty = CoordinateBitmap::new(&w.bbox);
        let run = way(
            1,
            &[(120, 110), (120, 290)],
            &[
                ("piste:type", "downhill"),
                ("indoor", "yes"),
                ("width", "20"),
            ],
        );
        let height = |_x: i32, z: i32| 400 - z;
        let index = PisteIndex::build(
            &[run],
            &Inputs {
                xzbbox: &w.bbox,
                scale: 1.0,
                region: SignRegion::Germanic,
                winter: false,
                pieces: false,
                carriageway: &w.roads,
                footprints: &hall,
                water: &w.empty,
                height: &height,
            },
        );
        assert!(index.ground(120, 200).is_none() && index.poles.is_empty());
        assert!(index.indoor.contains(&(120, 200)));
    }
}
