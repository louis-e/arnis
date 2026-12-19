//! Bridge towers, piers and anchorages mapped as buildings: solid structure rather
//! than rooms. A support stands up to the deck it carries, and a road on that deck, or
//! at grade through the support, keeps its way and its headroom.

use crate::block_definitions::*;
use crate::colors::color_text_to_rgb_tuple;
use crate::element_processing::bridges::{BridgeSurfaceMap, RAIL_HEADROOM, ROAD_HEADROOM};
use crate::floodfill_cache::CoordinateBitmap;
use crate::world_editor::WorldEditor;
use fnv::FnvHashMap;
use std::collections::{HashMap, VecDeque};

/// How far past its outline a support looks for the deck it carries.
const DECK_REACH: i32 = 6;
/// A road at grade this close to a deck climbs onto it rather than passing under it.
const APPROACH_GAP: i32 = 2;
/// A support rising this far over the headroom of the road through it is a tower, its
/// legs either side of the road tied by struts.
const TOWER_RISE: i32 = 16;
/// The lowest strut stays this far over that headroom.
const STRUT_FLOOR: i32 = 8;
/// Struts stand about this far apart.
const STRUT_PITCH: i32 = 28;
const STRUT_DEPTH: i32 = 2;
const TOP_STRUT_DEPTH: i32 = 3;
/// Rows of concrete cast in one lift; a joint marks each.
const CONCRETE_LIFT: i32 = 5;
/// A tower outline this much longer than wide, squared, has ends for legs.
const LEG_ELONGATION: f64 = 2.25;
/// A leg at least this thick (blocks) already stands clear of the deck.
const MIN_LEG: f64 = 2.0;
/// Thinnest and thickest leg (blocks) moved out past a deck.
const MIN_LEG_THICKNESS: f64 = 3.0;
const MAX_LEG_THICKNESS: f64 = 6.0;
/// Furthest a leg moves out to clear a deck drawn over it.
const MAX_LEG_SHIFT: i32 = 16;
/// How far past a turned box a cell centre may lie and still be in it.
const RASTER_SLACK: f64 = 0.6;

const NEIGHBOURS: [(i32, i32); 4] = [(1, 0), (-1, 0), (0, 1), (0, -1)];

/// Bridge towers, piers and anchorages, which are structure rather than rooms.
pub(crate) fn is_bridge_support(tags: &HashMap<String, String>) -> bool {
    tags.contains_key("bridge:support")
        || (tags.get("man_made").map(String::as_str) == Some("tower")
            && tags.get("tower:type").map(String::as_str) == Some("bridge"))
}

/// The one block a support is painted, else built of, which cables and girders hung
/// from it take too. Paint goes first because a steel tower is the colour it was painted.
pub(crate) fn bridge_support_block(tags: &HashMap<String, String>) -> Block {
    if let Some(rgb) = tags
        .get("building:colour")
        .or_else(|| tags.get("colour"))
        .and_then(|c| color_text_to_rgb_tuple(c))
    {
        return crate::block_palette::paint_block_for_color(rgb);
    }
    let material = tags
        .get("building:material")
        .or_else(|| tags.get("material"))
        .map(|m| m.to_ascii_lowercase());
    match material.as_deref() {
        Some("steel" | "metal" | "iron") => IRON_BLOCK,
        Some("stone" | "granite" | "masonry") => STONE_BRICKS,
        Some("brick") => BRICK,
        _ => SMOOTH_STONE,
    }
}

/// What a support is built of.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Skin {
    /// One block throughout: its paint or its mapped material.
    Solid(Block),
    /// Cast concrete, like the deck's own piers: lifts of concrete under a cap.
    Concrete,
}

impl Skin {
    fn of(tags: &HashMap<String, String>) -> Self {
        let painted = tags
            .get("building:colour")
            .or_else(|| tags.get("colour"))
            .is_some_and(|c| color_text_to_rgb_tuple(c).is_some());
        let cast = tags
            .get("building:material")
            .or_else(|| tags.get("material"))
            .is_none_or(|m| {
                matches!(
                    m.to_ascii_lowercase().as_str(),
                    "concrete" | "reinforced_concrete"
                )
            });
        if cast && !painted {
            Skin::Concrete
        } else {
            Skin::Solid(bridge_support_block(tags))
        }
    }

    /// What the support is made of below the surface, where water is filled in.
    fn body(self) -> Block {
        match self {
            Skin::Solid(block) => block,
            Skin::Concrete => LIGHT_GRAY_CONCRETE,
        }
    }

