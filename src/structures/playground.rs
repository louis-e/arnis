//! Bundled playground structures, stamped into leisure=playground areas.

mod equipment;

use equipment::{Device, Piece};
use std::sync::OnceLock;
use std::time::Duration;

use fnv::{FnvHashMap, FnvHashSet};

use super::schematic::{load_structure, place_structure, structure_base, StructureSchematic};
use crate::block_definitions::Block;
use crate::coordinate_system::cartesian::XZBBox;
use crate::element_processing::bridges::BridgeSurfaceMap;
use crate::floodfill_cache::{is_sealed_surface_way, CoordinateBitmap, FloodFillCache};
use crate::land_cover::coord_hash;
use crate::osm_parser::{ProcessedElement, ProcessedWay};
use crate::world_editor::WorldEditor;

static BYTES: [&[u8]; 3] = [
    include_bytes!("../../assets/structures/playground1.schem"),
    include_bytes!("../../assets/structures/playground2.schem"),
    include_bytes!("../../assets/structures/playground3.schem"),
];

/// Open ground a pad keeps to the area's edge and to anything mapped in it.
const MARGIN: i32 = 1;
/// Open ground between two pads.
const GAP: i32 = 4;
/// Most the ground may rise across a pad.
const MAX_STEP: i32 = 2;
/// Area cells per model, and the most models one playground gets.
const CELLS_PER_MODEL: usize = 500;
const MAX_MODELS: usize = 4;
/// Spots tried per model wanted.
const TRIES: usize = 8;
/// One chunk, which One World areas snapped outward to whole chunks can share with a neighbour.
const SEAM: i32 = 16;
/// Side of the bins playground rectangles are looked up by.
const BIN: i32 = 64;

/// A rectangle of columns, both corners inclusive.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Rect {
    x0: i32,
    z0: i32,
    x1: i32,
    z1: i32,
}

impl Rect {
    fn at(x: i32, z: i32) -> Rect {
        Rect {
            x0: x,
            z0: z,
            x1: x,
            z1: z,
        }
    }

    fn union(self, o: Rect) -> Rect {
        Rect {
            x0: self.x0.min(o.x0),
            z0: self.z0.min(o.z0),
            x1: self.x1.max(o.x1),
            z1: self.z1.max(o.z1),
        }
    }

    fn around(columns: &[(i32, i32)]) -> Option<Rect> {
        columns
            .iter()
            .map(|&(x, z)| Rect::at(x, z))
            .reduce(Rect::union)
    }

    // Both the surveyed footprint and the model must pick the lower of
    // two middle cells, including at negative One World coordinates.
    fn centre(self) -> (i32, i32) {
        let mid = |a: i32, b: i32| (i64::from(a) + i64::from(b)).div_euclid(2) as i32;
        (mid(self.x0, self.x1), mid(self.z0, self.z1))
    }

    fn grown(self, by: i32) -> Rect {
        Rect {
            x0: self.x0 - by,
            z0: self.z0 - by,
            x1: self.x1 + by,
            z1: self.z1 + by,
        }
    }

    fn moved(self, dx: i32, dz: i32) -> Rect {
        Rect {
            x0: self.x0 + dx,
            z0: self.z0 + dz,
            x1: self.x1 + dx,
            z1: self.z1 + dz,
        }
    }

    fn overlaps(self, o: Rect) -> bool {
        self.x0 <= o.x1 && o.x0 <= self.x1 && self.z0 <= o.z1 && o.z0 <= self.z1
    }

    fn holds(self, o: Rect) -> bool {
        self.x0 <= o.x0 && o.x1 <= self.x1 && self.z0 <= o.z0 && o.z1 <= self.z1
    }

    fn has(self, x: i32, z: i32) -> bool {
        (self.x0..=self.x1).contains(&x) && (self.z0..=self.z1).contains(&z)
    }

    fn area(self) -> usize {
        ((self.x1 - self.x0 + 1) as usize) * ((self.z1 - self.z0 + 1) as usize)
    }

    fn cells(self) -> impl Iterator<Item = (i32, i32)> {
        (self.z0..=self.z1).flat_map(move |z| (self.x0..=self.x1).map(move |x| (x, z)))
    }
}

struct Model {
    schem: StructureSchematic,
    /// Per quarter turn, the rectangle its columns cover around the anchor.
    pads: [Rect; 4],
}

impl Model {
    fn new(schem: StructureSchematic) -> Option<Self> {
        let pad = |rot| Rect::around(&structure_base(&schem, 0, 0, rot, i32::MAX));
        let pads = [pad(0)?, pad(1)?, pad(2)?, pad(3)?];
        Some(Self { schem, pads })
    }
}

/// Parse the embedded playgrounds once, leaving out any that fails.
fn models() -> &'static [Model] {
    static CELL: OnceLock<Vec<Model>> = OnceLock::new();
    CELL.get_or_init(|| {
        BYTES
            .iter()
            .enumerate()
            .filter_map(|(i, bytes)| match load_structure(bytes) {
                Ok(schem) => Model::new(schem),
                Err(e) => {
                    eprintln!("playground{} load failed: {e}", i + 1);
                    None
                }
            })
            .collect()
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Choice {
    Set(usize),
    Device(Piece),
}

impl Choice {
    fn model(self) -> &'static Model {
        match self {
            Self::Set(i) => &models()[i],
            Self::Device(piece) => piece.model(),
        }
    }
}

fn playsets() -> Vec<Choice> {
    (0..models().len()).map(Choice::Set).collect()
}

const COMPACT: [Choice; 3] = [
    Choice::Device(Piece::DoubleSwing),
    Choice::Device(Piece::Slide),
    Choice::Device(Piece::Swing),
];

/// A model's anchor and turn, its pad and the pad's top.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Pick {
    choice: Choice,
    x: i32,
    z: i32,
    rot: u8,
    pad: Rect,
    top: i32,
}

