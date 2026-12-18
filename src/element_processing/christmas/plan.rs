//! What goes where, worked out once from the whole map and drawn by every tile alike:
//! mapped markets laid out, mapped pieces set down, mapped lights strung, and where OSM is
//! silent a tree by the town hall and lights over pedestrian streets.

use super::decor::{self, tree_radius, Small};
use super::layout::{lay_out_stalls, Room, Rows, Stall, StallKind};
use super::lights::{self, spans_along, Span};
use super::{feature, stalls, Feature};
use crate::element_processing::area_layout::{bounds, interior_point, mix, Frame};
use crate::element_processing::merge_way_segments;
use crate::floodfill::flood_fill_area;
use crate::floodfill_cache::CoordinateBitmap;
use crate::osm_parser::{ProcessedElement, ProcessedMemberRole, ProcessedNode};
use crate::world_editor::WorldEditor;
use fnv::{FnvHashMap, FnvHashSet};
use std::collections::HashMap;

/// The masks a placement keeps off.
pub struct Masks<'a> {
    pub footprints: &'a CoordinateBitmap,
    pub carriageway: &'a CoordinateBitmap,
    pub rail: &'a CoordinateBitmap,
    pub roads: &'a CoordinateBitmap,
}

#[derive(Clone, Debug)]
enum Piece {
    Stall {
        stall: Stall,
        tables: bool,
    },
    Pavilion {
        at: (i32, i32),
        seed: u64,
    },
    Tree {
        at: (i32, i32),
        height: i32,
        seed: u64,
        /// The mapped tree it stands in for.
        replaces: Option<u64>,
    },
    Pyramid {
        at: (i32, i32),
        big: bool,
        seed: u64,
    },
    Arch {
        at: (i32, i32),
        right: (i32, i32),
        back: (i32, i32),
        half: i32,
    },
    Crib {
        at: (i32, i32),
        right: (i32, i32),
        back: (i32, i32),
    },
    Rink {
        cells: Vec<(i32, i32)>,
    },
    Small {
        kind: Small,
        at: (i32, i32),
        right: (i32, i32),
        back: (i32, i32),
        seed: u64,
    },
    Lights(Span),
}

impl Piece {
    fn bounds(&self) -> (i32, i32, i32, i32) {
        let around = |(x, z): (i32, i32), r: i32| (x - r, z - r, x + r, z + r);
        match self {
            Piece::Stall { stall, .. } => {
                let (a, b, c, d) = stall.bounds();
                (a - 3, b - 3, c + 3, d + 3)
            }
            Piece::Pavilion { at, .. } => around(*at, 5),
            Piece::Tree { at, height, .. } => around(*at, tree_radius(*height) + 2),
            Piece::Pyramid { at, .. } => around(*at, 8),
            Piece::Arch { at, half, .. } => around(*at, half + 1),
            Piece::Crib { at, .. } => around(*at, 6),
            Piece::Rink { cells } => cells.iter().fold(
                (i32::MAX, i32::MAX, i32::MIN, i32::MIN),
                |(a, b, c, d), &(x, z)| (a.min(x), b.min(z), c.max(x), d.max(z)),
            ),
            Piece::Small { at, kind, .. } => around(*at, kind.reach() + 1),
            Piece::Lights(span) => span.bounds(),
        }
    }

    /// The columns the piece draws in, as tight as its drawing.
    fn extent(&self) -> (i32, i32, i32, i32) {
        let around = |(x, z): (i32, i32), r: i32| (x - r, z - r, x + r, z + r);
        let hull = |cells: &[(i32, i32)]| {
            cells.iter().fold(
                (i32::MAX, i32::MAX, i32::MIN, i32::MIN),
                |(a, b, c, d), &(x, z)| (a.min(x), b.min(z), c.max(x), d.max(z)),
            )
        };
        match self {
            Piece::Stall { stall, tables } => {
                let front = if *tables { -3 } else { -1 };
                let back = super::layout::STALL_DEPTH - 1;
                hull(&[
                    stall.cell(0, front),
                    stall.cell(stall.width - 1, front),
                    stall.cell(0, back),
                    stall.cell(stall.width - 1, back),
                ])
            }
            Piece::Pavilion { at, .. } => around(*at, 4),
            Piece::Tree { at, height, .. } => around(*at, tree_radius(*height) + 1),
            Piece::Pyramid { at, big, .. } => around(*at, if *big { 7 } else { 5 }),
            Piece::Arch {
                at,
                right,
                back,
                half,
            } => hull(&[
                local(*at, *right, *back, -half, 0),
                local(*at, *right, *back, *half, 0),
            ]),
            Piece::Crib { at, right, back } => hull(&[
                local(*at, *right, *back, -3, -1),
                local(*at, *right, *back, 3, -1),
                local(*at, *right, *back, -3, 3),
                local(*at, *right, *back, 3, 3),
            ]),
            Piece::Rink { cells } => hull(cells),
            Piece::Small { at, kind, .. } => around(*at, kind.reach()),
            Piece::Lights(span) => span.bounds(),
        }
    }

    fn draw(&self, ed: &mut WorldEditor) {
        match *self {
            Piece::Stall { ref stall, tables } => stalls::draw_stall(ed, stall, tables),
            Piece::Pavilion { at, seed } => stalls::draw_pavilion(ed, at, seed),
            Piece::Tree {
                at, height, seed, ..
            } => decor::draw_tree(ed, at, height, seed),
            Piece::Pyramid { at, big, seed } => decor::draw_pyramid(ed, at, big, seed),
            Piece::Arch {
                at,
                right,
                back,
                half,
            } => decor::draw_arch(ed, at, right, back, half),
            Piece::Crib { at, right, back } => decor::draw_crib(ed, at, right, back),
            Piece::Rink { ref cells } => decor::draw_rink(ed, cells),
            Piece::Small {
                kind,
                at,
                right,
                back,
                seed,
            } => decor::draw_small(ed, kind, at, right, back, seed),
            Piece::Lights(ref span) => lights::draw_span(ed, span),
        }
    }
}

/// Everything the season puts up in this world, with each piece's bounds.
#[derive(Default)]
pub struct ChristmasPlan {
    pieces: Vec<(Piece, (i32, i32, i32, i32))>,
    /// Mapped trees a Christmas tree stands in for, which are not grown as well.
    replaced: FnvHashSet<u64>,
}

/// The part of a shared world this run draws in, when neighbours draw the rest.
#[derive(Clone, Copy, Debug)]
pub struct Own {
    rect: (i32, i32, i32, i32),
    inset: i32,
    /// The neighbours' rects meet this one exactly, as the pieces of one job do.
    exact: bool,
}

impl Own {
    /// A piece of a job or a live tile: its neighbours tile the world with it, edge to edge.
    pub fn piece(rect: (i32, i32, i32, i32)) -> Self {
        Self {
            rect,
            inset: 2,
            exact: true,
        }
    }

    /// A separate One World area: a neighbour may build its edge chunk again.
    pub fn area(rect: (i32, i32, i32, i32)) -> Self {
        Self {
            rect,
            inset: 16,
            exact: false,
        }
    }

    fn shrunk(&self, by: i32) -> (i32, i32, i32, i32) {
        let (a, b, c, d) = self.rect;
        (a + by, b + by, c - by, d - by)
    }

    /// Where pieces may stand: wholly inside, off the edge.
    fn room(&self) -> (i32, i32, i32, i32) {
        self.shrunk(self.inset)
    }

    /// Whether this run, and no neighbour, decides what stands at `p`.
    fn claims(&self, p: (i32, i32)) -> bool {
        let (a, b, c, d) = if self.exact { self.rect } else { self.room() };
        p.0 >= a && p.0 <= c && p.1 >= b && p.1 <= d
    }

    /// Whether `p` is at least `margin` inside the rect.
    fn deep(&self, p: (i32, i32), margin: i32) -> bool {
        let (a, b, c, d) = self.shrunk(margin);
        p.0 >= a && p.0 <= c && p.1 >= b && p.1 <= d
    }
}

impl ChristmasPlan {
    /// Marks the mapped trees a Christmas tree stands in for, so they are not grown as well.
    pub fn mark_replaced(&self, elements: &mut [ProcessedElement]) {
        if self.replaced.is_empty() {
            return;
        }
        for e in elements {
            if let ProcessedElement::Node(n) = e {
                if self.replaced.contains(&n.id) {
                    n.tags
                        .insert(super::REPLACED_TAG.to_string(), "tree".to_string());
                }
            }
        }
    }

    pub fn len(&self) -> usize {
        self.pieces.len()
    }

    pub fn is_empty(&self) -> bool {
        self.pieces.is_empty()
    }