    /// The block at `y` in a span of a column topping out at `top`.
    fn block(self, y: i32, top: i32) -> Block {
        match self {
            Skin::Solid(block) => block,
            Skin::Concrete if y == top => SMOOTH_STONE,
            Skin::Concrete if y.rem_euclid(CONCRETE_LIFT) == 0 => POLISHED_ANDESITE,
            Skin::Concrete => LIGHT_GRAY_CONCRETE,
        }
    }
}

/// How tall a support is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Top {
    /// Its top block, from a mapped height or storey count.
    Mapped(i32),
    /// Nothing mapped: up to the deck it carries, or to this guess where it carries none.
    Unmapped(i32),
}

/// One column of a support: where it stands, and the spans of blocks it fills, each
/// lowest to highest block, lowest first.
pub(crate) type Column = ((i32, i32), Vec<(i32, i32)>);

/// What crosses one column of a support.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Crossing {
    /// A deck with a way on it: its lowest surface and the top of the headroom over its
    /// highest.
    pub deck: Option<(i32, i32)>,
    /// The curb round a deck, or the fill decked over between two, which carry no way
    /// and may hold a pylon: its surface.
    pub edge: Option<i32>,
    /// The surface of a road or track at grade.
    pub grade: Option<i32>,
}

impl Crossing {
    /// The blocks kept clear, lowest to highest.
    fn clear(&self) -> Option<(i32, i32)> {
        let grade = self.grade.map(|g| (g, g + ROAD_HEADROOM));
        match (self.deck, grade) {
            (Some(d), Some(g)) => Some((d.0.min(g.0), d.1.max(g.1))),
            (d, g) => d.or(g),
        }
    }

    /// The deck a support holds up here, at its lowest surface. A road at grade is
    /// passed, not held up.
    fn carried(&self) -> Option<i32> {
        self.deck.map(|d| d.0).or(self.edge)
    }
}

/// Lays out a support over `cells`: per column, the spans of blocks it fills, lowest
/// first. A column starts at `bottom` and tops out at the support's top, but leaves
/// whatever crosses it clear. Over a deck only a tower's struts close the gap, and a
/// `floating` part, mapped from a min_height, keeps all of itself above the headroom.
/// A tower may add columns, to carry a leg out past the deck. `deck_near` gives the
/// deck running past an outline cell, if one does nearby.
pub(crate) fn plan(
    cells: &[(i32, i32)],
    top: Top,
    floating: bool,
    bottom: impl Fn(i32, i32) -> i32,
    crossing: impl Fn(i32, i32) -> Crossing,
    deck_near: impl Fn(i32, i32) -> Option<i32>,
) -> Vec<Column> {
    let mut cells = cells.to_vec();
    let mut crossings: Vec<Crossing> = cells.iter().map(|&(x, z)| crossing(x, z)).collect();
    // A mapped height stands; without one a support ends under what it carries.
    let mut tops: Vec<i32> = match top {
        Top::Mapped(t) => vec![t; cells.len()],
        Top::Unmapped(guess) => match carried_levels(&cells, &crossings, deck_near) {
            Some(levels) => levels.iter().map(|&l| l - 1).collect(),
            None => vec![guess; cells.len()],
        },
    };

    // A tower standing over the road straddles it, its legs tied above the headroom.
    let clear_top = crossings
        .iter()
        .filter(|c| c.deck.is_some())
        .filter_map(Crossing::clear)
        .map(|c| c.1)
        .max();
    let tower = match (top, clear_top) {
        (Top::Mapped(t), Some(c)) if !floating && t >= c + TOWER_RISE => Some((t, c)),
        _ => None,
    };
    // Judged on the outline as mapped, before any leg moves out.
    let across = tower.is_some() && runs_across(&cells, &crossings);
    if let Some((t, _)) = tower {
        for (x, z) in straddle(&cells, &crossings, &crossing) {
            crossings.push(crossing(x, z));
            cells.push((x, z));
            tops.push(t);
        }
    }
    // Struts span the road between two legs, across the tower's narrow side; a road
    // running down a support's length, or past one leg alone, stays open to the sky.
    let struts = match tower {
        Some((t, c)) if across && legs_apart(&cells, &crossings) => strut_rows(t, c),
        _ => Vec::new(),
    };

    cells
        .iter()
        .zip(&crossings)
        .zip(&tops)
        .map(|((&(x, z), crossing), &top)| {
            let low = bottom(x, z);
            let mut spans = Vec::new();
            let mut push = |a: i32, b: i32| {
                let a = a.max(low);
                if a <= b {
                    spans.push((a, b));
                }
            };
            match crossing.clear() {
                None => push(low, top),
                Some((lo, hi)) => {
                    push(low, top.min(lo - 1));
                    if top > hi {
                        if floating || crossing.deck.is_none() {
                            push(hi + 1, top);
                        } else {
                            for &(a, b) in &struts {
                                push(a.max(hi + 1), b.min(top));
                            }
                        }
                    }
                }
            }
            ((x, z), spans)
        })
        .collect()
}