/// Open cells of an area, summed over the rectangle up to each cell.
struct Room {
    bounds: Rect,
    sums: Vec<u32>,
}

impl Room {
    fn new(cells: &[(i32, i32)], open: impl Fn(i32, i32) -> bool) -> Option<Room> {
        let bounds = Rect::around(cells)?;
        let w = (bounds.x1 - bounds.x0 + 2) as usize;
        let l = (bounds.z1 - bounds.z0 + 2) as usize;
        let mut sums = vec![0u32; w * l];
        for &(x, z) in cells {
            if open(x, z) {
                sums[(z - bounds.z0 + 1) as usize * w + (x - bounds.x0 + 1) as usize] = 1;
            }
        }
        for z in 1..l {
            for x in 1..w {
                let i = z * w + x;
                sums[i] = sums[i] + sums[i - 1] + sums[i - w] - sums[i - w - 1];
            }
        }
        Some(Room { bounds, sums })
    }

    /// Whether every cell of `r` is an open cell of the area.
    fn is_open(&self, r: Rect) -> bool {
        let b = self.bounds;
        if !b.holds(r) {
            return false;
        }
        let w = (b.x1 - b.x0 + 2) as usize;
        let at = |x: i32, z: i32| self.sums[(z - b.z0) as usize * w + (x - b.x0) as usize];
        let (x1, z1) = (r.x1 + 1, r.z1 + 1);
        (at(x1, z1) + at(r.x0, r.z0) - at(r.x0, z1) - at(x1, r.z0)) as usize == r.area()
    }
}

/// `around` moved to have its middle on (x, z).
fn centred(around: Rect, x: i32, z: i32) -> Rect {
    let (cx, cz) = around.centre();
    around.moved(x - cx, z - cz)
}

fn pad_height(pad: Rect, level: impl Fn(i32, i32) -> i32, max_step: i32) -> Option<i32> {
    let (low, top) = pad
        .cells()
        .map(|(x, z)| level(x, z))
        .fold((i32::MAX, i32::MIN), |(lo, hi), y| (lo.min(y), hi.max(y)));
    (top - low <= max_step).then_some(top)
}

/// Keep the catalogues separate so adding compact pieces never reshuffles full-sized playsets.
fn pick_sets(
    room: &Room,
    cells: &[(i32, i32)],
    choices: &[Choice],
    fit: impl Fn(Rect) -> Option<i32>,
    picks: &mut Vec<Pick>,
) {
    let n = cells.len();
    let smallest = choices
        .iter()
        .flat_map(|c| c.model().pads)
        .map(|p| p.grown(MARGIN).area())
        .min();
    if smallest.is_none_or(|s| n < s) {
        return;
    }
    // Per model and turn, the cells its pad fits around, found when first needed.
    let mut spots: Vec<[Option<Vec<u32>>; 4]> = vec![Default::default(); choices.len()];
    let target = (n / CELLS_PER_MODEL).clamp(1, MAX_MODELS);
    for t in 0..target * TRIES {
        if picks.len() >= target {
            break;
        }
        let h = coord_hash(
            room.bounds.x0.wrapping_add(t as i32),
            room.bounds.z0 ^ n as i32,
        );
        // The drawn model and turn first, then the other turns and models.
        for i in 0..choices.len() * 4 {
            let model = ((h >> 32) as usize + i / 4) % choices.len();
            let rot = ((h >> 40) as usize + i) as u8 & 3;
            let around = choices[model].model().pads[rot as usize];
            let fits = spots[model][rot as usize].get_or_insert_with(|| {
                (0..n as u32)
                    .filter(|&k| {
                        let (x, z) = cells[k as usize];
                        room.is_open(centred(around, x, z).grown(MARGIN))
                    })
                    .collect()
            });
            if fits.is_empty() {
                continue;
            }
            let (cx, cz) = cells[fits[(h % fits.len() as u64) as usize] as usize];
            let pad = centred(around, cx, cz);
            if picks.iter().any(|p| p.pad.grown(GAP).overlaps(pad)) {
                continue;
            }
            if let Some(top) = fit(pad) {
                picks.push(Pick {
                    choice: choices[model],
                    x: pad.x0 - around.x0,
                    z: pad.z0 - around.z0,
                    rot,
                    pad,
                    top,
                });
                break;
            }
        }
    }
}

/// Terrain height, the same in every tile and the ground level off roads.
fn terrain(editor: &WorldEditor, x: i32, z: i32) -> i32 {
    editor
        .terrain_level(x, z)
        .unwrap_or_else(|| editor.get_ground_level(x, z))
}

/// Keep each device on its mapped spot. A point has no axis so it can turn
/// to fit, but the axis of a line or an outline is part of the survey.
fn add_mapped(
    devices: &[Device],
    room: &Room,
    fit: impl Fn(Rect) -> Option<i32>,
    picks: &mut Vec<Pick>,
) {
    for d in devices {
        if picks.len() >= MAX_MODELS {
            break;
        }
        let model = d.piece.model();
        for rot in 0..4 {
            if d.turn.is_some_and(|k| k != rot) {
                continue;
            }
            let around = model.pads[rot as usize];
            let pad = centred(around, d.x, d.z);
            let margin = pad.grown(MARGIN);
            if !room.is_open(margin) || picks.iter().any(|p| margin.overlaps(p.pad)) {
                continue;
            }
            let Some(top) = fit(pad) else {
                continue;
            };
            picks.push(Pick {
                choice: Choice::Device(d.piece),
                rot,
                pad,
                top,
                x: pad.x0 - around.x0,
                z: pad.z0 - around.z0,
            });
            break;
        }
    }
}