    /// Draws the pieces that reach this editor's area, lights last so they hang on finished walls.
    pub fn render(&self, ed: &mut WorldEditor) {
        if self.pieces.is_empty() {
            return;
        }
        let (x0, z0, x1, z1) = ed.bounds();
        let reaches = |b: &(i32, i32, i32, i32)| b.0 <= x1 && b.2 >= x0 && b.1 <= z1 && b.3 >= z0;
        for lights in [false, true] {
            for (piece, b) in &self.pieces {
                if matches!(piece, Piece::Lights(_)) == lights && reaches(b) {
                    piece.draw(ed);
                }
            }
        }
    }

    /// Works the plan out from the map and the ground the editor knows.
    /// `own` is the part of a shared world this run draws in; a run of its own has none.
    pub fn build(
        elements: &[ProcessedElement],
        ed: &WorldEditor,
        masks: Masks,
        scale: f64,
        own: Option<Own>,
    ) -> Self {
        let mut site = Site::new(elements, ed, masks, scale, own);
        let map = Mapped::collect(elements);
        let mut plan = Planner {
            site: &mut site,
            pieces: Vec::new(),
        };
        plan.singles(&map);
        plan.markets(&map);
        plan.lights(&map);
        plan.town_hall_trees(&map);
        plan.street_lights(&map);
        // Never half a piece: a seam would cut what reaches past this run's part.
        let pieces: Vec<Piece> = plan
            .pieces
            .into_iter()
            .filter(|p| site.holds(p.extent()))
            .collect();
        let replaced = pieces
            .iter()
            .filter_map(|p| match p {
                Piece::Tree { replaces, .. } => *replaces,
                _ => None,
            })
            .collect();
        Self {
            pieces: pieces
                .into_iter()
                .map(|p| {
                    let b = p.bounds();
                    (p, b)
                })
                .collect(),
            replaced,
        }
    }
}

/// A ring as cells, outer rings filled and inner ones cut out.
#[derive(Clone)]
struct Area {
    outer: Vec<Vec<ProcessedNode>>,
    inner: Vec<Vec<ProcessedNode>>,
}

impl Area {
    fn bounds(&self) -> Option<(f64, f64, f64, f64)> {
        self.outer
            .iter()
            .filter_map(|r| bounds(r))
            .reduce(|a, b| (a.0.min(b.0), a.1.min(b.1), a.2.max(b.2), a.3.max(b.3)))
    }

    fn contains(&self, p: (f64, f64)) -> bool {
        let inside = |rings: &[Vec<ProcessedNode>]| {
            let refs: Vec<&[ProcessedNode]> = rings.iter().map(Vec::as_slice).collect();
            crate::element_processing::area_layout::point_in_rings(&refs, p)
        };
        inside(&self.outer) && !inside(&self.inner)
    }

    fn cells(&self) -> Vec<(i32, i32)> {
        let fill = |ring: &[ProcessedNode]| {
            let coords: Vec<(i32, i32)> = ring.iter().map(|n| (n.x, n.z)).collect();
            flood_fill_area(&coords, None)
        };
        let holes: FnvHashSet<(i32, i32)> = self.inner.iter().flat_map(|r| fill(r)).collect();
        let mut cells: Vec<(i32, i32)> = self
            .outer
            .iter()
            .flat_map(|r| fill(r))
            .filter(|c| !holes.contains(c))
            .collect();
        cells.sort_unstable();
        cells.dedup();
        cells
    }

    fn middle(&self) -> Option<(f64, f64)> {
        self.outer.first().and_then(|r| interior_point(r))
    }
}

fn closed(nodes: &[ProcessedNode]) -> bool {
    nodes.len() >= 4
        && nodes
            .first()
            .zip(nodes.last())
            .is_some_and(|(a, b)| a.id == b.id || (a.x, a.z) == (b.x, b.z))
}

fn area_of(element: &ProcessedElement) -> Option<Area> {
    match element {
        ProcessedElement::Way(w) if closed(&w.nodes) => Some(Area {
            outer: vec![w.nodes.clone()],
            inner: Vec::new(),
        }),
        ProcessedElement::Relation(r) => {
            let rings = |role: ProcessedMemberRole| {
                let mut rings: Vec<Vec<ProcessedNode>> = r
                    .members
                    .iter()
                    .filter(|m| m.role == role)
                    .map(|m| m.way.nodes.clone())
                    .collect();
                merge_way_segments(&mut rings);
                rings.retain(|r| closed(r));
                rings
            };
            let outer = rings(ProcessedMemberRole::Outer);
            (!outer.is_empty()).then(|| Area {
                outer,
                inner: rings(ProcessedMemberRole::Inner),
            })
        }
        _ => None,
    }
}

/// Where an element stands: a node's cell, or the middle of a way or area.
fn spot(element: &ProcessedElement) -> Option<(i32, i32)> {
    match element {
        ProcessedElement::Node(n) => Some((n.x, n.z)),
        ProcessedElement::Way(w) => {
            let p = if closed(&w.nodes) {
                interior_point(&w.nodes)
            } else {
                w.nodes
                    .get(w.nodes.len() / 2)
                    .map(|n| (n.x as f64, n.z as f64))
            }?;
            Some((p.0.round() as i32, p.1.round() as i32))
        }
        ProcessedElement::Relation(_) => {
            let p = area_of(element)?.middle()?;
            Some((p.0.round() as i32, p.1.round() as i32))
        }
    }
}

/// The roomiest cell of a market's whole ground, walls and stands aside.
fn heart(cells: &[(i32, i32)]) -> Option<(i32, i32)> {
    let b = cells.iter().fold(
        (i32::MAX, i32::MAX, i32::MIN, i32::MIN),
        |(a, b, c, d), &(x, z)| (a.min(x), b.min(z), c.max(x), d.max(z)),
    );
    let mut room = Room::new(b);
    for &(x, z) in cells {
        room.set(x, z, true);
    }
    room.roomiest(room.centroid(), None).map(|(p, _)| p)
}

fn inside((x0, z0, x1, z1): (i32, i32, i32, i32), (x, z): (i32, i32)) -> bool {
    x >= x0 && x <= x1 && z >= z0 && z <= z1
}

/// Mapped below ground or indoors.
fn hidden(tags: &HashMap<String, String>) -> bool {
    tags.contains_key("tunnel")
        || tags.get("layer").is_some_and(|l| l.trim().starts_with('-'))
        || tags.get("level").is_some_and(|l| l.trim().starts_with('-'))
        || tags.get("indoor").is_some_and(|v| v == "yes")
}

/// An open public space a market may stand on: a square, a pedestrian area, a market place.
fn open_space(tags: &HashMap<String, String>) -> bool {
    let is = |k: &str, v: &str| tags.get(k).is_some_and(|x| x == v);
    // Below ground, indoors or under a roof is no place for a market.
    let hidden = hidden(tags) || is("covered", "yes");
    // A closed pedestrian way is a loop unless it says it is an area.
    let walked = (is("highway", "pedestrian") || is("highway", "footway"))
        && (is("area", "yes") || is("type", "multipolygon"));
    !tags.contains_key("building")
        && !hidden
        && (is("place", "square")
            || is("amenity", "marketplace")
            || is("area:highway", "pedestrian")
            || walked)
}

/// A square or pedestrian area, with its bounds worked out once.
struct OpenSpace {
    area: Area,
    id: u64,
    bounds: (f64, f64, f64, f64),
}

impl OpenSpace {
    fn size(&self) -> f64 {
        let (a, b, c, d) = self.bounds;
        (c - a + 1.0) * (d - b + 1.0)
    }

    /// How far `p` lies outside the bounds, 0 inside.
    fn gap(&self, p: (f64, f64)) -> f64 {
        let (a, b, c, d) = self.bounds;
        let dx = (a - p.0).max(p.0 - c).max(0.0);
        let dz = (b - p.1).max(p.1 - d).max(0.0);
        dx.hypot(dz)
    }
}

/// What the map holds that the season reads.
struct Mapped<'e> {
    /// Mapped features with their element.
    features: Vec<(Feature, &'e ProcessedElement)>,
    open_spaces: Vec<OpenSpace>,
    town_halls: Vec<(i32, i32)>,
    pedestrian_streets: Vec<&'e [ProcessedNode]>,
}