/// The long (u) and narrow (v) axes of an outline clearly longer than it is wide,
/// through its centre.
struct Axes {
    mx: f64,
    mz: f64,
    a: (f64, f64),
    b: (f64, f64),
}

/// How far an outline, and the ways crossing it, reach along each axis.
struct Extent {
    u: (f64, f64),
    v: (f64, f64),
    road_u: (f64, f64),
    road_v: (f64, f64),
}

impl Axes {
    fn of(cells: &[(i32, i32)]) -> Option<Self> {
        if cells.len() < 4 {
            return None;
        }
        let n = cells.len() as f64;
        let mx = cells.iter().map(|c| c.0 as f64).sum::<f64>() / n;
        let mz = cells.iter().map(|c| c.1 as f64).sum::<f64>() / n;
        let (mut sxx, mut szz, mut sxz) = (0.0, 0.0, 0.0);
        for &(x, z) in cells {
            let (dx, dz) = (x as f64 - mx, z as f64 - mz);
            sxx += dx * dx;
            szz += dz * dz;
            sxz += dx * dz;
        }
        let half = (sxx + szz) / 2.0;
        let disc = (half * half - (sxx * szz - sxz * sxz)).max(0.0).sqrt();
        if half + disc < LEG_ELONGATION * (half - disc) {
            return None;
        }
        let angle = 0.5 * (2.0 * sxz).atan2(sxx - szz);
        Some(Self {
            mx,
            mz,
            a: (angle.cos(), angle.sin()),
            b: (-angle.sin(), angle.cos()),
        })
    }

    fn uv(&self, x: f64, z: f64) -> (f64, f64) {
        let (dx, dz) = (x - self.mx, z - self.mz);
        (dx * self.a.0 + dz * self.a.1, dx * self.b.0 + dz * self.b.1)
    }

    /// None when no way crosses the outline.
    fn extent(&self, cells: &[(i32, i32)], crossings: &[Crossing]) -> Option<Extent> {
        let span = |road: bool| {
            cells
                .iter()
                .zip(crossings)
                .filter(|(_, c)| !road || c.deck.is_some())
                .map(|(&(x, z), _)| self.uv(x as f64, z as f64))
                .fold(
                    (
                        f64::INFINITY,
                        f64::NEG_INFINITY,
                        f64::INFINITY,
                        f64::NEG_INFINITY,
                    ),
                    |(u0, u1, v0, v1), (u, v)| (u0.min(u), u1.max(u), v0.min(v), v1.max(v)),
                )
        };
        let (u0, u1, v0, v1) = span(false);
        let (cu0, cu1, cv0, cv1) = span(true);
        (cu0 <= cu1).then_some(Extent {
            u: (u0, u1),
            v: (v0, v1),
            road_u: (cu0, cu1),
            road_v: (cv0, cv1),
        })
    }
}

impl Extent {
    /// Whether the ways cross the outline's narrow side, from one long edge to the other.
    fn runs_across(&self) -> bool {
        self.road_v.1 - self.road_v.0 >= self.v.1 - self.v.0 - 1.0
    }
}

/// Whether the ways over a support cross it the short way, as through a tower's portal.
fn runs_across(cells: &[(i32, i32)], crossings: &[Crossing]) -> bool {
    Axes::of(cells)
        .and_then(|axes| axes.extent(cells, crossings))
        .is_some_and(|e| e.runs_across())
}