/// Keep existing full playsets. Add surveyed pieces in the gaps, then
/// try a compact piece if the entire playground would still be empty.
pub fn scatter_playgrounds(
    editor: &mut WorldEditor,
    cells: &[(i32, i32)],
    roads: &CoordinateBitmap,
    buildings: &CoordinateBitmap,
    bridges: &BridgeSurfaceMap,
    site: u64,
    surface: Block,
) {
    if !editor.place_prop(super::Prop::Playground) {
        return;
    }
    let picks = {
        let editor = &*editor;
        let clutter = editor.playground_clutter();
        // Keep clear of the chunk a One World neighbour can rebuild.
        let share: Vec<(i32, i32)>;
        let inner = clutter.and_then(|c| c.own).map(|own| own.grown(-SEAM));
        let cells = match inner {
            Some(inner) if !cells.iter().all(|&(x, z)| inner.has(x, z)) => {
                share = cells
                    .iter()
                    .copied()
                    .filter(|&(x, z)| inner.has(x, z))
                    .collect();
                &share[..]
            }
            _ => cells,
        };
        let open = |x, z| {
            !roads.contains(x, z)
                && !buildings.contains(x, z)
                && !editor.water_at(x, z)
                && !clutter.is_some_and(|c| c.contains(x, z))
        };
        let level = |x, z| terrain(editor, x, z);
        // A single swing with a one-block margin is the smallest footprint.
        if cells.len() < 6 * 5 {
            return;
        }
        let Some(room) = Room::new(cells, open) else {
            return;
        };
        let mut picks = Vec::new();
        // Check the final pad, not the list of candidate centres. A wall
        // or a bridge far across the site must not reshuffle an existing set.
        let fit = |pad: Rect, step| {
            let top = pad_height(pad, level, step)?;
            let margin = pad.grown(MARGIN);
            // The building bitmap stops at the fill, one cell short of the wall.
            let r = margin.grown(1);
            if buildings.any_in(r.x0, r.z0, r.x1, r.z1)
                || margin.cells().any(|(x, z)| bridges.keeps_clear(x, z))
            {
                return None;
            }
            Some(top)
        };
        pick_sets(
            &room,
            cells,
            &playsets(),
            |pad| fit(pad, MAX_STEP),
            &mut picks,
        );
        if editor.scale() >= 0.75 {
            let devices = clutter
                .and_then(|c| c.devices.get(&site))
                .map_or(&[][..], Vec::as_slice);
            let compact = |pad| fit(pad, 1);
            add_mapped(devices, &room, compact, &mut picks);
            // A surveyed slide that won't fit isn't a reason to invent a
            // swing elsewhere. The index knows the bounding box only, so
            // exclude devices in holes or on a neighbouring playground.
            if picks.is_empty() && !devices.iter().any(|d| cells.contains(&(d.x, d.z))) {
                // Keep the single swing for spaces too narrow for either longer piece.
                pick_sets(&room, cells, &COMPACT[..2], compact, &mut picks);
                if picks.is_empty() {
                    pick_sets(&room, cells, &COMPACT[2..], compact, &mut picks);
                }
            }
        }
        picks
    };
    for pick in picks {
        let model = pick.choice.model();
        for (x, z) in pick.pad.cells() {
            for y in terrain(editor, x, z)..=pick.top {
                editor.set_block_absolute(surface, x, y, z, None, Some(&[]));
            }
        }
        place_structure(
            editor,
            &model.schem,
            pick.x,
            pick.z,
            pick.top + 1,
            pick.rot,
            None,
        );
    }
}

fn is_playground(tags: &std::collections::HashMap<String, String>) -> bool {
    tags.get("leisure").map(String::as_str) == Some("playground")
}

/// Keys of nodes Arnis builds something for, as `process_element` takes them.
const BUILT_NODE_KEYS: &[&str] = &[
    "amenity",
    "advertising",
    "aeroway",
    "attraction",
    "barrier",
    "door",
    "emergency",
    "entrance",
    "highway",
    "historic",
    "man_made",
    "power",
    "tourism",
];

/// Whether Arnis builds something at a node: furniture, trees and boulders, not play equipment.
fn is_built_node(tags: &std::collections::HashMap<String, String>) -> bool {
    !tags.contains_key("playground")
        && (BUILT_NODE_KEYS.iter().any(|k| tags.contains_key(*k))
            || tags.get("leisure").is_some_and(|v| v == "picnic_table")
            || matches!(
                tags.get("natural").map(String::as_str),
                Some("tree" | "stone" | "rock")
            ))
}

/// Cells taken in playgrounds by mapped nodes, lines such as fences, and pitches; roads and buildings have masks of their own.
#[derive(Default)]
pub struct Clutter {
    cells: FnvHashSet<(i32, i32)>,
    devices: FnvHashMap<u64, Vec<Device>>,
    /// Each playground's rectangle, and the bins it falls in.
    grounds: Vec<(u64, Rect)>,
    bins: FnvHashMap<(i32, i32), Vec<usize>>,
    /// Where a One World area writes.
    own: Option<Rect>,
}

impl Clutter {
    pub fn contains(&self, x: i32, z: i32) -> bool {
        !self.cells.is_empty() && self.cells.contains(&(x, z))
    }

    /// Whether (x, z) lies in a playground's rectangle.
    pub fn covers(&self, x: i32, z: i32) -> bool {
        self.bins
            .get(&(x.div_euclid(BIN), z.div_euclid(BIN)))
            .is_some_and(|b| b.iter().any(|&i| self.grounds[i].1.has(x, z)))
    }