impl<'e> Mapped<'e> {
    fn collect(elements: &'e [ProcessedElement]) -> Self {
        let mut m = Mapped {
            features: Vec::new(),
            open_spaces: Vec::new(),
            town_halls: Vec::new(),
            pedestrian_streets: Vec::new(),
        };
        for e in elements {
            let tags = e.tags();
            if let Some(f) = feature(tags) {
                m.features.push((f, e));
            }
            if open_space(tags) {
                if let Some(area) = area_of(e) {
                    if let Some(bounds) = area.bounds() {
                        m.open_spaces.push(OpenSpace {
                            area,
                            id: e.id(),
                            bounds,
                        });
                    }
                }
            }
            if tags.get("amenity").is_some_and(|v| v == "townhall") {
                if let Some(p) = spot(e) {
                    m.town_halls.push(p);
                }
            }
            if let ProcessedElement::Way(w) = e {
                if tags.get("highway").is_some_and(|v| v == "pedestrian")
                    && !tags.get("area").is_some_and(|v| v == "yes")
                    && !closed(&w.nodes)
                    && feature(tags).is_none()
                {
                    m.pedestrian_streets.push(&w.nodes);
                }
            }
        }
        m
    }

    fn near(&self, f: Feature, at: (i32, i32), r: i32) -> bool {
        self.features
            .iter()
            .any(|&(g, e)| g == f && spot(e).is_some_and(|p| within(p, at, r)))
    }
}

/// Whether `a` and `b` are at most `r` apart, in i64 so far points do not overflow.
fn within(a: (i32, i32), b: (i32, i32), r: i32) -> bool {
    let (dx, dz) = (
        i64::from(a.0) - i64::from(b.0),
        i64::from(a.1) - i64::from(b.1),
    );
    dx * dx + dz * dz <= i64::from(r) * i64::from(r)
}

/// Circles as (x, z, radius), filed by the 16-block cell holding their middle.
type Circles = FnvHashMap<(i32, i32), Vec<(i32, i32, i32)>>;

/// Things standing on open ground, as circles: benches, lamps, statues, fountains, trees.
struct Points {
    cells: Circles,
}

const POINT_CELL: i32 = 16;

impl Points {
    fn collect(elements: &[ProcessedElement], scale: f64) -> Self {
        let mut cells = Circles::default();
        for e in elements {
            let ProcessedElement::Node(n) = e else {
                continue;
            };
            let Some(r) = point_reach(&n.tags, scale) else {
                continue;
            };
            let key = (n.x.div_euclid(POINT_CELL), n.z.div_euclid(POINT_CELL));
            cells.entry(key).or_default().push((n.x, n.z, r));
        }
        Self { cells }
    }

    fn blocks(&self, x: i32, z: i32) -> bool {
        let (kx, kz) = (x.div_euclid(POINT_CELL), z.div_euclid(POINT_CELL));
        (kx - 1..=kx + 1).any(|cx| {
            (kz - 1..=kz + 1).any(|cz| {
                self.cells.get(&(cx, cz)).is_some_and(|list| {
                    list.iter()
                        .any(|&(px, pz, r)| (px - x).pow(2) + (pz - z).pow(2) <= r * r)
                })
            })
        })
    }
}

/// How far a mapped point keeps a hut away, or None for nothing that stands.
fn point_reach(tags: &HashMap<String, String>, scale: f64) -> Option<i32> {
    if feature(tags).is_some() {
        return None;
    }
    let get = |k: &str| tags.get(k).map(String::as_str);
    let s = |m: f64| ((m * scale).round() as i32).max(1);
    if let Some(r) = crate::structures::fountain::node_spread(tags, scale) {
        return Some(r + 1);
    }
    if get("natural") == Some("tree") {
        return Some(s(3.0));
    }
    if get("historic").is_some() || get("tourism") == Some("artwork") {
        return Some(s(3.0));
    }
    if matches!(
        get("man_made"),
        Some("obelisk" | "column" | "cross" | "maypole")
    ) {
        return Some(s(2.5));
    }
    if matches!(get("leisure"), Some("playground" | "picnic_table")) {
        return Some(s(3.0));
    }
    let stands = [
        "amenity",
        "highway",
        "man_made",
        "emergency",
        "advertising",
        "barrier",
    ]
    .iter()
    .any(|k| tags.contains_key(*k))
        || matches!(get("power"), Some("pole" | "tower"))
        || matches!(get("railway"), Some("tram_stop" | "signal"))
        || get("public_transport").is_some()
        || get("tourism") == Some("information");
    let marketplace = get("amenity") == Some("marketplace");
    (stands && !marketplace).then_some(1)
}

/// Mapped areas inside a square that are not paving: basins, beds, playgrounds, fences.
fn blocks_as_area(tags: &HashMap<String, String>) -> bool {
    let get = |k: &str| tags.get(k).map(String::as_str);
    get("amenity") == Some("fountain")
        || matches!(
            get("natural"),
            Some("water" | "tree_row" | "scrub" | "wood")
        )
        || tags.contains_key("water")
        || matches!(
            get("landuse"),
            Some("grass" | "flowerbed" | "plant_nursery" | "meadow")
        )
        || matches!(get("leisure"), Some("playground" | "garden" | "fountain"))
        || get("barrier").is_some_and(|b| b != "kerb")
        || tags.contains_key("historic")
        || get("tourism") == Some("artwork")
        || tags.contains_key("man_made")
        || get("highway") == Some("steps")
}

/// Planted ground, which a market may be held on.
fn is_green(tags: &HashMap<String, String>) -> bool {
    let get = |k: &str| tags.get(k).map(String::as_str);
    matches!(get("landuse"), Some("grass" | "meadow"))
        || matches!(get("leisure"), Some("garden"))
        || matches!(get("natural"), Some("scrub" | "wood"))
}

/// An outline or line of something standing in a square.
struct Obstacle<'a> {
    nodes: &'a [ProcessedNode],
    closed: bool,
    green: bool,
    bounds: (i32, i32, i32, i32),
}

/// What the map says about open ground, for every placement to ask.
struct Site<'a, 'w> {
    ed: &'a WorldEditor<'w>,
    masks: Masks<'a>,
    /// Where pieces may stand: the world, or this run's own part of it.
    bbox: (i32, i32, i32, i32),
    /// All this run sees, its own part or not.
    world: (i32, i32, i32, i32),
    own: Option<Own>,
    points: Points,
    obstacles: Vec<Obstacle<'a>>,
    taken: FnvHashSet<(i32, i32)>,
    scale: f64,
}

impl<'a, 'w> Site<'a, 'w> {
    fn new(
        elements: &'a [ProcessedElement],
        ed: &'a WorldEditor<'w>,
        masks: Masks<'a>,
        scale: f64,
        own: Option<Own>,
    ) -> Self {
        let obstacles = elements
            .iter()
            .filter_map(|e| match e {
                ProcessedElement::Way(w)
                    if w.nodes.len() >= 2 && blocks_as_area(&w.tags) && !hidden(&w.tags) =>
                {
                    let b = w.nodes.iter().fold(
                        (i32::MAX, i32::MAX, i32::MIN, i32::MIN),
                        |(a, b, c, d), n| (a.min(n.x), b.min(n.z), c.max(n.x), d.max(n.z)),
                    );
                    Some(Obstacle {
                        nodes: &w.nodes,
                        closed: closed(&w.nodes) && !w.tags.contains_key("barrier"),
                        green: is_green(&w.tags),
                        bounds: b,
                    })
                }
                _ => None,
            })
            .collect();
        let world = ed.bounds();
        let bbox = match own.map(|o| o.room()) {
            Some(r) => (
                world.0.max(r.0),
                world.1.max(r.1),
                world.2.min(r.2),
                world.3.min(r.3),
            ),
            None => world,
        };
        Self {
            ed,
            masks,
            bbox,
            world,
            own,
            points: Points::collect(elements, scale),
            obstacles,
            taken: FnvHashSet::default(),
            scale,
        }
    }

    /// Whether this run decides what stands at `p`, rather than a neighbour.
    fn claims(&self, p: (i32, i32)) -> bool {
        self.own.is_none_or(|o| o.claims(p))
    }

    /// Whether a rect lies wholly where pieces may stand.
    fn holds(&self, r: (i32, i32, i32, i32)) -> bool {
        let b = self.bbox;
        r.0 >= b.0 && r.1 >= b.1 && r.2 <= b.2 && r.3 <= b.3
    }

    /// Open ground where pieces may stand.
    fn open(&self, x: i32, z: i32) -> bool {
        inside(self.bbox, (x, z)) && self.ground(x, z)
    }

    /// Open ground anywhere this run sees: no wall, car lane, track, water or standing thing.
    fn ground(&self, x: i32, z: i32) -> bool {
        inside(self.world, (x, z))
            && !self.masks.footprints.contains(x, z)
            && !self.masks.carriageway.contains(x, z)
            && !self.masks.rail.contains(x, z)
            && !self.taken.contains(&(x, z))
            && !self.points.blocks(x, z)
            && !self.ed.water_at(x, z)
    }