/// Columns that carry a tower's leg out past a deck drawn over an end of its outline,
/// as where two carriageways stacked in reality are drawn side by side: the leg, and
/// what lies between it and the outline. None when both legs already stand clear of
/// the deck, or the outline does not run across it.
fn straddle(
    cells: &[(i32, i32)],
    crossings: &[Crossing],
    crossing: &impl Fn(i32, i32) -> Crossing,
) -> Vec<(i32, i32)> {
    let Some(axes) = Axes::of(cells) else {
        return Vec::new();
    };
    let Some(extent) = axes.extent(cells, crossings) else {
        return Vec::new();
    };
    let Extent {
        u: (u0, u1),
        v: (v0, v1),
        road_u: (cu0, cu1),
        ..
    } = extent;
    if !extent.runs_across() {
        return Vec::new();
    }
    let (mx, mz, a, b) = (axes.mx, axes.mz, axes.a, axes.b);
    let uv = |x: f64, z: f64| axes.uv(x, z);
    let own = [cu0 - u0, u1 - cu1];
    if own.iter().all(|&o| o >= MIN_LEG) {
        return Vec::new();
    }
    // As thick as the leg that stands clear, else a share of the tower's length; a leg
    // mapped longer runs on as the pier under it.
    let thickness = own
        .iter()
        .copied()
        .filter(|&o| o >= MIN_LEG)
        .fold(0.0, f64::max)
        .max(((u1 - u0 + 1.0) * 0.15).round())
        .clamp(MIN_LEG_THICKNESS, MAX_LEG_THICKNESS);
    // Cells whose centres lie within a (u, v) box, a little past it so a turned leg has no gaps.
    let in_box = |ulo: f64, uhi: f64| {
        let corners = [(ulo, v0), (ulo, v1), (uhi, v0), (uhi, v1)]
            .map(|(u, v)| (mx + u * a.0 + v * b.0, mz + u * a.1 + v * b.1));
        let (x0, x1, z0, z1) = corners.iter().fold(
            (
                f64::INFINITY,
                f64::NEG_INFINITY,
                f64::INFINITY,
                f64::NEG_INFINITY,
            ),
            |(x0, x1, z0, z1), &(x, z)| (x0.min(x), x1.max(x), z0.min(z), z1.max(z)),
        );
        let mut out = Vec::new();
        for x in (x0.floor() as i32 - 1)..=(x1.ceil() as i32 + 1) {
            for z in (z0.floor() as i32 - 1)..=(z1.ceil() as i32 + 1) {
                let (u, v) = uv(x as f64, z as f64);
                if u >= ulo - RASTER_SLACK
                    && u <= uhi + RASTER_SLACK
                    && v >= v0 - RASTER_SLACK
                    && v <= v1 + RASTER_SLACK
                {
                    out.push((x, z));
                }
            }
        }
        out
    };
    let have: fnv::FnvHashSet<(i32, i32)> = cells.iter().copied().collect();
    let mut added: fnv::FnvHashSet<(i32, i32)> = fnv::FnvHashSet::default();
    let mut out = Vec::new();
    for (side, own) in [(-1.0, own[0]), (1.0, own[1])] {
        if own >= MIN_LEG {
            continue;
        }
        let (edge, end) = if side < 0.0 { (cu0, u0) } else { (cu1, u1) };
        for k in 1..=MAX_LEG_SHIFT {
            let near = edge + side * k as f64;
            let far = near + side * (thickness - 1.0);
            let (lo, hi) = (near.min(far), near.max(far));
            if in_box(lo, hi)
                .iter()
                .any(|&(x, z)| crossing(x, z).deck.is_some())
            {
                continue;
            }
            let (lo, hi) = if side < 0.0 { (far, end) } else { (end, far) };
            for cell in in_box(lo, hi) {
                if !have.contains(&cell) && added.insert(cell) {
                    out.push(cell);
                }
            }
            break;
        }
    }
    out
}

/// Whether a support's columns clear of the deck stand in two pieces or more, the deck
/// between them.
fn legs_apart(cells: &[(i32, i32)], crossings: &[Crossing]) -> bool {
    let legs: fnv::FnvHashSet<(i32, i32)> = cells
        .iter()
        .zip(crossings)
        .filter(|(_, c)| c.deck.is_none())
        .map(|(&cell, _)| cell)
        .collect();
    let Some(&start) = legs.iter().min() else {
        return false;
    };
    let mut seen: fnv::FnvHashSet<(i32, i32)> = fnv::FnvHashSet::default();
    let mut stack = vec![start];
    seen.insert(start);
    while let Some((x, z)) = stack.pop() {
        for (dx, dz) in NEIGHBOURS {
            let next = (x + dx, z + dz);
            if legs.contains(&next) && seen.insert(next) {
                stack.push(next);
            }
        }
    }
    seen.len() < legs.len()
}