    /// Playgrounds whose rectangle meets `r`.
    fn near(&self, r: Rect) -> Vec<usize> {
        let (bx0, bz0) = (r.x0.div_euclid(BIN), r.z0.div_euclid(BIN));
        let (bx1, bz1) = (r.x1.div_euclid(BIN), r.z1.div_euclid(BIN));
        let spanned = (bx1 - bx0 + 1) as usize * (bz1 - bz0 + 1) as usize;
        let mut found: Vec<usize> = if spanned > self.grounds.len() {
            (0..self.grounds.len()).collect()
        } else {
            (bz0..=bz1)
                .flat_map(|bz| (bx0..=bx1).map(move |bx| (bx, bz)))
                .filter_map(|b| self.bins.get(&b))
                .flatten()
                .copied()
                .collect()
        };
        found.retain(|&i| self.grounds[i].1.overlaps(r));
        found.sort_unstable();
        found.dedup();
        found
    }

    /// `own` is where a One World area writes; a single run has no neighbour.
    pub fn collect(
        elements: &[ProcessedElement],
        fills: &FloodFillCache,
        timeout: Option<&Duration>,
        own: Option<&XZBBox>,
    ) -> Self {
        let own = own.map(|own| Rect {
            x0: own.min_x(),
            z0: own.min_z(),
            x1: own.max_x(),
            z1: own.max_z(),
        });
        let grounds: Vec<(u64, Rect)> = elements
            .iter()
            .filter_map(|e| match e {
                ProcessedElement::Way(w) if is_playground(&w.tags) => {
                    let bounds = w
                        .nodes
                        .iter()
                        .map(|n| Rect::at(n.x, n.z))
                        .reduce(Rect::union);
                    Some((w.id, bounds?))
                }
                _ => None,
            })
            .collect();
        let mut bins: FnvHashMap<(i32, i32), Vec<usize>> = FnvHashMap::default();
        for (i, (_, r)) in grounds.iter().enumerate() {
            for bz in r.z0.div_euclid(BIN)..=r.z1.div_euclid(BIN) {
                for bx in r.x0.div_euclid(BIN)..=r.x1.div_euclid(BIN) {
                    bins.entry((bx, bz)).or_default().push(i);
                }
            }
        }
        let mut clutter = Clutter {
            cells: FnvHashSet::default(),
            devices: FnvHashMap::default(),
            grounds,
            bins,
            own,
        };
        if clutter.grounds.is_empty() {
            return clutter;
        }
        for element in elements {
            if let Some(d) = Device::mapped(element) {
                for i in clutter.near(Rect::at(d.x, d.z)) {
                    clutter
                        .devices
                        .entry(clutter.grounds[i].0)
                        .or_default()
                        .push(d);
                }
            }
            match element {
                ProcessedElement::Node(n) if is_built_node(&n.tags) => {
                    let spot = Rect::at(n.x, n.z).grown(1);
                    if !clutter.near(spot).is_empty() {
                        clutter.cells.extend(spot.cells());
                    }
                }
                ProcessedElement::Way(w) => {
                    let cells = clutter.way_cells(w, fills, timeout);
                    clutter.cells.extend(cells);
                }
                _ => {}
            }
        }
        for devices in clutter.devices.values_mut() {
            devices.sort_unstable();
            devices.dedup();
        }
        clutter
    }