    /// Open, and clear of the crowns and trunks of trees. Paving grows no canopy trees.
    fn clear(&self, x: i32, z: i32) -> bool {
        self.open(x, z)
            && !self.ed.under_mapped_crown(x, z)
            && (self.ed.surface_is_sealed(x, z) || !self.ed.trunk_near(x, z))
    }

    /// The cells mapped obstacles cover inside `b`, padded by one; big greens are ground.
    fn obstacle_cells(&self, b: (i32, i32, i32, i32)) -> FnvHashSet<(i32, i32)> {
        let mut out = FnvHashSet::default();
        let size = |r: &(i32, i32, i32, i32)| i64::from(r.2 - r.0 + 1) * i64::from(r.3 - r.1 + 1);
        let middle = ((b.0 + b.2) / 2, (b.1 + b.3) / 2);
        for o in &self.obstacles {
            let ob = &o.bounds;
            if ob.0 > b.2 || ob.2 < b.0 || ob.1 > b.3 || ob.3 < b.1 {
                continue;
            }
            // An area as big as the market is a district it lies in, a castle or a park.
            if o.closed && size(ob) > size(&b) {
                continue;
            }
            if o.green
                && (size(ob) * 2 > size(&b)
                    || (ob.0 <= middle.0
                        && ob.2 >= middle.0
                        && ob.1 <= middle.1
                        && ob.3 >= middle.1))
            {
                continue;
            }
            let mut cells: Vec<(i32, i32)> = Vec::new();
            for w in o.nodes.windows(2) {
                for (x, _, z) in
                    crate::bresenham::bresenham_line(w[0].x, 0, w[0].z, w[1].x, 0, w[1].z)
                {
                    cells.push((x, z));
                }
            }
            if o.closed {
                let ring: Vec<(i32, i32)> = o.nodes.iter().map(|n| (n.x, n.z)).collect();
                cells.extend(flood_fill_area(&ring, None));
            }
            for (x, z) in cells {
                for dz in -1..=1 {
                    for dx in -1..=1 {
                        out.insert((x + dx, z + dz));
                    }
                }
            }
        }
        out
    }

    fn take(&mut self, cells: impl Iterator<Item = (i32, i32)>) {
        self.taken.extend(cells);
    }

    /// The local frame that faces the most open ground from `at`: its back to the rest.
    fn facing(&self, at: (i32, i32)) -> ((i32, i32), (i32, i32)) {
        let run = |d: (i32, i32)| {
            (1..=14)
                .take_while(|&k| self.open(at.0 + d.0 * k, at.1 + d.1 * k))
                .count()
        };
        let front = [(0, 1), (1, 0), (0, -1), (-1, 0)]
            .into_iter()
            .max_by_key(|&d| run(d))
            .unwrap_or((0, 1));
        let back = (-front.0, -front.1);
        ((-back.1, back.0), back)
    }
}

fn disc(c: (i32, i32), r: i32) -> impl Iterator<Item = (i32, i32)> {
    (-r..=r).flat_map(move |dz| {
        (-r..=r)
            .filter(move |dx| dx * dx + dz * dz <= r * r + r)
            .map(move |dx| (c.0 + dx, c.1 + dz))
    })
}

fn local(at: (i32, i32), right: (i32, i32), back: (i32, i32), u: i32, v: i32) -> (i32, i32) {
    (
        at.0 + u * right.0 + v * back.0,
        at.1 + u * right.1 + v * back.1,
    )
}

/// The height a mapped `height` gives, in blocks, or `default` metres.
fn height_blocks(tags: &HashMap<String, String>, default: f64, scale: f64) -> i32 {
    let metres = tags
        .get("height")
        .and_then(|h| h.trim().trim_end_matches('m').trim().parse::<f64>().ok())
        .filter(|h| h.is_finite() && *h > 0.0)
        .unwrap_or(default);
    (metres * scale).round().clamp(6.0, 40.0) as i32
}

struct Planner<'s, 'a, 'w> {
    site: &'s mut Site<'a, 'w>,
    pieces: Vec<Piece>,
}