/// What each cell of a support holds up: what crosses it, else, in from the outline,
/// the nearest deck running past. None when the support carries nothing.
fn carried_levels(
    cells: &[(i32, i32)],
    crossings: &[Crossing],
    deck_near: impl Fn(i32, i32) -> Option<i32>,
) -> Option<Vec<i32>> {
    let index: FnvHashMap<(i32, i32), usize> =
        cells.iter().enumerate().map(|(i, &c)| (c, i)).collect();
    let mut levels: Vec<Option<i32>> = crossings.iter().map(Crossing::carried).collect();
    for (i, &(x, z)) in cells.iter().enumerate() {
        let outline = NEIGHBOURS
            .iter()
            .any(|(dx, dz)| !index.contains_key(&(x + dx, z + dz)));
        if levels[i].is_none() && outline {
            levels[i] = deck_near(x, z);
        }
    }
    // Spread inwards, each cell taking the level of the nearest one that has one.
    let mut queue: VecDeque<usize> = (0..cells.len()).filter(|&i| levels[i].is_some()).collect();
    if queue.is_empty() {
        return None;
    }
    while let Some(i) = queue.pop_front() {
        let (x, z) = cells[i];
        for (dx, dz) in NEIGHBOURS {
            if let Some(&j) = index.get(&(x + dx, z + dz)) {
                if levels[j].is_none() {
                    levels[j] = levels[i];
                    queue.push_back(j);
                }
            }
        }
    }
    // A piece the others do not touch holds up the lowest of them.
    let lowest = levels.iter().flatten().min().copied()?;
    Some(levels.into_iter().map(|l| l.unwrap_or(lowest)).collect())
}

/// Strut rows of a tower topping out at `top` over a road whose headroom ends at
/// `clear_top`, lowest first: one under the top, the rest evenly spaced down towards the road.
fn strut_rows(top: i32, clear_top: i32) -> Vec<(i32, i32)> {
    let mut rows = vec![(top - TOP_STRUT_DEPTH + 1, top)];
    let rise = top - (clear_top + STRUT_FLOOR);
    let bays = ((rise as f32 / STRUT_PITCH as f32).round() as i32).max(1);
    for k in 1..bays {
        let y = top - rise * k / bays;
        rows.push((y - STRUT_DEPTH + 1, y));
    }
    rows.sort_unstable();
    rows
}

/// What crosses column (x, z): the decks and curbs over it, and a road at grade, either
/// under a deck or through the support itself.
fn crossing_at(
    editor: &WorldEditor,
    decks: Option<&BridgeSurfaceMap>,
    road_mask: &CoordinateBitmap,
    x: i32,
    z: i32,
) -> Crossing {
    let mut deck: Option<(i32, i32)> = None;
    let mut add = |low: i32, high: i32, room: i32| {
        deck = Some(deck.map_or((low, high + room), |(l, h)| {
            (l.min(low), h.max(high + room))
        }));
    };
    let mut edge: Option<i32> = None;
    if let Some(decks) = decks {
        if let Some((low, high)) = decks.lane_span_at(x, z) {
            add(low, high, ROAD_HEADROOM);
        }
        if let Some(rail) = decks.rail_deck_at(x, z) {
            add(rail, rail, RAIL_HEADROOM);
        }
        edge = [decks.curb_at(x, z), decks.fill_at(x, z)]
            .into_iter()
            .flatten()
            .min();
    }
    let under_deck = deck.is_some() && decks.is_some_and(|d| d.over_grade_way(x, z));
    let through = deck.is_none()
        && edge.is_none()
        && road_mask.contains(x, z)
        && decks.is_none_or(|d| d.nearby_deck_y(x, z, APPROACH_GAP).is_none());
    Crossing {
        deck,
        edge,
        grade: (under_deck || through).then(|| editor.get_ground_level(x, z)),
    }
}