    /// What a way takes in the playgrounds it meets.
    fn way_cells(
        &self,
        way: &ProcessedWay,
        fills: &FloodFillCache,
        timeout: Option<&Duration>,
    ) -> Vec<(i32, i32)> {
        let tag = |k: &str| way.tags.get(k).map(String::as_str);
        let closed = way.nodes.len() >= 4
            && way.nodes.first().map(|n| (n.x, n.z)) == way.nodes.last().map(|n| (n.x, n.z));
        // Pitches, plazas and pools keep their own ground; lawns, woods and mapped equipment take the playground's.
        // A splash pad can be a whole playground or a wet area inside one.
        let splash_pad = closed && tag("playground") == Some("splash_pad");
        let paved = splash_pad
            || (!is_playground(&way.tags)
                && (is_sealed_surface_way(way)
                    || tag("leisure") == Some("swimming_pool")
                    || tag("amenity") == Some("fountain")));
        let line =
            !paved && (!closed || tag("barrier").is_some() || tag("natural") == Some("tree_row"));
        // A way without tags is only part of a relation's outline; roads have a mask of their own.
        if way.tags.is_empty()
            || (tag("playground").is_some() && !splash_pad)
            || ["building", "building:part"]
                .iter()
                .any(|k| way.tags.contains_key(*k))
            || (tag("highway").is_some() && !paved)
            || tag("location") == Some("underground")
            || !(line || paved)
        {
            return Vec::new();
        }
        let Some(bounds) = way
            .nodes
            .iter()
            .map(|n| Rect::at(n.x, n.z))
            .reduce(Rect::union)
        else {
            return Vec::new();
        };
        let near: Vec<Rect> = self
            .near(bounds)
            .into_iter()
            .filter(|&i| self.grounds[i].0 != way.id)
            .map(|i| self.grounds[i].1)
            .collect();
        // An area mapped again over a playground leaves its edge to the margin.
        if near.is_empty() || (paved && closed && !splash_pad && near.contains(&bounds)) {
            return Vec::new();
        }
        let mut cells = Vec::new();
        for pair in way.nodes.windows(2) {
            let (a, b) = (&pair[0], &pair[1]);
            let segment = Rect::at(a.x, a.z).union(Rect::at(b.x, b.z));
            if !near.iter().any(|r| r.overlaps(segment)) {
                continue;
            }
            for (x, _, z) in crate::bresenham::bresenham_line(a.x, 0, a.z, b.x, 0, b.z) {
                if near.iter().any(|r| r.has(x, z)) {
                    cells.push((x, z));
                }
            }
        }
        // Inside a playground, not around it.
        if paved && closed && near.iter().any(|r| r.holds(bounds)) {
            cells.extend(fills.get_or_compute(way, timeout).iter().copied());
        }
        cells
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::block_definitions::SAND;
    use crate::coordinate_system::geographic::LLBBox;
    use crate::ground::Ground;
    use crate::osm_parser::ProcessedNode;
    use std::sync::Arc;

    fn plan(
        cells: &[(i32, i32)],
        choices: &[Choice],
        open: impl Fn(i32, i32) -> bool,
        level: impl Fn(i32, i32) -> i32,
    ) -> Vec<Pick> {
        let Some(room) = Room::new(cells, open) else {
            return Vec::new();
        };
        let mut picks = vec![];
        pick_sets(
            &room,
            cells,
            choices,
            |pad| pad_height(pad, &level, MAX_STEP),
            &mut picks,
        );
        picks
    }

    fn rect_cells(x0: i32, z0: i32, x1: i32, z1: i32) -> Vec<(i32, i32)> {
        Rect { x0, z0, x1, z1 }.cells().collect()
    }

    /// The columns the model of `pick` stands on.
    fn columns(pick: &Pick) -> Vec<(i32, i32)> {
        let schem = &pick.choice.model().schem;
        structure_base(schem, pick.x, pick.z, pick.rot, i32::MAX)
    }

    fn flat(_: i32, _: i32) -> i32 {
        0
    }

    fn open(_: i32, _: i32) -> bool {
        true
    }

    /// Every model and its pad margin lie on open cells of the area.
    fn assert_inside(picks: &[Pick], area: &[(i32, i32)], open: impl Fn(i32, i32) -> bool) {
        let area: FnvHashSet<(i32, i32)> = area.iter().copied().collect();
        for p in picks {
            for (x, z) in columns(p) {
                assert!(p.pad.has(x, z), "{p:?} column {x} {z} off its pad");
            }
            for (x, z) in p.pad.grown(MARGIN).cells() {
                assert!(
                    area.contains(&(x, z)) && open(x, z),
                    "{p:?} reaches {x} {z}"
                );
            }
        }
    }

    #[test]
    fn playground_assets_parse() {
        let v = models();
        assert_eq!(v.len(), BYTES.len());
        for (i, m) in v.iter().enumerate() {
            assert!(!m.schem.voxels.is_empty(), "playground{} empty", i + 1);
        }
    }

    #[test]
    fn each_pad_covers_its_turned_model() {
        for m in models().iter().chain(COMPACT.map(Choice::model)) {
            for rot in 0..4u8 {
                let pad = m.pads[rot as usize];
                for (x, z) in structure_base(&m.schem, 0, 0, rot, i32::MAX) {
                    assert!(pad.has(x, z));
                }
                let (w, l) = (pad.x1 - pad.x0 + 1, pad.z1 - pad.z0 + 1);
                let turned = m.pads[(rot as usize + 1) % 4];
                assert_eq!(
                    (w, l),
                    (turned.z1 - turned.z0 + 1, turned.x1 - turned.x0 + 1)
                );
            }
        }
    }

    #[test]
    fn models_stay_inside_an_irregular_area() {
        // An L: a wide bar and a tall leg.
        let mut area = rect_cells(0, 0, 59, 13);
        area.extend(rect_cells(0, 14, 13, 59));
        let picks = plan(&area, &playsets(), open, flat);
        assert!(!picks.is_empty());
        assert_inside(&picks, &area, open);
    }

    #[test]
    fn a_narrow_area_turns_the_model_to_fit() {
        // Only an 18 x 9 or 17 x 7 model fits, lying along the strip.
        let wide = rect_cells(0, 0, 19, 10);
        let picks = plan(&wide, &playsets(), open, flat);
        assert_eq!(picks.len(), 1);
        assert_inside(&picks, &wide, open);
        let tall: Vec<(i32, i32)> = wide.iter().map(|&(x, z)| (z, x)).collect();
        let turned = plan(&tall, &playsets(), open, flat);
        assert_eq!(turned.len(), 1);
        assert_inside(&turned, &tall, open);
        let p = &turned[0];
        assert!(p.pad.z1 - p.pad.z0 > p.pad.x1 - p.pad.x0, "{p:?}");
    }

    #[test]
    fn models_keep_apart() {
        let area = rect_cells(0, 0, 79, 79);
        let picks = plan(&area, &playsets(), open, flat);
        assert_eq!(picks.len(), MAX_MODELS);
        assert_inside(&picks, &area, open);
        for (i, a) in picks.iter().enumerate() {
            for b in &picks[i + 1..] {
                assert!(!a.pad.grown(GAP).overlaps(b.pad), "{a:?} {b:?}");
            }
        }
    }

    #[test]
    fn full_playsets_do_not_fit_small_or_crowded_areas() {
        assert!(plan(&rect_cells(0, 0, 11, 11), &playsets(), open, flat).is_empty());
        assert!(plan(&rect_cells(0, 0, 7, 39), &playsets(), open, flat).is_empty());
        // Paths every 10 blocks leave no room.
        let area = rect_cells(0, 0, 59, 59);
        let grid = |x: i32, z: i32| x % 10 != 5 && z % 10 != 5;
        assert!(plan(&area, &playsets(), grid, flat).is_empty());
    }

    #[test]
    fn models_keep_off_what_is_mapped() {
        // A path down the middle and a bench in one half.
        let area = rect_cells(0, 0, 49, 49);
        let free = |x: i32, z: i32| x != 24 && !((9..=11).contains(&x) && (9..=11).contains(&z));
        let picks = plan(&area, &playsets(), free, flat);
        assert!(!picks.is_empty());
        assert_inside(&picks, &area, free);
    }

    #[test]
    fn steep_ground_gets_none() {
        let area = rect_cells(0, 0, 49, 49);
        assert!(plan(&area, &playsets(), open, |x, _| x).is_empty());
        let gentle = |x: i32, _: i32| x / 8;
        let picks = plan(&area, &playsets(), open, gentle);
        assert!(!picks.is_empty());
        for p in &picks {
            assert_eq!(p.top, p.pad.x1 / 8);
            assert!(p.pad.x1 / 8 - p.pad.x0 / 8 <= MAX_STEP);
        }
    }

    #[test]
    fn the_same_cells_give_the_same_picks() {
        let mut area = rect_cells(100, -40, 160, 0);
        area.extend(rect_cells(100, 1, 120, 30));
        let a = plan(&area, &playsets(), open, flat);
        assert_eq!(a, plan(&area, &playsets(), open, flat));
        // Another area draws its own.
        let moved: Vec<(i32, i32)> = area.iter().map(|&(x, z)| (x + 300, z)).collect();
        let b = plan(&moved, &playsets(), open, flat);
        assert_eq!(a.len(), b.len());
        assert!(a
            .iter()
            .zip(&b)
            .any(|(a, b)| (a.x + 300, a.z, a.rot) != (b.x, b.z, b.rot)));
    }

    fn node(id: u64, x: i32, z: i32, tags: &[(&str, &str)]) -> ProcessedNode {
        ProcessedNode {
            id,
            tags: tags.iter().map(|&(k, v)| (k.into(), v.into())).collect(),
            x,
            z,
        }
    }

    fn way(id: u64, points: &[(i32, i32)], tags: &[(&str, &str)]) -> ProcessedElement {
        ProcessedElement::Way(ProcessedWay {
            id,
            nodes: points
                .iter()
                .enumerate()
                .map(|(i, &(x, z))| node(id * 100 + i as u64, x, z, &[]))
                .collect(),
            tags: tags.iter().map(|&(k, v)| (k.into(), v.into())).collect(),
        })
    }

    fn square(x0: i32, z0: i32, x1: i32, z1: i32) -> Vec<(i32, i32)> {
        vec![(x0, z0), (x1, z0), (x1, z1), (x0, z1), (x0, z0)]
    }

    /// A playground with what is commonly mapped in and around it.
    fn sample() -> (Vec<ProcessedElement>, Clutter) {
        let elements = vec![
            way(1, &square(0, 0, 40, 40), &[("leisure", "playground")]),
            way(2, &square(-50, -50, 90, 90), &[("leisure", "park")]),
            way(3, &square(25, 25, 35, 35), &[("leisure", "pitch")]),
            way(4, &[(-5, 20), (45, 20)], &[("barrier", "fence")]),
            way(5, &[(-5, 10), (45, 10)], &[("highway", "footway")]),
            way(6, &square(2, 30, 8, 36), &[("building", "yes")]),
            ProcessedElement::Node(node(7, 10, 5, &[("amenity", "bench")])),
            ProcessedElement::Node(node(8, 200, 200, &[("amenity", "bench")])),
            way(9, &square(1, 1, 39, 39), &[("barrier", "fence")]),
            way(10, &square(3, 3, 37, 37), &[("landuse", "grass")]),
            way(11, &square(5, 25, 15, 35), &[("playground", "sandpit")]),
            way(12, &square(0, 0, 40, 40), &[("leisure", "pitch")]),
            way(13, &[(-5, 15), (45, 15)], &[]),
            way(
                14,
                &square(20, 2, 24, 6),
                &[("highway", "pedestrian"), ("area", "yes")],
            ),
            way(15, &square(26, 2, 30, 6), &[("highway", "footway")]),
            ProcessedElement::Node(node(16, 30, 8, &[("playground", "swing")])),
            ProcessedElement::Node(node(17, 34, 16, &[("leisure", "picnic_table")])),
            way(18, &square(32, 8, 36, 12), &[("leisure", "swimming_pool")]),
        ];
        let fills = FloodFillCache::precompute(&elements, None);
        let clutter = Clutter::collect(&elements, &fills, None, None);
        (elements, clutter)
    }

    #[test]
    fn clutter_holds_what_is_mapped_in_playgrounds() {
        let (elements, clutter) = sample();
        // The bench and the block around it, not the one far off.
        assert!(clutter.contains(10, 5) && clutter.contains(11, 6));
        assert!(!clutter.contains(200, 200));
        // The fence line and the pitch inside.
        assert!(clutter.contains(20, 20) && clutter.contains(30, 30));
        // Not the park around it, nor what the road and building masks hold.
        assert!(!clutter.contains(5, 25) && !clutter.contains(30, 10) && !clutter.contains(5, 33));
        // A fence loop is a line; a lawn, a sandpit or a pitch mapped over it whole take nothing.
        assert!(clutter.contains(1, 30) && !clutter.contains(12, 28));
        assert!(!clutter.contains(3, 22) && !clutter.contains(10, 30));
        // Nor a relation's untagged member; a plaza is paving, a footway loop is in the road mask.
        assert!(!clutter.contains(25, 15));
        assert!(clutter.contains(22, 4) && !clutter.contains(28, 4) && !clutter.contains(26, 4));
        let fills = FloodFillCache::precompute(&elements, None);
        let none = Clutter::collect(&elements[1..], &fills, None, None);
        assert!(!none.contains(30, 30));
    }

    #[test]
    fn a_splash_pad_inside_a_playground_reserves_its_rim_and_interior() {
        for pad in [square(1, 1, 5, 4), square(0, 0, 6, 5)] {
            let elements = [
                way(1, &square(0, 0, 6, 5), &[("leisure", "playground")]),
                way(2, &pad, &[("playground", "splash_pad")]),
            ];
            let fills = FloodFillCache::precompute(&elements, None);
            let clutter = Clutter::collect(&elements, &fills, None, None);
            assert!(clutter.contains(pad[0].0, pad[0].1));
            assert!(clutter.contains(3, 2));
        }
    }

    #[test]
    fn mapped_swing_is_indexed_separately_from_obstructions() {
        let (_, clutter) = sample();
        assert!(!clutter.contains(30, 8));
        assert!(clutter.contains(34, 16));
        assert_eq!(
            clutter.devices[&1],
            [Device {
                x: 30,
                z: 8,
                turn: None,
                piece: Piece::Swing
            }]
        );
    }

    #[test]
    fn small_playgrounds_still_need_a_clear_level_margin() {
        let area = rect_cells(-2, -3, 2, 2);
        let picks = plan(&area, &COMPACT, open, flat);
        assert_eq!(picks.len(), 1);
        assert_eq!(picks[0].choice, Choice::Device(Piece::Swing));
        assert_inside(&picks, &area, open);
        assert!(plan(&area, &COMPACT, |x, z| (x, z) != (0, 1), flat).is_empty());
        assert!(plan(&area, &COMPACT, open, |_, z| z).is_empty());
    }

    #[test]
    fn an_exact_fit_slide_keeps_its_margin_across_the_world_origin() {
        for x in [-9, 7] {
            let area = rect_cells(x - 1, 4, x + 6, 8);
            let room = Room::new(&area, open).unwrap();
            let item = way(1, &[(x, 6), (x + 5, 6)], &[("playground", "slide")]);
            let d = Device::mapped(&item).unwrap();
            let mut picks = vec![];
            add_mapped(&[d], &room, |pad| pad_height(pad, flat, 1), &mut picks);
            assert_eq!(picks.len(), 1);
            assert_inside(&picks, &area, open);
        }
    }

    #[test]
    fn a_mapped_slide_follows_its_surveyed_axis_or_stays_out() {
        let area = rect_cells(0, 0, 15, 15);
        let room = Room::new(&area, open).unwrap();
        for (end, incline, rot) in [
            ((8, 12), "down", 1),
            ((8, 12), "up", 3),
            ((13, 6), "5%", 2),
            ((13, 6), "-5%", 0),
        ] {
            let item = way(
                1,
                &[(5, 6), end],
                &[("playground", "slide"), ("incline", incline)],
            );
            let d = Device::mapped(&item).unwrap();
            let mut picks = vec![];
            add_mapped(&[d, d], &room, |pad| pad_height(pad, flat, 1), &mut picks);
            assert_eq!(picks.len(), 1);
            assert_eq!(picks[0].rot, rot);
            assert_inside(&picks, &area, open);
            let blocked = Room::new(&area, |x, z| x != d.x || z != d.z).unwrap();
            picks.clear();
            add_mapped(&[d], &blocked, |pad| pad_height(pad, flat, 1), &mut picks);
            add_mapped(&[d], &room, |pad| pad_height(pad, |x, _| x, 1), &mut picks);
            assert!(picks.is_empty());
        }
    }

    #[test]
    fn a_mapped_piece_cannot_displace_a_full_set() {
        let area = rect_cells(0, 0, 50, 45);
        let room = Room::new(&area, open).unwrap();
        let mut picks = plan(&area, &playsets(), open, flat);
        let before = picks.clone();
        let device = Device {
            piece: Piece::Slide,
            x: picks[0].x,
            z: picks[0].z,
            turn: None,
        };
        add_mapped(&[device], &room, |pad| pad_height(pad, flat, 1), &mut picks);
        assert_eq!(picks, before);
    }

    #[test]
    fn a_swing_needs_an_open_margin_beside_walls_and_boardwalks() {
        let area = rect_cells(4, 4, 9, 8);
        let bounds = XZBBox::rect_from_min_max(0, 0, 14, 14).unwrap();
        let roads = CoordinateBitmap::new_empty();
        for obstacle in ["wall", "deck", "clear"] {
            let mut editor = editor_on(Ground::new_flat(0));
            let mut buildings = CoordinateBitmap::new(&bounds);
            let mut bridges = BridgeSurfaceMap::empty();
            match obstacle {
                // Only the interior is in the mask. The wall is at x=4.
                "wall" => buildings.set(3, 6),
                "deck" => bridges.insert_deck(4, 6, 2),
                _ => {}
            }
            scatter_playgrounds(&mut editor, &area, &roads, &buildings, &bridges, 1, SAND);
            let built = area
                .iter()
                .any(|&(x, z)| editor.get_block_absolute(x, 1, z).is_some());
            assert_eq!(built, obstacle == "clear", "{obstacle}");
        }
    }

    #[test]
    fn a_surveyed_slide_without_room_never_turns_into_a_swing() {
        let area = rect_cells(4, 4, 9, 8);
        let mask = CoordinateBitmap::new_empty();
        for x in [6, 11] {
            let mut editor = editor_on(Ground::new_flat(0));
            let mut clutter = Clutter::default();
            clutter.devices.insert(
                1,
                vec![Device {
                    piece: Piece::Slide,
                    x,
                    z: 6,
                    turn: None,
                }],
            );
            editor.set_playground_clutter(Arc::new(clutter));
            scatter_playgrounds(
                &mut editor,
                &area,
                &mask,
                &mask,
                &BridgeSurfaceMap::empty(),
                1,
                SAND,
            );
            let built = area
                .iter()
                .any(|&(x, z)| editor.get_block_absolute(x, 1, z).is_some());
            assert_eq!(built, x == 11);
        }
    }

    #[test]
    fn mapped_equipment_keeps_the_pad_surface_and_respects_generation_options() {
        use crate::block_definitions::{CHAIN_Y, RED_TERRACOTTA};
        use crate::structures::PropSet;
        let area = rect_cells(4, 4, 14, 14);
        let mask = CoordinateBitmap::new_empty();
        let swing = Device::mapped(&ProcessedElement::Node(node(
            3,
            9,
            9,
            &[("playground", "swing"), ("capacity", "2")],
        )))
        .unwrap();
        for (scale, props, seats) in [
            (1.0, PropSet::ALL, 2),
            (0.25, PropSet::ALL, 0),
            (1.0, PropSet::NONE, 0),
        ] {
            let mut editor = editor_on(Ground::new_flat(0));
            editor.set_projection_info("local", scale);
            editor.set_props(props);
            let mut clutter = Clutter::default();
            clutter.devices.insert(1, vec![swing]);
            editor.set_playground_clutter(Arc::new(clutter));
            scatter_playgrounds(
                &mut editor,
                &area,
                &mask,
                &mask,
                &BridgeSurfaceMap::empty(),
                1,
                RED_TERRACOTTA,
            );
            let count = |block, y| {
                area.iter()
                    .filter(|&&(x, z)| editor.get_block_absolute(x, y, z) == Some(block))
                    .count()
            };
            assert_eq!(count(CHAIN_Y, 2), 2 * seats);
            assert_eq!(count(RED_TERRACOTTA, 0), if seats > 0 { 7 * 3 } else { 0 });
            assert_eq!(placed(&editor), 0);
        }
    }

    #[test]
    fn a_paddling_pool_keeps_models_off() {
        assert!(sample().1.contains(34, 11));
    }

    #[test]
    fn a_pitch_mapped_over_the_playground_leaves_its_edge_to_the_margin() {
        assert!(!sample().1.contains(0, 30));
    }

    fn editor_on(ground: Ground) -> WorldEditor<'static> {
        let bbox = Box::leak(Box::new(XZBBox::rect_from_min_max(0, 0, 63, 63).unwrap()));
        let llbbox = LLBBox::new(47.0, 8.0, 47.001, 8.001).unwrap();
        let mut editor = WorldEditor::new(std::env::temp_dir(), bbox, llbbox);
        editor.set_ground(Arc::new(ground));
        editor.set_ground_origin(0, 0);
        editor
    }