impl Planner<'_, '_, '_> {
    fn push(&mut self, piece: Piece) {
        self.pieces.push(piece);
    }

    /// The first spot within `slack` of `at` where a piece `half` wide each way fits.
    fn settle(
        &self,
        at: (i32, i32),
        slack: i32,
        half: i32,
        fits: impl Fn(&Site, (i32, i32)) -> bool,
    ) -> Option<(i32, i32)> {
        // A point by the edge of where pieces may stand moves in far enough to fit.
        let b = self.site.bbox;
        let at = if inside(self.site.world, at) && b.2 - b.0 > 2 * half && b.3 - b.1 > 2 * half {
            (
                at.0.clamp(b.0 + half, b.2 - half),
                at.1.clamp(b.1 + half, b.3 - half),
            )
        } else {
            at
        };
        let mut offsets: Vec<(i32, i32)> = (-slack..=slack)
            .flat_map(|dz| (-slack..=slack).map(move |dx| (dx, dz)))
            .collect();
        offsets.sort_by_key(|&(dx, dz)| (dx * dx + dz * dz, dz, dx));
        offsets
            .into_iter()
            .map(|(dx, dz)| (at.0 + dx, at.1 + dz))
            .find(|&p| fits(self.site, p))
    }

    /// Mapped trees, pyramids, arches, cribs, rinks and the long tail, where they are mapped.
    fn singles(&mut self, map: &Mapped) {
        let s = self.site.scale;
        for &(f, e) in &map.features {
            let id = e.id();
            let seed = crate::deterministic_rng::seeded(mix(id ^ 0x584D_4153));
            let Some(at) = spot(e) else {
                continue;
            };
            // Indoors, in a church or a shop window: not drawn. A neighbour's to decide: not here.
            if self.site.masks.footprints.contains(at.0, at.1) || !self.site.claims(at) {
                continue;
            }
            match f {
                Feature::Tree => {
                    // A mapped tree it replaces grows on the far side of a seam unless it is
                    // so far in that the neighbour builds none of it.
                    let grown = matches!(e, ProcessedElement::Node(n)
                        if n.tags.get("natural").is_some_and(|v| v == "tree"));
                    let margin = crate::one_world::PIECE_HALO_BLOCKS;
                    if grown && self.site.own.is_some_and(|o| !o.deep(at, margin)) {
                        continue;
                    }
                    let mut height = height_blocks(e.tags(), 15.0, s);
                    // A mapped tree stands where it is mapped, smaller if it must.
                    loop {
                        let r = tree_radius(height) + 1;
                        let fits =
                            |site: &Site, p: (i32, i32)| disc(p, r).all(|(x, z)| site.open(x, z));
                        if let Some(p) = self.settle(at, 2, r, fits) {
                            self.site.take(disc(p, r));
                            self.push(Piece::Tree {
                                at: p,
                                height,
                                seed,
                                replaces: grown.then_some(id),
                            });
                            break;
                        }
                        if height <= 6 {
                            break;
                        }
                        height = (height * 3 / 4).max(6);
                    }
                }
                Feature::Pyramid => {
                    let big = height_blocks(e.tags(), 5.0, s) >= 8;
                    for (big, r) in [(big, if big { 6 } else { 4 }), (false, 4)] {
                        let fits = |site: &Site, p: (i32, i32)| {
                            disc(p, r + 1).all(|(x, z)| site.clear(x, z))
                        };
                        if let Some(p) = self.settle(at, 3, r + 1, fits) {
                            self.site.take(disc(p, r + 1));
                            self.push(Piece::Pyramid { at: p, big, seed });
                            break;
                        }
                    }
                }
                Feature::Arch => {
                    let (right, back) = self.site.facing(at);
                    for half in [6, 4] {
                        let cells = |p: (i32, i32)| {
                            (-half..=half).flat_map(move |u| {
                                (-1..=1).map(move |v| local(p, right, back, u, v))
                            })
                        };
                        let fits =
                            |site: &Site, p: (i32, i32)| cells(p).all(|(x, z)| site.clear(x, z));
                        if let Some(p) = self.settle(at, 2, half, fits) {
                            self.site.take(cells(p));
                            self.push(Piece::Arch {
                                at: p,
                                right,
                                back,
                                half,
                            });
                            break;
                        }
                    }
                }
                Feature::Crib => {
                    let (right, back) = self.site.facing(at);
                    let cells = |p: (i32, i32)| {
                        (-3..=3)
                            .flat_map(move |u| (-2..=3).map(move |v| local(p, right, back, u, v)))
                    };
                    let fits = |site: &Site, p: (i32, i32)| cells(p).all(|(x, z)| site.clear(x, z));
                    if let Some(p) = self.settle(at, 3, 3, fits) {
                        self.site.take(cells(p));
                        self.push(Piece::Crib { at: p, right, back });
                    }
                }
                Feature::Rink => self.rink(e, at),
                Feature::Piece(kind) => {
                    let r = kind.reach();
                    let fits =
                        |site: &Site, p: (i32, i32)| disc(p, r).all(|(x, z)| site.clear(x, z));
                    if let Some(p) = self.settle(at, 2, r, fits) {
                        let (right, back) = self.site.facing(p);
                        self.site.take(disc(p, r + 1));
                        self.push(Piece::Small {
                            kind,
                            at: p,
                            right,
                            back,
                            seed,
                        });
                    }
                }
                // A lit house or garden mapped as a point: a cone of lights in its yard.
                Feature::Lighting if matches!(e, ProcessedElement::Node(_)) => {
                    let r = Small::Cone.reach();
                    let fits =
                        |site: &Site, p: (i32, i32)| disc(p, r).all(|(x, z)| site.clear(x, z));
                    if let Some(p) = self.settle(at, 2, r, fits) {
                        self.site.take(disc(p, r + 1));
                        self.push(Piece::Small {
                            kind: Small::Cone,
                            at: p,
                            right: (1, 0),
                            back: (0, 1),
                            seed,
                        });
                    }
                }
                Feature::Lighting | Feature::Market => {}
            }
        }
    }

    /// A rink fills its mapped outline, or a modest one goes round a mapped point.
    fn rink(&mut self, e: &ProcessedElement, at: (i32, i32)) {
        if e.tags().get("leisure").is_some_and(|v| v == "ice_rink") {
            return;
        }
        let s = self.site.scale;
        let wanted: Vec<Vec<(i32, i32)>> = if let Some(area) = area_of(e) {
            vec![area.cells()]
        } else {
            let (l, w) = (((18.0 * s) as i32).max(8), ((11.0 * s) as i32).max(6));
            [
                (l, w),
                (w, l),
                (l * 2 / 3, w * 2 / 3),
                (w * 2 / 3, l * 2 / 3),
            ]
            .iter()
            .map(|&(l, w)| {
                let (x0, z0) = (at.0 - l / 2, at.1 - w / 2);
                (x0..=x0 + l)
                    .flat_map(|x| (z0..=z0 + w).map(move |z| (x, z)))
                    .collect()
            })
            .collect()
        };
        for cells in wanted {
            if cells.len() >= 24 && cells.iter().all(|&(x, z)| self.site.open(x, z)) {
                self.site.take(cells.iter().copied());
                self.push(Piece::Rink { cells });
                return;
            }
        }
    }

    /// Lays out every mapped market.
    fn markets(&mut self, map: &Mapped) {
        let s = self.site.scale;
        if s < 0.5 {
            return;
        }
        for &(f, e) in &map.features {
            if f != Feature::Market || e.tags().contains_key("building") {
                continue;
            }
            let Some(at) = spot(e) else {
                continue;
            };
            if self.site.masks.footprints.contains(at.0, at.1) {
                continue;
            }
            let (cells, along_x, mapped) = match area_of(e) {
                Some(area) => {
                    let along = Frame::of(&area.outer[0]).map(|f| f.along_axis().0 != 0);
                    (area.cells(), along, true)
                }
                None => self.ground_around(map, at),
            };
            if cells.len() < 40 {
                continue;
            }
            // Its tree and bar are the run's where mapped ground is roomiest, else where the point is.
            let heart = (mapped && self.site.own.is_some())
                .then(|| heart(&cells))
                .flatten();
            let unique = self.site.claims(heart.unwrap_or(at));
            self.market(e.id(), &cells, along_x, map, unique);
        }
    }

    /// The ground of a market point: the square holding it (mapped), or paving around it.
    fn ground_around(&self, map: &Mapped, at: (i32, i32)) -> (Vec<(i32, i32)>, Option<bool>, bool) {
        let reach = (60.0 * self.site.scale).round() as i32;
        let p = (at.0 as f64 + 0.5, at.1 as f64 + 0.5);
        let holder = map
            .open_spaces
            .iter()
            .filter(|o| {
                let b = o.bounds;
                p.0 >= b.0
                    && p.0 <= b.2 + 1.0
                    && p.1 >= b.1
                    && p.1 <= b.3 + 1.0
                    && o.area.contains(p)
            })
            .min_by(|a, b| a.size().total_cmp(&b.size()));
        if let Some(OpenSpace { area, .. }) = holder {
            // A square of a usual size holds the market whole; a vast one only round the point.
            let all = area.cells();
            let whole = (all.len() as f64) <= 25_000.0 * self.site.scale * self.site.scale;
            let reach = if whole { i32::MAX / 4 } else { reach };
            let cells = all.into_iter().filter(|&c| within(c, at, reach)).collect();
            let along = Frame::of(&area.outer[0]).map(|f| f.along_axis().0 != 0);
            return (cells, along, true);
        }
        // Spread over paving all this run sees, as far as the reach, never through walls.
        let reach = (28.0 * self.site.scale).round() as i32;
        let paved = |x: i32, z: i32| {
            self.site.ed.surface_is_sealed(x, z) || self.site.masks.roads.contains(x, z)
        };
        // A point off this run's ground may be on paving it cannot see: paving only.
        let any_ground = inside(self.site.world, at) && !paved(at.0, at.1);
        let mut seen: FnvHashSet<(i32, i32)> = FnvHashSet::default();
        let mut queue = std::collections::VecDeque::from([at]);
        seen.insert(at);
        while let Some((x, z)) = queue.pop_front() {
            for (dx, dz) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
                let (nx, nz) = (x + dx, z + dz);
                let r2 = (nx - at.0).pow(2) + (nz - at.1).pow(2);
                let limit = if any_ground { reach * 2 / 3 } else { reach };
                if r2 > limit * limit || seen.contains(&(nx, nz)) {
                    continue;
                }
                if self.site.ground(nx, nz) && (any_ground || paved(nx, nz)) {
                    seen.insert((nx, nz));
                    queue.push_back((nx, nz));
                }
            }
        }
        let mut cells: Vec<(i32, i32)> = seen.into_iter().collect();
        cells.sort_unstable();
        (cells, None, false)
    }

    /// One market over `cells`: its centrepiece, perhaps a round bar, then rows of huts.
    fn market(
        &mut self,
        id: u64,
        cells: &[(i32, i32)],
        along_x: Option<bool>,
        map: &Mapped,
        unique: bool,
    ) {
        let s = self.site.scale;
        let b = cells.iter().fold(
            (i32::MAX, i32::MAX, i32::MIN, i32::MIN),
            |(a, b, c, d), &(x, z)| (a.min(x), b.min(z), c.max(x), d.max(z)),
        );
        let blocked = self.site.obstacle_cells(b);
        let mut room = Room::new(b);
        for &(x, z) in cells {
            room.set(x, z, !blocked.contains(&(x, z)) && self.site.clear(x, z));
        }
        room.erode();
        let seed = crate::deterministic_rng::seeded(mix(id ^ 0x4D41_524B));
        let centre = room.centroid();
        let area = cells.len();
        // A mapped tree or pyramid in the market is its centrepiece; else one is put up.
        let (cx, cz) = (centre.0 as i32, centre.1 as i32);
        let reach = ((area as f64).sqrt() * 0.6) as i32;
        let mapped_centre =
            map.near(Feature::Tree, (cx, cz), reach) || map.near(Feature::Pyramid, (cx, cz), reach);
        let mut middle = None;
        if unique && !mapped_centre && room.count() >= 300 {
            let height = (((area as f64).sqrt() * 0.22).round() as i32).clamp(9, 18);
            let pyramid = seed.is_multiple_of(4) && room.count() >= 900;
            let need = if pyramid { 8 } else { tree_radius(height) + 2 };
            if let Some((p, clear)) = room.roomiest(centre, None) {
                if clear > need {
                    room.take_disc(p, need + 1);
                    middle = Some(p);
                    self.site.take(disc(p, need));
                    self.push(if pyramid {
                        Piece::Pyramid {
                            at: p,
                            big: true,
                            seed,
                        }
                    } else {
                        Piece::Tree {
                            at: p,
                            height,
                            seed,
                            replaces: None,
                        }
                    });
                }
            }
        }
        // A round mulled-wine bar on a big market.
        if unique && room.count() >= 1200 {
            let away = middle.map(|p| (p, 18));
            if let Some((p, clear)) = room.roomiest(centre, away) {
                if clear >= 8 {
                    room.take_disc(p, 7);
                    self.site.take(disc(p, 5));
                    self.push(Piece::Pavilion {
                        at: p,
                        seed: seed >> 3,
                    });
                }
            }
        }
        let rows = Rows {
            along_x: along_x.unwrap_or_else(|| room.runs_along_x()),
            aisle: ((5.0 * s).round() as i32).max(3),
            run: 4 + (seed % 3) as i32,
            seed,
        };
        let stalls = lay_out_stalls(&mut room, rows);
        for stall in stalls.into_iter().take(500) {
            let mut tables = false;
            if stall.kind == StallKind::MulledWine {
                let spots = [stall.cell(1, -3), stall.cell(stall.width - 2, -3)];
                if spots.iter().all(|&(x, z)| room.free(x, z)) {
                    tables = true;
                    for (x, z) in spots {
                        room.set(x, z, false);
                    }
                }
            }
            self.site.take(
                (0..stall.width)
                    .flat_map(|u| (-1..super::layout::STALL_DEPTH).map(move |v| (u, v)))
                    .map(|(u, v)| stall.cell(u, v)),
            );
            self.push(Piece::Stall { stall, tables });
        }
    }

    /// Mapped strings of lights: across the street a way follows, from house front to front.
    fn lights(&mut self, map: &Mapped) {
        for &(f, e) in &map.features {
            if f != Feature::Lighting {
                continue;
            }
            if let ProcessedElement::Way(w) = e {
                if closed(&w.nodes) && !w.tags.contains_key("highway") {
                    continue;
                }
                let step = (8.0 * self.site.scale).max(4.0);
                for span in spans_along(&w.nodes, self.site.masks.footprints, step, 16) {
                    if self.site.holds(span.bounds()) {
                        self.push(Piece::Lights(span));
                    }
                }
            }
        }
    }

    /// Where no tree is mapped near a town hall, one on the square in front of it.
    fn town_hall_trees(&mut self, map: &Mapped) {
        let s = self.site.scale;
        let reach = (90.0 * s) as i32;
        let mut used: FnvHashSet<u64> = FnvHashSet::default();
        for &hall in &map.town_halls {
            if !self.site.claims(hall) {
                continue;
            }
            let h = (hall.0 as f64, hall.1 as f64);
            // The bounds first: a square's middle is costly and most squares are far away.
            let near_square = map
                .open_spaces
                .iter()
                .filter(|o| {
                    !used.contains(&o.id) && o.size() >= 250.0 * s * s && o.gap(h) <= reach as f64
                })
                .filter_map(|o| {
                    let m = o.area.middle()?;
                    let d = (m.0 - h.0).hypot(m.1 - h.1);
                    (d <= reach as f64).then_some((o, m, d))
                })
                .min_by(|a, b| a.2.total_cmp(&b.2));
            let Some((square, m, _)) = near_square else {
                continue;
            };
            let id = square.id;
            used.insert(id);
            let mid = (m.0 as i32, m.1 as i32);
            let quiet = (150.0 * s) as i32;
            if map.near(Feature::Tree, mid, quiet)
                || map.near(Feature::Market, mid, quiet)
                || self.pieces.iter().any(|p| match p {
                    Piece::Tree { at, .. } | Piece::Pyramid { at, .. } => within(*at, mid, quiet),
                    _ => false,
                })
            {
                continue;
            }
            // A thin or hollow area can hold no cell at all.
            let cells = square.area.cells();
            if cells.is_empty() {
                continue;
            }
            let b = cells.iter().fold(
                (i32::MAX, i32::MAX, i32::MIN, i32::MIN),
                |(a, b, c, d), &(x, z)| (a.min(x), b.min(z), c.max(x), d.max(z)),
            );
            let blocked = self.site.obstacle_cells(b);
            let mut room = Room::new(b);
            for &(x, z) in &cells {
                room.set(x, z, !blocked.contains(&(x, z)) && self.site.clear(x, z));
            }
            // Nearer the town hall than the middle, where the square opens up in front of it.
            let toward = ((m.0 * 2.0 + h.0) / 3.0, (m.1 * 2.0 + h.1) / 3.0);
            let Some((p, clear)) = room.roomiest(toward, None) else {
                continue;
            };
            for height in [(14.0 * s) as i32, (10.0 * s) as i32, 7] {
                let height = height.max(6);
                if clear > tree_radius(height) + 1 {
                    self.site.take(disc(p, tree_radius(height) + 1));
                    let seed = crate::deterministic_rng::seeded(mix(id ^ 0x5452_4545));
                    self.push(Piece::Tree {
                        at: p,
                        height,
                        seed,
                        replaces: None,
                    });
                    break;
                }
            }
        }
    }

    /// Lights over pedestrian streets lined with houses, where none are mapped nearby.
    fn street_lights(&mut self, map: &Mapped) {
        let s = self.site.scale;
        if s < 0.5 {
            return;
        }
        let quiet = (120.0 * s) as i32;
        let mut count = 0;
        for nodes in &map.pedestrian_streets {
            let Some(mid) = nodes.get(nodes.len() / 2).map(|n| (n.x, n.z)) else {
                continue;
            };
            if map.near(Feature::Lighting, mid, quiet) {
                continue;
            }
            for span in spans_along(
                nodes,
                self.site.masks.footprints,
                9.0 * s,
                (12.0 * s) as i32,
            ) {
                if count >= 2000 {
                    return;
                }
                if self.site.holds(span.bounds()) {
                    count += 1;
                    self.push(Piece::Lights(span));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::block_definitions::{CAVE_VINES, GLOWSTONE, LIGHT, SHROOMLIGHT};
    use crate::osm_parser::{ProcessedMember, ProcessedRelation, ProcessedWay};

    fn tags(pairs: &[(&str, &str)]) -> HashMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    #[test]
    fn standing_things_keep_huts_away_and_paving_does_not() {
        assert_eq!(point_reach(&tags(&[("amenity", "bench")]), 1.0), Some(1));
        assert_eq!(
            point_reach(&tags(&[("highway", "street_lamp")]), 1.0),
            Some(1)
        );
        assert_eq!(point_reach(&tags(&[("natural", "tree")]), 1.0), Some(3));
        assert_eq!(
            point_reach(&tags(&[("historic", "memorial")]), 1.0),
            Some(3)
        );
        assert!(point_reach(&tags(&[("amenity", "fountain")]), 1.0).unwrap() >= 2);
        assert_eq!(point_reach(&tags(&[("amenity", "marketplace")]), 1.0), None);
        assert_eq!(point_reach(&tags(&[("name", "Altmarkt")]), 1.0), None);
        assert_eq!(point_reach(&tags(&[("xmas:feature", "tree")]), 1.0), None);
    }

    #[test]
    fn squares_and_pedestrian_areas_are_open_space() {
        assert!(open_space(&tags(&[("place", "square")])));
        assert!(open_space(&tags(&[
            ("highway", "pedestrian"),
            ("area", "yes")
        ])));
        assert!(open_space(&tags(&[("amenity", "marketplace")])));
        assert!(!open_space(&tags(&[
            ("amenity", "marketplace"),
            ("building", "yes")
        ])));
        assert!(!open_space(&tags(&[("highway", "footway")])));
        assert!(!open_space(&tags(&[("highway", "pedestrian")])));
        assert!(!open_space(&tags(&[
            ("highway", "pedestrian"),
            ("area", "yes"),
            ("tunnel", "yes"),
            ("layer", "-1")
        ])));
        assert!(open_space(&tags(&[
            ("highway", "pedestrian"),
            ("type", "multipolygon")
        ])));
    }

    fn square_market() -> (
        crate::coordinate_system::cartesian::XZBBox,
        Vec<ProcessedElement>,
    ) {
        use crate::element_processing::building_test_support::rect_way;
        let xzbbox =
            crate::coordinate_system::cartesian::XZBBox::rect_from_min_max(0, 0, 130, 100).unwrap();
        let node = |id: u64, x: i32, z: i32, pairs: &[(&str, &str)]| {
            ProcessedElement::Node(ProcessedNode {
                id,
                tags: tags(pairs).into(),
                x,
                z,
            })
        };
        let elements = vec![
            ProcessedElement::Way(rect_way(1, 10, 10, 100, 80, &[("place", "square")])),
            ProcessedElement::Way(rect_way(2, 20, 20, 27, 27, &[("building", "kiosk")])),
            ProcessedElement::Way(rect_way(3, 70, 20, 75, 25, &[("amenity", "fountain")])),
            ProcessedElement::Way(rect_way(
                4,
                105,
                10,
                125,
                60,
                &[("building", "townhall"), ("amenity", "townhall")],
            )),
            node(10, 55, 45, &[("xmas:feature", "market")]),
            node(11, 60, 60, &[("amenity", "bench")]),
            node(12, 40, 70, &[("historic", "memorial")]),
        ];
        (xzbbox, elements)
    }

    fn footprints(
        xzbbox: &crate::coordinate_system::cartesian::XZBBox,
        elements: &[ProcessedElement],
    ) -> CoordinateBitmap {
        let mut bits = CoordinateBitmap::new(xzbbox);
        for e in elements {
            if let ProcessedElement::Way(w) = e {
                if w.tags.contains_key("building") {
                    let ring: Vec<(i32, i32)> = w.nodes.iter().map(|n| (n.x, n.z)).collect();
                    for (x, z) in flood_fill_area(&ring, None) {
                        bits.set(x, z);
                    }
                }
            }
        }
        bits
    }

    #[test]
    fn a_market_on_a_square_keeps_off_buildings_fountains_and_benches() {
        let (xzbbox, elements) = square_market();
        let walls = footprints(&xzbbox, &elements);
        let empty = CoordinateBitmap::new(&xzbbox);
        let ed = crate::element_processing::building_test_support::test_editor(&xzbbox);
        let masks = Masks {
            footprints: &walls,
            carriageway: &empty,
            rail: &empty,
            roads: &empty,
        };
        let plan = ChristmasPlan::build(&elements, &ed, masks, 1.0, None);
        let stalls: Vec<&Stall> = plan
            .pieces
            .iter()
            .filter_map(|(p, _)| match p {
                Piece::Stall { stall, .. } => Some(stall),
                _ => None,
            })
            .collect();
        assert!(stalls.len() >= 15, "{} huts", stalls.len());
        let trees = plan
            .pieces
            .iter()
            .filter(|(p, _)| matches!(p, Piece::Tree { .. } | Piece::Pyramid { .. }))
            .count();
        assert_eq!(
            trees, 1,
            "one centrepiece, and no town hall tree beside the market"
        );
        for s in &stalls {
            for u in 0..s.width {
                for v in -1..super::super::layout::STALL_DEPTH {
                    let (x, z) = s.cell(u, v);
                    assert!(
                        (11..100).contains(&x) && (11..80).contains(&z),
                        "{s:?} off the square"
                    );
                    assert!(!walls.contains(x, z), "{s:?} in a building");
                    assert!(
                        !((69..=76).contains(&x) && (19..=26).contains(&z)),
                        "{s:?} in the fountain"
                    );
                    assert!((x - 60).pow(2) + (z - 60).pow(2) > 1, "{s:?} on the bench");
                    assert!(
                        (x - 40).pow(2) + (z - 70).pow(2) > 9,
                        "{s:?} on the memorial"
                    );
                }
            }
        }
        // Drawn, the huts stand where they were planned, with fairy lights and no lamp blocks.
        let mut world = crate::element_processing::building_test_support::test_editor(&xzbbox);
        plan.render(&mut world);
        let count = |block| {
            stalls
                .iter()
                .flat_map(|s| (0..s.width).flat_map(move |u| (-1..4).map(move |v| s.cell(u, v))))
                .flat_map(|(x, z)| (1..=6).map(move |y| (x, y, z)))
                .filter(|&(x, y, z)| world.get_block_absolute(x, y, z) == Some(block))
                .count()
        };
        assert!(count(CAVE_VINES) >= stalls.len(), "fairy lights");
        assert!(count(LIGHT) >= stalls.len(), "lit inside");
        assert_eq!(count(GLOWSTONE) + count(SHROOMLIGHT), 0, "lamp blocks");
    }

    #[test]
    fn a_town_hall_square_gets_a_tree_when_none_is_mapped() {
        let (xzbbox, mut elements) = square_market();
        // No market this time; the town hall stands beside the square.
        elements.retain(|e| e.id() != 10);
        let walls = footprints(&xzbbox, &elements);
        let empty = CoordinateBitmap::new(&xzbbox);
        let ed = crate::element_processing::building_test_support::test_editor(&xzbbox);
        let masks = |w| Masks {
            footprints: w,
            carriageway: &empty,
            rail: &empty,
            roads: &empty,
        };
        let plan = ChristmasPlan::build(&elements, &ed, masks(&walls), 1.0, None);
        let trees: Vec<(i32, i32)> = plan
            .pieces
            .iter()
            .filter_map(|(p, _)| match p {
                Piece::Tree { at, .. } => Some(*at),
                _ => None,
            })
            .collect();
        assert_eq!(trees.len(), 1, "{trees:?}");
        let (x, z) = trees[0];
        assert!((11..100).contains(&x) && (11..80).contains(&z));
        // A mapped tree nearby leaves the square as it is.
        elements.push(ProcessedElement::Node(ProcessedNode {
            id: 99,
            tags: tags(&[("xmas:feature", "tree")]).into(),
            x: 300,
            z: 300,
        }));
        elements.push(ProcessedElement::Node(ProcessedNode {
            id: 98,
            tags: tags(&[("xmas:feature", "tree"), ("natural", "tree")]).into(),
            x: 85,
            z: 70,
        }));
        let plan = ChristmasPlan::build(&elements, &ed, masks(&walls), 1.0, None);
        let trees: Vec<(i32, i32)> = plan
            .pieces
            .iter()
            .filter_map(|(p, _)| match p {
                Piece::Tree { at, .. } => Some(*at),
                _ => None,
            })
            .collect();
        assert_eq!(trees.len(), 1, "only the mapped one: {trees:?}");
        assert!((trees[0].0 - 85).abs() <= 2 && (trees[0].1 - 70).abs() <= 2);
    }

    #[test]
    fn a_crib_in_a_church_is_left_indoors() {
        use crate::element_processing::building_test_support::rect_way;
        let xzbbox =
            crate::coordinate_system::cartesian::XZBBox::rect_from_min_max(0, 0, 60, 60).unwrap();
        let elements = vec![
            ProcessedElement::Way(rect_way(1, 10, 10, 40, 30, &[("building", "church")])),
            ProcessedElement::Node(ProcessedNode {
                id: 2,
                tags: tags(&[("xmas:feature", "crib")]).into(),
                x: 20,
                z: 20,
            }),
            ProcessedElement::Node(ProcessedNode {
                id: 3,
                tags: tags(&[("xmas:feature", "crib")]).into(),
                x: 25,
                z: 45,
            }),
        ];
        let walls = footprints(&xzbbox, &elements);
        let empty = CoordinateBitmap::new(&xzbbox);
        let ed = crate::element_processing::building_test_support::test_editor(&xzbbox);
        let masks = Masks {
            footprints: &walls,
            carriageway: &empty,
            rail: &empty,
            roads: &empty,
        };
        let plan = ChristmasPlan::build(&elements, &ed, masks, 1.0, None);
        let cribs: Vec<(i32, i32)> = plan
            .pieces
            .iter()
            .filter_map(|(p, _)| match p {
                Piece::Crib { at, .. } => Some(*at),
                _ => None,
            })
            .collect();
        assert_eq!(cribs.len(), 1, "{cribs:?}");
        assert!((cribs[0].1 - 45).abs() <= 3);
    }

    fn plan_over(
        xzbbox: &crate::coordinate_system::cartesian::XZBBox,
        elements: &[ProcessedElement],
        own: Option<Own>,
    ) -> ChristmasPlan {
        plan_paved(xzbbox, elements, own, None)
    }

    fn plan_paved(
        xzbbox: &crate::coordinate_system::cartesian::XZBBox,
        elements: &[ProcessedElement],
        own: Option<Own>,
        paved: Option<(i32, i32, i32, i32)>,
    ) -> ChristmasPlan {
        let walls = footprints(xzbbox, elements);
        let empty = CoordinateBitmap::new(xzbbox);
        let mut roads = CoordinateBitmap::new(xzbbox);
        if let Some((x0, z0, x1, z1)) = paved {
            for x in x0..=x1 {
                for z in z0..=z1 {
                    roads.set(x, z);
                }
            }
        }
        let ed = crate::element_processing::building_test_support::test_editor(xzbbox);
        let masks = Masks {
            footprints: &walls,
            carriageway: &empty,
            rail: &empty,
            roads: &roads,
        };
        ChristmasPlan::build(elements, &ed, masks, 1.0, own)
    }

    type Placed = (usize, Piece, (i32, i32, i32, i32));
    /// A run: the rect it builds, and what it owns.
    type Run = ((i32, i32, i32, i32), Own);

    /// Plans each run over what it builds, as One World does; each keeps to its own room.
    fn plan_runs(
        elements: &[ProcessedElement],
        runs: &[Run],
        paved: Option<(i32, i32, i32, i32)>,
    ) -> Vec<Placed> {
        let mut all: Vec<Placed> = Vec::new();
        for (i, &((x0, z0, x1, z1), own)) in runs.iter().enumerate() {
            let built =
                crate::coordinate_system::cartesian::XZBBox::rect_from_min_max(x0, z0, x1, z1)
                    .unwrap();
            let plan = plan_paved(&built, elements, Some(own), paved);
            let room = own.room();
            for (p, _) in plan.pieces {
                let e = p.extent();
                assert!(
                    e.0 >= room.0 && e.1 >= room.1 && e.2 <= room.2 && e.3 <= room.3,
                    "{p:?} leaves the room of run {i}"
                );
                all.push((i, p, e));
            }
        }
        // Nothing from one run stands in another's.
        for (i, _, a) in &all {
            for (j, _, b) in &all {
                if i != j {
                    assert!(
                        a.2 < b.0 || b.2 < a.0 || a.3 < b.1 || b.3 < a.1,
                        "{a:?} {b:?}"
                    );
                }
            }
        }
        all
    }

    fn count(all: &[Placed], what: impl Fn(&Piece) -> bool) -> usize {
        all.iter().filter(|(_, p, _)| what(p)).count()
    }

    fn centre(p: &Piece) -> bool {
        matches!(p, Piece::Tree { .. } | Piece::Pyramid { big: true, .. })
    }

    fn stall(p: &Piece) -> bool {
        matches!(p, Piece::Stall { .. })
    }

    /// Two pieces of a job split at `seam`, each building a halo past its own rect.
    fn job_pieces(seam: i32) -> [Run; 2] {
        let piece = |x0: i32, x1: i32| {
            let built = ((x0 - 32).max(0), 0, (x1 + 32).min(130), 100);
            (built, Own::piece((x0, 0, x1, 100)))
        };
        [piece(0, seam), piece(seam + 1, 130)]
    }

    #[test]
    fn a_hollow_or_thin_square_by_a_town_hall_plans_no_tree_and_no_panic() {
        use crate::element_processing::building_test_support::rect_way;
        let xzbbox =
            crate::coordinate_system::cartesian::XZBBox::rect_from_min_max(0, 0, 120, 100).unwrap();
        let ring = |id| rect_way(id, 10, 10, 90, 70, &[]).nodes;
        let member = |id, role| ProcessedMember {
            role,
            way: std::sync::Arc::new(ProcessedWay {
                id,
                nodes: ring(id),
                tags: HashMap::new(),
            }),
        };
        let elements = vec![
            // Its inner ring covers the outer: no cell is left.
            ProcessedElement::Relation(ProcessedRelation {
                id: 1,
                tags: tags(&[("type", "multipolygon"), ("place", "square")]),
                members: vec![
                    member(2, ProcessedMemberRole::Outer),
                    member(3, ProcessedMemberRole::Inner),
                ],
            }),
            ProcessedElement::Way(rect_way(
                4,
                95,
                10,
                115,
                60,
                &[("building", "yes"), ("amenity", "townhall")],
            )),
        ];
        let plan = plan_over(&xzbbox, &elements, None);
        assert!(plan.is_empty());
    }

    #[test]
    fn a_mapped_tree_stays_unless_a_christmas_tree_takes_its_place() {
        use crate::element_processing::building_test_support::rect_way;
        let xzbbox =
            crate::coordinate_system::cartesian::XZBBox::rect_from_min_max(0, 0, 120, 100).unwrap();
        let tree = |id, x, z| {
            ProcessedElement::Node(ProcessedNode {
                id,
                tags: tags(&[("xmas:feature", "tree"), ("natural", "tree")]).into(),
                x,
                z,
            })
        };
        let mut elements = vec![
            // In a yard too narrow for it between two houses, and out on open ground.
            ProcessedElement::Way(rect_way(1, 10, 10, 32, 30, &[("building", "yes")])),
            ProcessedElement::Way(rect_way(4, 34, 10, 60, 30, &[("building", "yes")])),
            tree(2, 33, 20),
            tree(3, 80, 70),
        ];
        let plan = plan_over(&xzbbox, &elements, None);
        plan.mark_replaced(&mut elements);
        assert!(!elements[2].tags().contains_key(super::super::REPLACED_TAG));
        assert!(elements[3].tags().contains_key(super::super::REPLACED_TAG));
    }

    #[test]
    fn far_apart_points_do_not_overflow() {
        assert!(!within((-60_000, 0), (60_000, 0), 10));
        assert!(within((40_000, 40_000), (40_003, 40_004), 5));
        let e = ProcessedElement::Node(ProcessedNode {
            id: 1,
            tags: tags(&[("xmas:feature", "tree")]).into(),
            x: 60_000,
            z: 0,
        });
        let map = Mapped::collect(std::slice::from_ref(&e));
        assert!(!map.near(Feature::Tree, (-60_000, 0), 150));
    }

    #[test]
    fn a_lit_house_cone_keeps_off_the_house() {
        use crate::element_processing::building_test_support::rect_way;
        let xzbbox =
            crate::coordinate_system::cartesian::XZBBox::rect_from_min_max(0, 0, 60, 60).unwrap();
        let elements = vec![
            ProcessedElement::Way(rect_way(1, 10, 10, 30, 30, &[("building", "house")])),
            ProcessedElement::Node(ProcessedNode {
                id: 2,
                tags: tags(&[("xmas:feature", "lighting")]).into(),
                x: 33,
                z: 20,
            }),
        ];
        let walls = footprints(&xzbbox, &elements);
        let plan = plan_over(&xzbbox, &elements, None);
        for (p, _) in &plan.pieces {
            let (a, b, c, d) = p.extent();
            for x in a..=c {
                for z in b..=d {
                    let Piece::Small { at, .. } = p else { continue };
                    if within((x, z), *at, Small::Cone.reach()) {
                        assert!(!walls.contains(x, z), "{p:?} in the house at {x},{z}");
                    }
                }
            }
        }
    }

    #[test]
    fn two_pieces_of_a_job_never_cut_a_hut_or_double_the_tree() {
        let (_, mut elements) = square_market();
        // A crib mapped right at the seam, and the market point on one side of it.
        elements.push(ProcessedElement::Node(ProcessedNode {
            id: 20,
            tags: tags(&[("xmas:feature", "crib")]).into(),
            x: 60,
            z: 90,
        }));
        let all = plan_runs(&elements, &job_pieces(59), None);
        assert_eq!(count(&all, centre), 1, "one centre tree");
        assert_eq!(
            count(&all, |p| matches!(p, Piece::Crib { .. })),
            1,
            "one crib"
        );
        assert!(count(&all, stall) >= 10);
    }

    #[test]
    fn the_tree_goes_to_the_piece_with_room_for_it() {
        let (_, mut elements) = square_market();
        // The point is in a strip too narrow for the tree; the rest of the square is not.
        elements.retain(|e| e.id() != 10);
        elements.push(ProcessedElement::Node(ProcessedNode {
            id: 10,
            tags: tags(&[("xmas:feature", "market")]).into(),
            x: 92,
            z: 45,
        }));
        let all = plan_runs(&elements, &job_pieces(85), None);
        assert_eq!(count(&all, centre), 1, "one centre tree");
    }

    #[test]
    fn a_market_point_at_a_live_tile_seam_lays_out_on_both_sides() {
        // Live tiles build no halo, and the point stands on the seam.
        let elements = vec![ProcessedElement::Node(ProcessedNode {
            id: 10,
            tags: tags(&[("xmas:feature", "market")]).into(),
            x: 60,
            z: 50,
        })];
        let tiles = [
            ((0, 0, 59, 100), Own::piece((0, 0, 59, 100))),
            ((60, 0, 130, 100), Own::piece((60, 0, 130, 100))),
        ];
        let all = plan_runs(&elements, &tiles, Some((20, 20, 110, 80)));
        assert_eq!(count(&all, centre), 1, "one centre tree");
        for side in 0..2 {
            assert!(
                all.iter().any(|(i, p, _)| *i == side && stall(p)),
                "no huts on side {side}"
            );
        }
    }

    #[test]
    fn overlapping_areas_keep_off_their_edges_and_share_one_tree() {
        let (_, elements) = square_market();
        // Separate One World areas, the second building the first's edge chunk again.
        let areas = [
            ((0, 0, 79, 100), Own::area((0, 0, 79, 100))),
            ((64, 0, 130, 100), Own::area((64, 0, 130, 100))),
        ];
        let all = plan_runs(&elements, &areas, None);
        assert_eq!(count(&all, centre), 1, "one centre tree");
        for side in 0..2 {
            assert!(
                all.iter().any(|(i, p, _)| *i == side && stall(p)),
                "no huts on side {side}"
            );
        }
    }

    #[test]
    fn mapped_heights_become_blocks() {
        assert_eq!(height_blocks(&tags(&[("height", "20 m")]), 15.0, 1.0), 20);
        assert_eq!(height_blocks(&tags(&[]), 15.0, 1.0), 15);
        assert_eq!(height_blocks(&tags(&[("height", "3")]), 15.0, 1.0), 6);
        assert_eq!(height_blocks(&tags(&[("height", "90")]), 15.0, 1.0), 40);
    }
}