/// Draws a support over `cells` from `base_y` up, or, `grounded`, from the terrain and in
/// water on to the bed. `decks` and `road_mask` give what crosses it.
#[allow(clippy::too_many_arguments)]
pub(crate) fn generate(
    editor: &mut WorldEditor,
    tags: &HashMap<String, String>,
    cells: &[(i32, i32)],
    base_y: i32,
    top: Top,
    grounded: bool,
    decks: Option<&BridgeSurfaceMap>,
    road_mask: &CoordinateBitmap,
) {
    let bottom = |x: i32, z: i32| {
        if grounded {
            (editor.get_ground_level(x, z) + 1).min(base_y + 1)
        } else {
            base_y + 1
        }
    };
    let columns = plan(
        cells,
        top,
        !grounded,
        bottom,
        |x, z| crossing_at(editor, decks, road_mask, x, z),
        |x, z| decks.and_then(|d| d.nearest_deck_cell(x, z, DECK_REACH).map(|(_, y)| y)),
    );
    let bottoms: Vec<i32> = columns.iter().map(|&((x, z), _)| bottom(x, z)).collect();
    let skin = Skin::of(tags);
    for (((x, z), spans), low) in columns.into_iter().zip(bottoms) {
        for &(a, b) in &spans {
            for y in a..=b {
                editor.set_block_absolute(skin.block(y, b), x, y, z, None, None);
            }
        }
        if grounded && spans.first().is_some_and(|&(a, _)| a == low) {
            editor.register_support_column(x, z, skin.body());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(x0: i32, z0: i32, x1: i32, z1: i32) -> Vec<(i32, i32)> {
        (x0..=x1)
            .flat_map(|x| (z0..=z1).map(move |z| (x, z)))
            .collect()
    }

    fn top_of(spans: &[(i32, i32)]) -> Option<i32> {
        spans.last().map(|s| s.1)
    }

    /// A deck across x = `x0..=x1` at `y`, with the road's headroom over it.
    fn deck_across(x0: i32, x1: i32, y: i32) -> impl Fn(i32, i32) -> Crossing {
        move |x, _| Crossing {
            deck: (x0..=x1).contains(&x).then_some((y, y + ROAD_HEADROOM)),
            edge: None,
            grade: None,
        }
    }

    fn deck_strip(y: i32) -> impl Fn(i32, i32) -> Crossing {
        deck_across(0, 4, y)
    }

    fn no_deck_near(_: i32, _: i32) -> Option<i32> {
        None
    }

    #[test]
    fn an_unmapped_pier_stops_under_the_deck_it_carries() {
        let cells = rect(-3, 0, 7, 3);
        let cols = plan(
            &cells,
            Top::Unmapped(40),
            false,
            |_, _| 1,
            deck_strip(20),
            no_deck_near,
        );
        assert_eq!(cols.len(), cells.len());
        for ((x, _), spans) in &cols {
            assert_eq!(spans, &vec![(1, 19)], "column {x}");
        }
    }

    #[test]
    fn an_unmapped_pier_beside_a_deck_takes_its_level() {
        // Nothing crosses it; the deck runs past two blocks off its outline.
        let cells = rect(10, 0, 13, 3);
        let deck_near = |x: i32, _| (x == 10).then_some(25);
        let none = |_, _| Crossing::default();
        let cols = plan(&cells, Top::Unmapped(8), false, |_, _| 1, none, deck_near);
        assert!(cols.iter().all(|(_, s)| top_of(s) == Some(24)));
    }

    #[test]
    fn an_unmapped_support_with_no_deck_keeps_its_guess() {
        let cells = rect(0, 0, 3, 3);
        let none = |_, _| Crossing::default();
        let cols = plan(
            &cells,
            Top::Unmapped(8),
            false,
            |_, _| 1,
            none,
            no_deck_near,
        );
        assert!(cols.iter().all(|(_, s)| s == &vec![(1, 8)]));
    }

    #[test]
    fn a_road_at_grade_through_a_support_keeps_its_headroom_and_sets_no_height() {
        // A street on the ground at y 10 runs through a support no deck comes near.
        let cells = rect(-10, 0, 14, 5);
        let crossing = |x: i32, _| Crossing {
            grade: (0..=4).contains(&x).then_some(10),
            ..Crossing::default()
        };
        let cols = plan(
            &cells,
            Top::Unmapped(30),
            false,
            |_, _| 2,
            crossing,
            no_deck_near,
        );
        for ((x, _), spans) in &cols {
            let want = if (0..=4).contains(x) {
                vec![(2, 9), (11 + ROAD_HEADROOM, 30)]
            } else {
                vec![(2, 30)]
            };
            assert_eq!(spans, &want, "column {x}");
        }
    }

    #[test]
    fn an_anchorage_under_a_ramp_never_rises_over_it() {
        // The ramp onto the bridge climbs from 8 to 12 across a wide block.
        let cells = rect(-10, 0, 14, 20);
        let crossing = |x: i32, z: i32| Crossing {
            deck: (0..=4)
                .contains(&x)
                .then(|| (8 + z / 5, 8 + z / 5 + ROAD_HEADROOM)),
            ..Crossing::default()
        };
        let cols = plan(
            &cells,
            Top::Unmapped(30),
            false,
            |_, _| 2,
            crossing,
            no_deck_near,
        );
        for ((x, z), spans) in &cols {
            assert!(
                top_of(spans).is_none_or(|t| t < 8 + z / 5),
                "column {x},{z}: {spans:?}"
            );
        }
    }

    #[test]
    fn a_mapped_anchorage_leaves_the_deck_open_to_the_sky() {
        let cells = rect(-6, 0, 10, 8);
        let cols = plan(
            &cells,
            Top::Mapped(32),
            false,
            |_, _| 1,
            deck_strip(20),
            no_deck_near,
        );
        for ((x, _), spans) in &cols {
            if (0..=4).contains(x) {
                assert_eq!(spans, &vec![(1, 19)], "road column {x}");
            } else {
                assert_eq!(spans, &vec![(1, 32)], "side column {x}");
            }
        }
    }

    #[test]
    fn a_mapped_pier_keeps_its_height_beside_the_road() {
        let cells = rect(-2, 0, 6, 2);
        let cols = plan(
            &cells,
            Top::Mapped(22),
            false,
            |_, _| 1,
            deck_strip(20),
            no_deck_near,
        );
        for ((x, _), spans) in &cols {
            let want = if (0..=4).contains(x) {
                (1, 19)
            } else {
                (1, 22)
            };
            assert_eq!(spans, &vec![want], "column {x}");
        }
    }

    #[test]
    fn a_tower_over_the_road_ties_its_legs_with_struts() {
        let cells = rect(-5, 0, 9, 3);
        let cols = plan(
            &cells,
            Top::Mapped(120),
            false,
            |_, _| 1,
            deck_strip(20),
            no_deck_near,
        );
        assert_eq!(cols.len(), cells.len(), "both legs already stand clear");
        let clear_top = 20 + ROAD_HEADROOM;
        for ((x, _), spans) in &cols {
            if (0..=4).contains(x) {
                assert_eq!(spans[0], (1, 19), "road column {x}");
                let above = &spans[1..];
                assert!(above.len() >= 2, "struts over the road at {x}: {spans:?}");
                assert_eq!(above.last(), Some(&(118, 120)));
                assert!(above.iter().all(|&(a, _)| a > clear_top + STRUT_FLOOR - 1));
            } else {
                assert_eq!(spans, &vec![(1, 120)], "leg column {x}");
            }
        }
    }

    #[test]
    fn a_tower_under_a_wider_deck_moves_its_legs_out_past_it() {
        // Mapped 20 long across a deck drawn 26 wide, with one end just clear of it.
        let cells = rect(0, 0, 19, 3);
        let deck = deck_across(-8, 17, 30);
        let cols = plan(
            &cells,
            Top::Mapped(150),
            false,
            |_, _| 1,
            &deck,
            no_deck_near,
        );
        let legs: Vec<i32> = cols
            .iter()
            .filter(|(_, s)| s == &vec![(1, 150)])
            .map(|((x, _), _)| *x)
            .collect();
        assert!(
            legs.iter().any(|&x| x < -8),
            "a leg past the far edge: {legs:?}"
        );
        assert!(
            legs.iter().any(|&x| x > 17),
            "a leg past the near edge: {legs:?}"
        );
        // Nothing stands in the road's headroom, and struts tie the legs over it.
        for ((x, z), spans) in &cols {
            if deck(*x, *z).deck.is_some() {
                assert!(
                    spans.iter().all(|&(a, b)| b < 30 || a > 36),
                    "{x},{z}: {spans:?}"
                );
                assert_eq!(spans.last().map(|s| s.1), Some(150), "{x},{z}: {spans:?}");
            }
        }
    }

    #[test]
    fn a_tower_left_with_one_leg_holds_no_struts_over_the_road() {
        // The deck runs on past the outline's far end, out of a leg's reach.
        let cells = rect(0, 0, 19, 3);
        let deck = deck_across(-60, 14, 30);
        let cols = plan(
            &cells,
            Top::Mapped(150),
            false,
            |_, _| 1,
            &deck,
            no_deck_near,
        );
        for ((x, z), spans) in &cols {
            if deck(*x, *z).deck.is_some() {
                assert_eq!(spans, &vec![(1, 29)], "{x},{z}");
            } else {
                assert_eq!(spans, &vec![(1, 150)], "{x},{z}");
            }
        }
    }

    #[test]
    fn a_support_the_deck_runs_along_grows_no_legs() {
        // The deck runs down the long axis, as through an anchorage between two spans.
        let cells = rect(0, 0, 40, 12);
        let deck = |_, z: i32| Crossing {
            deck: (4..=8).contains(&z).then_some((10, 10 + ROAD_HEADROOM)),
            edge: None,
            grade: None,
        };
        let cols = plan(&cells, Top::Mapped(60), false, |_, _| 1, deck, no_deck_near);
        assert_eq!(cols.len(), cells.len());
        // Nor a lid of struts down the road's length.
        for ((x, z), spans) in &cols {
            let want = if (4..=8).contains(z) { (1, 9) } else { (1, 60) };
            assert_eq!(spans, &vec![want], "column {x},{z}");
        }
    }

    #[test]
    fn a_pylon_on_the_curb_or_between_carriageways_keeps_its_height() {
        // A mast standing on the fill between two decks and their curbs, at 20.
        let cells = rect(0, 0, 3, 3);
        let edge = |_, _| Crossing {
            edge: Some(20),
            ..Crossing::default()
        };
        let cols = plan(
            &cells,
            Top::Mapped(120),
            false,
            |_, _| 1,
            edge,
            no_deck_near,
        );
        assert!(cols.iter().all(|(_, s)| s == &vec![(1, 120)]));
        // Unmapped, it ends under them.
        let cols = plan(
            &cells,
            Top::Unmapped(40),
            false,
            |_, _| 1,
            edge,
            no_deck_near,
        );
        assert!(cols.iter().all(|(_, s)| s == &vec![(1, 19)]));
    }

    #[test]
    fn a_floating_part_keeps_what_clears_the_headroom() {
        // A strut mapped from 40 to 44 over the road stays whole.
        let cells = rect(0, 0, 4, 1);
        let cols = plan(
            &cells,
            Top::Mapped(44),
            true,
            |_, _| 40,
            deck_strip(20),
            no_deck_near,
        );
        assert!(cols.iter().all(|(_, s)| s == &vec![(40, 44)]));
        // One mapped through the deck loses the road's share.
        let cols = plan(
            &cells,
            Top::Mapped(30),
            true,
            |_, _| 15,
            deck_strip(20),
            no_deck_near,
        );
        assert!(cols.iter().all(|(_, s)| s == &vec![(15, 19), (27, 30)]));
    }

    #[test]
    fn a_road_at_grade_under_a_deck_keeps_its_headroom_through_a_pier() {
        let cells = rect(0, 0, 4, 1);
        let crossing = |x: i32, _| Crossing {
            deck: Some((30, 30 + ROAD_HEADROOM)),
            edge: None,
            grade: (x == 2).then_some(5),
        };
        let cols = plan(
            &cells,
            Top::Unmapped(12),
            false,
            |_, _| 3,
            crossing,
            no_deck_near,
        );
        for ((x, _), spans) in &cols {
            if *x == 2 {
                assert_eq!(spans, &vec![(3, 4)]);
            } else {
                assert_eq!(spans, &vec![(3, 29)]);
            }
        }
    }

    #[test]
    fn struts_spread_evenly_and_stay_off_the_road() {
        assert_eq!(strut_rows(60, 40), vec![(58, 60)]);
        let rows = strut_rows(140, 30);
        assert_eq!(rows.last(), Some(&(138, 140)));
        assert_eq!(rows.len(), 4);
        let gaps: Vec<i32> = rows.windows(2).map(|w| w[1].1 - w[0].1).collect();
        assert!(gaps.iter().all(|&g| (g - gaps[0]).abs() <= 1), "{gaps:?}");
        assert!(rows.iter().all(|&(a, _)| a > 30 + STRUT_FLOOR - 1));
    }

    #[test]
    fn concrete_is_cast_in_lifts_and_paint_or_material_is_kept() {
        let tags = |pairs: &[(&str, &str)]| -> HashMap<String, String> {
            pairs
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect()
        };
        let concrete = Skin::of(&tags(&[("bridge:support", "pier")]));
        assert_eq!(concrete, Skin::Concrete);
        assert_eq!(
            Skin::of(&tags(&[
                ("bridge:support", "pier"),
                ("material", "concrete")
            ])),
            Skin::Concrete
        );
        assert_eq!(concrete.block(12, 20), LIGHT_GRAY_CONCRETE);
        assert_eq!(concrete.block(10, 20), POLISHED_ANDESITE);
        assert_eq!(concrete.block(20, 20), SMOOTH_STONE);
        let steel = Skin::of(&tags(&[("bridge:support", "pier"), ("material", "steel")]));
        assert_eq!(steel, Skin::Solid(IRON_BLOCK));
        let painted = Skin::of(&tags(&[
            ("bridge:support", "pier"),
            ("building:colour", "#bf4e3b"),
        ]));
        assert!(matches!(painted, Skin::Solid(b) if b != LIGHT_GRAY_CONCRETE));
    }

    #[test]
    fn supports_are_told_by_their_tags() {
        let tags = |pairs: &[(&str, &str)]| -> HashMap<String, String> {
            pairs
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect()
        };
        assert!(is_bridge_support(&tags(&[
            ("building", "yes"),
            ("bridge:support", "pier")
        ])));
        assert!(is_bridge_support(&tags(&[
            ("man_made", "tower"),
            ("tower:type", "bridge")
        ])));
        assert!(!is_bridge_support(&tags(&[
            ("man_made", "tower"),
            ("tower:type", "communication")
        ])));
    }
}