    fn placed(editor: &WorldEditor) -> usize {
        (0..64)
            .flat_map(|x| (0..64).map(move |z| (x, z)))
            .filter(|&(x, z)| {
                editor.get_block_absolute(x, editor.get_ground_level(x, z), z) == Some(SAND)
            })
            .count()
    }

    #[test]
    fn a_playground_past_where_this_run_writes_gets_models_on_its_own_side() {
        let mut editor = editor_on(Ground::new_flat(0));
        editor.set_playground_clutter(Arc::new(Clutter {
            own: Some(Rect {
                x0: -20,
                z0: -20,
                x1: 47,
                z1: 83,
            }),
            ..Default::default()
        }));
        let roads = CoordinateBitmap::new_empty();
        scatter_playgrounds(
            &mut editor,
            &rect_cells(0, 10, 63, 49),
            &roads,
            &roads,
            &BridgeSurfaceMap::empty(),
            0,
            SAND,
        );
        assert!(placed(&editor) > 0);
        // Nothing within a chunk of the edge, which the neighbour may build again.
        for x in 48 - SEAM..64 {
            for z in 0..64 {
                for y in 0..16 {
                    assert!(
                        !editor.block_exists_absolute(x, y, z),
                        "block at {x} {y} {z}"
                    );
                }
            }
        }
    }

    #[test]
    fn a_playground_near_where_this_run_writes_keeps_a_chunk_in() {
        let mut editor = editor_on(Ground::new_flat(0));
        editor.set_playground_clutter(Arc::new(Clutter {
            own: Some(Rect {
                x0: 0,
                z0: 0,
                x1: 63,
                z1: 63,
            }),
            ..Default::default()
        }));
        let roads = CoordinateBitmap::new_empty();
        scatter_playgrounds(
            &mut editor,
            &rect_cells(4, 10, 59, 49),
            &roads,
            &roads,
            &BridgeSurfaceMap::empty(),
            0,
            SAND,
        );
        assert!(placed(&editor) > 0);
        let inner = (SEAM..64 - SEAM).collect::<Vec<_>>();
        for x in 0..64 {
            for z in 0..64 {
                if inner.contains(&x) && inner.contains(&z) {
                    continue;
                }
                for y in 0..16 {
                    assert!(
                        !editor.block_exists_absolute(x, y, z),
                        "block at {x} {y} {z}"
                    );
                }
            }
        }
    }

    #[test]
    fn placed_blocks_stay_inside_the_area() {
        // Ground rising a block every eight to the east.
        let heights = (0..64)
            .map(|_| (0..64).map(|x| (x / 8) as f32).collect())
            .collect();
        let mut editor = editor_on(Ground::new_elevation_test(heights, 64, 64));
        let area = rect_cells(10, 10, 49, 49);
        let picks = plan(&area, &playsets(), open, |x, z| terrain(&editor, x, z));
        let roads = CoordinateBitmap::new_empty();
        scatter_playgrounds(
            &mut editor,
            &area,
            &roads,
            &roads,
            &BridgeSurfaceMap::empty(),
            0,
            SAND,
        );
        let inside: FnvHashSet<(i32, i32)> = area.iter().copied().collect();
        let mut placed = 0;
        for x in 0..64 {
            for z in 0..64 {
                let g = editor.get_ground_level(x, z);
                for y in g..g + 16 {
                    if editor.block_exists_absolute(x, y, z) {
                        assert!(inside.contains(&(x, z)), "block at {x} {y} {z}");
                        placed += 1;
                    }
                }
            }
        }
        assert!(placed > 0 && !picks.is_empty());
        // Sand from each column's ground up to the pad's top, on a slope too.
        let mut stacked = false;
        for p in &picks {
            for (x, z) in p.pad.cells() {
                let g = terrain(&editor, x, z);
                stacked |= g < p.top;
                for y in g..=p.top {
                    assert_eq!(
                        editor.get_block_absolute(x, y, z),
                        Some(SAND),
                        "{x} {y} {z}"
                    );
                }
            }
        }
        assert!(stacked, "no pad spans a step");
    }
}
