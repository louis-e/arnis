//! Piers, breakwaters, groynes and mooring dolphins.

use crate::args::Args;
use crate::block_definitions::*;
use crate::bresenham::bresenham_line;
use crate::element_processing::connected_blocks::try_place_connected;
use crate::floodfill::flood_fill_area;
use crate::floodfill_cache::{hole_groups, node_xz, FloodFillCache, FloodFillResult};
use crate::mapillary::geometry::parse_length_m;
use crate::osm_parser::{ProcessedElement, ProcessedMemberRole, ProcessedNode, ProcessedWay};
use crate::world_editor::{min_y, WorldEditor};
use itertools::Itertools;
use std::collections::{hash_map::Entry, HashMap, HashSet};
use std::time::Duration;

/// Pier width in metres when the way has no `width` tag.
const PIER_WIDTH_M: f64 = 3.0;
/// Most a fixed pier deck rises above the lowest ground or water under it.
const PIER_MAX_RISE: i32 = 3;
/// Deck rows above the water from which a pier gets a railing.
const PIER_RAILING_RISE: i32 = 3;
/// Metres between the piles along a pier's edge.
const PILE_SPACING_M: f64 = 4.0;
/// How far around a line pier's end to look for the land it starts from.
const PIER_LAND_END_REACH: i32 = 3;
/// Internal marker for a node shared by separate fixed pier ways.
const PIER_JOIN: &str = "arnis:pier_join";
/// Every this many edge piles of a lit pier carries a lantern.
const LANTERN_EVERY: usize = 3;
/// Jetties up to this wide get mooring posts standing above the deck.
const MOORING_POST_MAX_WIDTH: f64 = 4.0;
const BREAKWATER_WIDTH_M: f64 = 5.0;
const GROYNE_WIDTH_M: f64 = 3.0;
/// Tallest a breakwater may stand above the water, whatever its `height` tag says.
const BREAKWATER_MAX_HEIGHT: i32 = 6;

const SIDES: [(i32, i32); 4] = [(1, 0), (0, 1), (-1, 0), (0, -1)];
const CORNERS: [(i32, i32); 4] = [(1, 1), (-1, 1), (-1, -1), (1, -1)];

/// One column of a structure's footprint.
#[derive(Clone, Copy)]
struct FootCell {
    x: i32,
    z: i32,
    /// On the outer ring of the footprint.
    edge: bool,
}

fn tag<'a>(tags: &'a HashMap<String, String>, key: &str) -> Option<&'a str> {
    tags.get(key).map(String::as_str)
}

fn width_blocks(tags: &HashMap<String, String>, default_m: f64, scale: f64) -> f64 {
    let metres = tag(tags, "width")
        .and_then(parse_length_m)
        .filter(|w| *w > 0.0 && *w < 200.0)
        .unwrap_or(default_m);
    (metres * scale).max(1.0)
}

/// Closed ways are areas unless tagged `area=no`.
fn is_area(way: &ProcessedWay) -> bool {
    let closed = way.nodes.len() > 3
        && way.nodes.first().map(|n| (n.x, n.z)) == way.nodes.last().map(|n| (n.x, n.z));
    closed && tag(&way.tags, "area") != Some("no")
}

/// Cells within half the width of a line.
fn line_footprint(way: &ProcessedWay, width: f64) -> Vec<FootCell> {
    let half = width / 2.0;
    let reach = half.ceil() as i32 + 1;
    let mut nearest: HashMap<(i32, i32), f64> = HashMap::new();
    for pair in way.nodes.windows(2) {
        let (ax, az) = (pair[0].x as f64, pair[0].z as f64);
        let (bx, bz) = (pair[1].x as f64, pair[1].z as f64);
        let (dx, dz) = (bx - ax, bz - az);
        let len2 = (dx * dx + dz * dz).max(1e-9);
        // Walk the long axis and scan only the band across it the width can reach,
        // so a long diagonal costs its length times its width, not its bounding box.
        let x_major = dx.abs() >= dz.abs();
        let (major_a, minor_a, d_major, d_minor) = if x_major {
            (ax, az, dx, dz)
        } else {
            (az, ax, dz, dx)
        };
        let major_b = major_a + d_major;
        let slope = if d_major.abs() > 1e-9 {
            d_minor / d_major
        } else {
            0.0
        };
        let band = (half * (1.0 + slope.abs())).ceil() as i32 + 1;
        let (m0, m1) = (
            major_a.min(major_b) as i32 - reach,
            major_a.max(major_b) as i32 + reach,
        );
        for m in m0..=m1 {
            let along = if d_major.abs() > 1e-9 {
                ((m as f64 - major_a) / d_major).clamp(0.0, 1.0)
            } else {
                0.0
            };
            let centre = (minor_a + along * d_minor).round() as i32;
            for n in (centre - band)..=(centre + band) {
                let (x, z) = if x_major { (m, n) } else { (n, m) };
                let t = (((x as f64 - ax) * dx + (z as f64 - az) * dz) / len2).clamp(0.0, 1.0);
                let d =
                    ((x as f64 - ax - t * dx).powi(2) + (z as f64 - az - t * dz).powi(2)).sqrt();
                if d <= half {
                    let e = nearest.entry((x, z)).or_insert(d);
                    *e = e.min(d);
                }
            }
        }
    }
    let pier = tag(&way.tags, "man_made") == Some("pier");
    // At small scales even the walking line can shrink to corner-touching planks.
    // Add just the missing joins, choosing the same side if the way is reversed.
    if pier && width < 2.0 {
        for ((ax, az), (bx, bz)) in ring_outline(way).tuple_windows() {
            let (a, b) = ((ax, bz), (bx, az));
            if ax != bx && az != bz && !nearest.contains_key(&a) && !nearest.contains_key(&b) {
                nearest.insert(a.min(b), half);
            }
        }
    }
    let mut cells: Vec<FootCell> = nearest
        .iter()
        .map(|(&(x, z), &d)| FootCell {
            x,
            z,
            edge: if pier {
                SIDES
                    .iter()
                    .any(|(dx, dz)| !nearest.contains_key(&(x + dx, z + dz)))
            } else {
                d > half - 1.0
            },
        })
        .collect();
    cells.sort_unstable_by_key(|c| (c.x, c.z));
    cells
}

/// A ring's outline cells, which the flood fill leaves to the caller.
fn ring_outline(way: &ProcessedWay) -> impl Iterator<Item = (i32, i32)> + '_ {
    way.nodes
        .windows(2)
        .flat_map(|p| bresenham_line(p[0].x, 0, p[0].z, p[1].x, 0, p[1].z))
        .map(|(x, _, z)| (x, z))
}

/// A closed ring's fill with its outline; an aborted fill stays empty instead of an outline.
fn add_ring(cells: &mut HashSet<(i32, i32)>, way: &ProcessedWay, fill: &[(i32, i32)]) {
    if !fill.is_empty() {
        cells.extend(fill.iter().copied());
        cells.extend(ring_outline(way));
    }
}

/// Cells of an area with its outline, or of a relation's outer rings less the inside of
/// its inner ones; `fill` floods one ring.
fn area_cells(
    element: &ProcessedElement,
    fill: impl Fn(&ProcessedWay) -> FloodFillResult,
) -> HashSet<(i32, i32)> {
    let mut inside: HashSet<(i32, i32)> = HashSet::new();
    match element {
        ProcessedElement::Way(way) => add_ring(&mut inside, way, &fill(way)),
        ProcessedElement::Relation(rel) => {
            let rings = |role: ProcessedMemberRole| -> Vec<&ProcessedWay> {
                rel.members
                    .iter()
                    .filter(|m| m.role == role)
                    .map(|m| m.way.as_ref())
                    .collect()
            };
            let (outers, inners) = (
                rings(ProcessedMemberRole::Outer),
                rings(ProcessedMemberRole::Inner),
            );
            let nodes = |ways: &[&ProcessedWay]| -> Vec<Vec<(i32, i32)>> {
                ways.iter()
                    .map(|w| w.nodes.iter().map(node_xz).collect())
                    .collect()
            };
            for (members, cutting) in hole_groups(&nodes(&outers), &nodes(&inners), |&p| p) {
                let mut cells = HashSet::new();
                for o in members {
                    add_ring(&mut cells, outers[o], &fill(outers[o]));
                }
                // The hole's own outline stays deck, as the edge around it.
                for i in cutting {
                    for cell in fill(inners[i]).iter() {
                        cells.remove(cell);
                    }
                }
                inside.extend(cells);
            }
        }
        ProcessedElement::Node(_) => {}
    }
    inside
}

/// Filled cells of an area, or of a relation's outer rings less its inner ones.
fn area_footprint(
    element: &ProcessedElement,
    cache: &FloodFillCache,
    args: &Args,
) -> Vec<FootCell> {
    let timeout = args.timeout.as_ref();
    let inside = area_cells(element, |way| cache.get_or_compute(way, timeout));
    let mut cells: Vec<FootCell> = inside
        .iter()
        .map(|&(x, z)| FootCell {
            x,
            z,
            edge: SIDES
                .iter()
                .any(|(dx, dz)| !inside.contains(&(x + dx, z + dz))),
        })
        .collect();
    cells.sort_unstable_by_key(|c| (c.x, c.z));
    cells
}

/// Points every `spacing` blocks along the rings or lines of an element, ends included.
fn stations(lines: &[&ProcessedWay], spacing: f64) -> Vec<(f64, f64)> {
    let mut out = Vec::new();
    for way in lines {
        let mut carry = 0.0;
        for pair in way.nodes.windows(2) {
            let (ax, az) = (pair[0].x as f64, pair[0].z as f64);
            let (dx, dz) = (pair[1].x as f64 - ax, pair[1].z as f64 - az);
            let len = (dx * dx + dz * dz).sqrt();
            let mut s = carry;
            while s < len {
                out.push((ax + dx * s / len, az + dz * s / len));
                s += spacing;
            }
            carry = s - len;
        }
        if let Some(last) = way.nodes.last() {
            out.push((last.x as f64, last.z as f64));
        }
    }
    out
}

/// A column of `block` from the bed or terrain up to `top_y`.
pub(crate) fn drive_pile(editor: &mut WorldEditor, x: i32, z: i32, top_y: i32, block: Block) {
    let ground = editor.get_ground_level(x, z);
    for y in (ground + 1)..=top_y {
        editor.set_block_absolute(block, x, y, z, None, None);
    }
    // A water carve after this one extends the pile itself; water already there is pierced now.
    editor.register_support_column(x, z, block);
    let mut y = ground.min(top_y);
    while y > min_y() && editor.check_for_block_absolute(x, y, z, Some(&[WATER]), None) {
        editor.set_block_absolute(block, x, y, z, Some(&[WATER]), None);
        y -= 1;
    }
}

struct PierMaterials {
    deck: Block,
    pile: Block,
    railing: Block,
}

type Deck = HashMap<(i32, i32), (bool, i32)>;

/// A post can take a plank out of the walking surface only if the free neighbours
/// still form a single arc around it. This keeps a path through narrow necks and bends.
fn room_for_post(deck: &Deck, posts: &HashSet<(i32, i32)>, x: i32, z: i32) -> bool {
    let free = |(dx, dz)| {
        let p = (x + dx, z + dz);
        deck.contains_key(&p) && !posts.contains(&p)
    };
    let sides = SIDES.map(free);
    let corners = CORNERS.map(free);
    let mut changes = 0;
    for i in 0..4 {
        changes += usize::from(sides[i] != corners[i]);
        changes += usize::from(corners[i] != sides[(i + 1) % 4]);
    }
    changes == 2 && sides.contains(&true)
}

/// Keep railings beside a walkable strip at least two blocks long with room on
/// both sides. Work along the sorted rim first, then join diagonal runs from
/// inside the deck where there is still room to walk past the corner.
fn pier_railings(
    cells: &[FootCell],
    deck: &Deck,
    open: impl Fn(i32, i32) -> bool,
) -> HashSet<(i32, i32)> {
    let inside = |x, z| {
        deck.get(&(x, z)).is_some_and(|&(edge, _)| !edge)
            && CORNERS
                .iter()
                .all(|(dx, dz)| deck.contains_key(&(x + dx, z + dz)))
    };
    let beside_walk = |x, z| {
        SIDES.iter().chain(&CORNERS).any(|(dx, dz)| {
            let (a, b) = (x + dx, z + dz);
            inside(a, b) && SIDES.iter().any(|(u, v)| inside(a + u, b + v))
        })
    };
    let mut rails = HashSet::new();
    // Take exposed corners first. Otherwise a final corner plank can look like
    // a dead-end walk and leave an unnecessary gap in a straight railing.
    for corner in [true, false] {
        for &FootCell { x, z, edge } in cells {
            if !edge || open(x, z) {
                continue;
            }
            let neighbours = SIDES
                .iter()
                .filter(|&&(dx, dz)| deck.contains_key(&(x + dx, z + dz)))
                .count();
            if (neighbours <= 2) == corner && beside_walk(x, z) && room_for_post(deck, &rails, x, z)
            {
                rails.insert((x, z));
            }
        }
    }
    for &FootCell { x, z, edge } in cells {
        if edge {
            continue;
        }
        let corner = CORNERS.iter().any(|(dx, dz)| {
            rails.contains(&(x + dx, z))
                && rails.contains(&(x, z + dz))
                && !deck.contains_key(&(x + dx, z + dz))
        });
        if corner && !open(x, z) && room_for_post(deck, &rails, x, z) {
            rails.insert((x, z));
        }
    }
    rails
}

fn pier_materials(tags: &HashMap<String, String>) -> PierMaterials {
    let solid = |v: &str| {
        matches!(
            v,
            "concrete"
                | "asphalt"
                | "paved"
                | "paving_stones"
                | "sett"
                | "stone"
                | "reinforced_concrete"
        )
    };
    let stone = tag(tags, "surface").is_some_and(solid) || tag(tags, "material").is_some_and(solid);
    if stone {
        PierMaterials {
            deck: SMOOTH_STONE,
            pile: POLISHED_ANDESITE,
            railing: IRON_BARS,
        }
    } else {
        PierMaterials {
            deck: SPRUCE_PLANKS,
            pile: SPRUCE_LOG,
            railing: SPRUCE_FENCE,
        }
    }
}

/// A level deck on piles; floating piers lie on the water without them.
pub fn generate_pier(
    editor: &mut WorldEditor,
    element: &ProcessedElement,
    cache: &FloodFillCache,
    args: &Args,
) {
    let tags = element.tags();
    let (cells, outline): (Vec<FootCell>, Vec<&ProcessedWay>) = match element {
        ProcessedElement::Way(way) if way.nodes.len() >= 2 => {
            if is_area(way) {
                (area_footprint(element, cache, args), vec![way])
            } else {
                let width = width_blocks(tags, PIER_WIDTH_M, args.scale);
                (line_footprint(way, width), vec![way])
            }
        }
        ProcessedElement::Relation(rel) => (
            area_footprint(element, cache, args),
            rel.members
                .iter()
                .filter(|m| m.role == ProcessedMemberRole::Outer)
                .map(|m| m.way.as_ref())
                .collect(),
        ),
        _ => return,
    };
    if cells.is_empty() {
        return;
    }
    let line = matches!(element, ProcessedElement::Way(way) if !is_area(way));
    let floating = tag(tags, "floating") == Some("yes");
    let lit = tag(tags, "lit") == Some("yes");
    let mat = pier_materials(tags);

    let grounds: Vec<i32> = cells
        .iter()
        .map(|c| editor.get_ground_level(c.x, c.z))
        .collect();
    let base = *grounds.iter().min().unwrap_or(&0);
    let top = *grounds.iter().max().unwrap_or(&0);
    let deck_y = if floating {
        base + 1
    } else {
        base + 1 + (top - base).clamp(1, PIER_MAX_RISE)
    };
    let railing = tag(tags, "handrail") != Some("no") && deck_y - base >= PIER_RAILING_RISE;
    let deck_at = |ground: i32| deck_y.max(ground + 1);

    for (c, &ground) in cells.iter().zip(&grounds) {
        editor.set_block_absolute(mat.deck, c.x, deck_at(ground), c.z, None, None);
    }
    if floating {
        return;
    }

    let footprint: Deck = cells
        .iter()
        .zip(&grounds)
        .map(|(c, &g)| ((c.x, c.z), (c.edge, g)))
        .collect();
    let width = width_blocks(tags, PIER_WIDTH_M, args.scale);
    // At a branch keep the route open all the way to this deck's rim. A
    // line's shared node is on its centreline, an area's already on its edge.
    let reach = if line { (width / 2.0).ceil() as u32 } else { 1 };
    let junctions: Vec<_> = outline
        .iter()
        .flat_map(|way| &way.nodes)
        .filter(|n| n.tags.contains_key(PIER_JOIN))
        .map(|n| (n.x, n.z))
        .collect();
    let at_junction = |x: i32, z: i32| {
        junctions
            .iter()
            .any(|&(a, b)| x.abs_diff(a) <= reach && z.abs_diff(b) <= reach)
    };
    // Piles along the edges, standing proud of the deck as mooring posts on a small jetty.
    let posts_above = line
        && !railing
        && (2.0..=MOORING_POST_MAX_WIDTH).contains(&width)
        && tag(tags, "mooring") != Some("no");
    let spacing = PILE_SPACING_M * args.scale.max(0.25);
    let edge_inset = if line {
        (width / 2.0 - 0.5).max(0.0)
    } else {
        0.0
    };
    let mut edge_piles: Vec<(i32, i32)> = Vec::new();
    for (sx, sz) in stations(&outline, spacing) {
        if line {
            // Both sides of the line at this station.
            let way = outline[0];
            let (dx, dz) = nearest_heading(way, sx, sz);
            for sign in [1.0, -1.0] {
                let cell = (
                    (sx - dz * edge_inset * sign).round() as i32,
                    (sz + dx * edge_inset * sign).round() as i32,
                );
                edge_piles.push(cell);
            }
        } else {
            // Onto the nearest edge cell, as a sampled point can round just off the outline.
            let (x, z) = (sx.round() as i32, sz.round() as i32);
            let on_edge = |c: &(i32, i32)| footprint.get(c).is_some_and(|&(edge, _)| edge);
            let snapped = [(0, 0), (1, 0), (-1, 0), (0, 1), (0, -1)]
                .iter()
                .map(|(dx, dz)| (x + dx, z + dz))
                .find(on_edge);
            if let Some(cell) = snapped {
                edge_piles.push(cell);
            }
        }
    }
    edge_piles.dedup();
    let mut posts = HashSet::new();
    let mut lanterns = 0usize;
    for &(x, z) in &edge_piles {
        let Some(&(edge, ground)) = footprint.get(&(x, z)) else {
            continue;
        };
        let y = deck_at(ground);
        if y - ground < 2 {
            continue;
        }
        let post =
            posts_above && edge && !at_junction(x, z) && room_for_post(&footprint, &posts, x, z);
        let pile_top = if post { y + 1 } else { y - 1 };
        drive_pile(editor, x, z, pile_top, mat.pile);
        if post {
            posts.insert((x, z));
        }
        if lit && post {
            if lanterns.is_multiple_of(LANTERN_EVERY)
                && editor.get_block_absolute(x, y + 1, z) == Some(mat.pile)
            {
                editor.set_block_absolute(LANTERN, x, y + 2, z, None, None);
            }
            lanterns += 1;
        }
    }
    // A grid of piles under wide decks.
    if !line {
        let grid = spacing.round().max(2.0) as i32;
        for c in cells.iter().filter(|c| !c.edge) {
            if c.x.rem_euclid(grid) == 0 && c.z.rem_euclid(grid) == 0 {
                let ground = footprint[&(c.x, c.z)].1;
                if deck_at(ground) - ground >= 2 {
                    drive_pile(editor, c.x, c.z, deck_at(ground) - 1, mat.pile);
                }
            }
        }
    }

    if !railing {
        return;
    }
    // A line pier's end that meets higher ground stays open, even off a quay wall.
    let land_ends: Vec<(i32, i32)> = if line {
        let way = outline[0];
        [way.nodes.first(), way.nodes.last()]
            .into_iter()
            .flatten()
            .map(|n| (n.x, n.z))
            .filter(|&(x, z)| {
                let r = PIER_LAND_END_REACH;
                (-r..=r).any(|dx| {
                    (-r..=r).any(|dz| editor.get_ground_level(x + dx, z + dz) >= deck_y - 1)
                })
            })
            .collect()
    } else {
        Vec::new()
    };
    let gate = (width / 2.0 + 1.0).powi(2);
    let rails = pier_railings(&cells, &footprint, |x, z| {
        deck_y - footprint[&(x, z)].1 < 2
            || at_junction(x, z)
            || land_ends.iter().any(|&(end_x, end_z)| {
                let (dx, dz) = (i64::from(x - end_x), i64::from(z - end_z));
                (dx * dx + dz * dz) as f64 <= gate
            })
    });
    let lit_piles: HashSet<_> = if lit {
        edge_piles.into_iter().collect()
    } else {
        HashSet::new()
    };
    let mut lanterns = 0usize;
    for (c, &ground) in cells.iter().zip(&grounds) {
        // A single isolated fence post is no rail.
        if !rails.contains(&(c.x, c.z))
            || !SIDES
                .iter()
                .any(|(dx, dz)| rails.contains(&(c.x + dx, c.z + dz)))
        {
            continue;
        }
        let y = deck_at(ground);
        let placed = try_place_connected(editor, mat.railing, c.x, y + 1, c.z);
        if lit_piles.contains(&(c.x, c.z)) {
            if placed && lanterns.is_multiple_of(LANTERN_EVERY) {
                editor.set_block_absolute(LANTERN, c.x, y + 2, c.z, None, None);
            }
            lanterns += 1;
        }
    }
}

/// Unit direction of the segment of `way` nearest to (x, z).
fn nearest_heading(way: &ProcessedWay, x: f64, z: f64) -> (f64, f64) {
    let mut best = (f64::MAX, (1.0, 0.0));
    for pair in way.nodes.windows(2) {
        let (ax, az) = (pair[0].x as f64, pair[0].z as f64);
        let (dx, dz) = (pair[1].x as f64 - ax, pair[1].z as f64 - az);
        let len2 = dx * dx + dz * dz;
        if len2 <= 0.0 {
            continue;
        }
        let t = (((x - ax) * dx + (z - az) * dz) / len2).clamp(0.0, 1.0);
        let d = (x - ax - t * dx).powi(2) + (z - az - t * dz).powi(2);
        if d < best.0 {
            let len = len2.sqrt();
            best = (d, (dx / len, dz / len));
        }
    }
    best.1
}

/// Share of a path's cells that must lie on a pier for the deck to stand in for it.
const PATH_ON_PIER_SHARE: f64 = 0.75;

/// Marks shared pier nodes and drops footpaths whose walking surface is the deck.
pub fn drop_paths_on_piers(
    elements: &mut Vec<ProcessedElement>,
    scale: f64,
    timeout: Option<&Duration>,
) -> usize {
    let mut deck: HashSet<(i32, i32)> = HashSet::new();
    let fill = |way: &ProcessedWay| -> FloodFillResult {
        let ring: Vec<(i32, i32)> = way.nodes.iter().map(|n| (n.x, n.z)).collect();
        std::sync::Arc::new(flood_fill_area(&ring, timeout))
    };
    let mut first: HashMap<u64, (u64, &mut ProcessedNode)> = HashMap::new();
    for element in elements.iter_mut() {
        if tag(element.tags(), "man_made") != Some("pier") {
            continue;
        }
        match &*element {
            ProcessedElement::Way(way) if way.nodes.len() < 2 => continue,
            ProcessedElement::Way(way) if !is_area(way) => {
                let width = width_blocks(&way.tags, PIER_WIDTH_M, scale);
                deck.extend(line_footprint(way, width).iter().map(|c| (c.x, c.z)));
            }
            // Each pier's holes come off its own cells, never off another pier's deck.
            ProcessedElement::Way(_) | ProcessedElement::Relation(_) => {
                deck.extend(area_cells(element, fill));
            }
            ProcessedElement::Node(_) => {}
        }
        // Only a shared OSM node signals a join. Adjacent jetties can round to
        // the same block, and floating docks can sit below a fixed deck.
        if let ProcessedElement::Way(way) = element {
            if tag(&way.tags, "floating") == Some("yes") {
                continue;
            }
            for node in &mut way.nodes {
                match first.entry(node.id) {
                    Entry::Vacant(slot) => {
                        slot.insert((way.id, node));
                    }
                    Entry::Occupied(mut slot) => {
                        let (id, other) = slot.get_mut();
                        if *id != way.id {
                            other.tags.insert(PIER_JOIN.into(), "yes".into());
                            node.tags.insert(PIER_JOIN.into(), "yes".into());
                        }
                    }
                }
            }
        }
    }
    drop(first);
    if deck.is_empty() {
        return 0;
    }
    let on_pier = |way: &ProcessedWay| {
        let walkway = matches!(
            tag(&way.tags, "highway"),
            Some(
                "footway" | "path" | "pedestrian" | "cycleway" | "steps" | "bridleway" | "corridor"
            )
        );
        if !walkway || tag(&way.tags, "man_made") == Some("pier") {
            return false;
        }
        let cells: Vec<(i32, i32)> = way
            .nodes
            .windows(2)
            .flat_map(|p| bresenham_line(p[0].x, 0, p[0].z, p[1].x, 0, p[1].z))
            .map(|(x, _, z)| (x, z))
            .collect();
        let on = cells.iter().filter(|c| deck.contains(c)).count();
        !cells.is_empty() && on as f64 >= cells.len() as f64 * PATH_ON_PIER_SHARE
    };
    let before = elements.len();
    elements.retain(|e| !matches!(e, ProcessedElement::Way(way) if on_pier(way)));
    before - elements.len()
}

/// Rubble block for one column, so a breakwater doesn't read as one smooth wall.
fn rubble(x: i32, z: i32) -> Block {
    let h = (x as u32).wrapping_mul(73_856_093) ^ (z as u32).wrapping_mul(19_349_663);
    match h % 10 {
        0..=3 => STONE,
        4..=6 => COBBLESTONE,
        7..=8 => ANDESITE,
        _ => MOSSY_COBBLESTONE,
    }
}

/// A rubble mound standing out of the water; wooden groynes are a row of piles.
pub fn generate_breakwater(
    editor: &mut WorldEditor,
    element: &ProcessedElement,
    cache: &FloodFillCache,
    args: &Args,
) {
    let tags = element.tags();
    let groyne = tag(tags, "man_made") == Some("groyne");
    let wooden = tag(tags, "material") == Some("wood");
    let cells = match element {
        ProcessedElement::Way(way) if way.nodes.len() >= 2 => {
            if is_area(way) {
                area_footprint(element, cache, args)
            } else {
                let default_m = match (groyne, wooden) {
                    (_, true) => 1.0,
                    (true, false) => GROYNE_WIDTH_M,
                    (false, false) => BREAKWATER_WIDTH_M,
                };
                line_footprint(way, width_blocks(tags, default_m, args.scale))
            }
        }
        ProcessedElement::Relation(_) => area_footprint(element, cache, args),
        _ => return,
    };
    if cells.is_empty() {
        return;
    }
    let grounds: Vec<i32> = cells
        .iter()
        .map(|c| editor.get_ground_level(c.x, c.z))
        .collect();
    let base = *grounds.iter().min().unwrap_or(&0);
    let rise = if tag(tags, "submerged") == Some("yes") {
        0
    } else if let Some(h) = tag(tags, "height").and_then(parse_length_m) {
        ((h * args.scale).round() as i32).clamp(1, BREAKWATER_MAX_HEIGHT)
    } else if groyne {
        1
    } else {
        2
    };
    for (c, &ground) in cells.iter().zip(&grounds) {
        if wooden {
            // Weathered piles of uneven height; submerged ones stop at the waterline.
            let uneven = i32::from(rise > 0 && (c.x + c.z).rem_euclid(3) == 0);
            drive_pile(editor, c.x, c.z, base + rise + uneven, SPRUCE_LOG);
            continue;
        }
        // The crown stands a row above the flanks.
        let top = base + rise - i32::from(c.edge && rise > 1);
        if top > ground || ground <= base {
            drive_pile(editor, c.x, c.z, top.max(ground), rubble(c.x, c.z));
        }
    }
}

/// A cluster of mooring piles standing out of the water.
pub fn generate_dolphin(editor: &mut WorldEditor, node: &ProcessedNode) {
    let top = editor.get_ground_level(node.x, node.z) + 2;
    for (dx, dz) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
        drive_pile(editor, node.x + dx, node.z + dz, top, SPRUCE_LOG);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::coordinate_system::cartesian::XZBBox;
    use crate::coordinate_system::geographic::LLBBox;
    use crate::osm_parser::ProcessedNode;
    use clap::Parser;
    use std::path::PathBuf;
    use std::sync::Arc;

    const RUBBLE: &[Block] = &[STONE, COBBLESTONE, ANDESITE, MOSSY_COBBLESTONE];

    fn editor(xzbbox: &XZBBox) -> WorldEditor<'_> {
        let llbbox = LLBBox::new(54.6, 9.9, 54.61, 9.91).unwrap();
        WorldEditor::new(PathBuf::from("/dev/null/unused"), xzbbox, llbbox)
    }

    fn args() -> Args {
        Args::parse_from(["arnis", "--bbox", "1,2,3,4"].iter())
    }

    fn way(id: u64, tags: &[(&str, &str)], points: &[(i32, i32)]) -> ProcessedWay {
        ProcessedWay {
            id,
            nodes: points
                .iter()
                .enumerate()
                .map(|(i, &(x, z))| ProcessedNode {
                    id: id * 100 + i as u64,
                    tags: Default::default(),
                    x,
                    z,
                })
                .collect(),
            tags: tags
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
        }
    }

    /// A lake already carved down to y=-3 over the whole test area.
    fn carved_lake(editor: &mut WorldEditor) {
        for x in 10..60 {
            for z in 30..70 {
                for y in -3..=0 {
                    editor.set_block_absolute(WATER, x, y, z, None, None);
                }
            }
        }
    }

    fn is(editor: &WorldEditor, x: i32, y: i32, z: i32, blocks: &[Block]) -> bool {
        editor.check_for_block_absolute(x, y, z, Some(blocks), None)
    }

    #[test]
    fn jetty_stands_on_piles_down_to_the_lake_bed() {
        let xzbbox = XZBBox::rect_from_xz_lengths(100.0, 100.0).unwrap();
        let mut editor = editor(&xzbbox);
        carved_lake(&mut editor);
        let pier = way(1, &[("man_made", "pier")], &[(20, 50), (40, 50)]);
        generate_pier(
            &mut editor,
            &ProcessedElement::Way(pier),
            &FloodFillCache::new(),
            &args(),
        );

        for z in 49..=51 {
            assert!(is(&editor, 30, 2, z, &[SPRUCE_PLANKS]), "deck at z={z}");
        }
        assert!(!is(&editor, 30, 2, 52, &[SPRUCE_PLANKS]), "three wide");
        assert!(
            is(&editor, 24, 3, 49, &[SPRUCE_LOG]),
            "mooring post above the deck"
        );
        assert!(
            is(&editor, 24, -3, 49, &[SPRUCE_LOG]),
            "pile down through the water"
        );
    }

    #[test]
    fn one_block_diagonal_is_joined_and_the_piles_stop_below_the_walk() {
        let bounds = XZBBox::rect_from_xz_lengths(100.0, 100.0).unwrap();
        let mut editor = editor(&bounds);
        carved_lake(&mut editor);
        let pier = way(
            1,
            &[("man_made", "pier"), ("width", "1"), ("lit", "yes")],
            &[(20, 40), (36, 56)],
        );
        generate_pier(
            &mut editor,
            &ProcessedElement::Way(pier),
            &FloodFillCache::new(),
            &args(),
        );
        let clear = |x, z| {
            is(&editor, x, 2, z, &[SPRUCE_PLANKS])
                && !is(&editor, x, 3, z, &[SPRUCE_LOG, SPRUCE_FENCE])
                && !is(&editor, x, 4, z, &[LANTERN])
        };
        assert!(is(&editor, 20, -3, 40, &[SPRUCE_LOG]));
        for i in 0..16 {
            let (x, z) = (20 + i, 40 + i);
            assert!(clear(x, z) && clear(x + 1, z + 1));
            assert!(clear(x + 1, z) || clear(x, z + 1), "step {i}");
        }
    }

    #[test]
    fn narrow_deck_joins_use_only_the_missing_planks_in_either_direction() {
        let deck = |points: &[(i32, i32)], width| {
            let pier = way(1, &[("man_made", "pier")], points);
            line_footprint(&pier, width)
                .iter()
                .map(|c| (c.x, c.z))
                .collect::<Vec<_>>()
        };
        let forward = deck(&[(20, 40), (36, 56)], 1.0);
        assert_eq!(forward.len(), 33, "one join per diagonal step");
        assert_eq!(forward, deck(&[(36, 56), (20, 40)], 1.0));
        // Here the measured corridor already forms an unbroken walk.
        let points = [(316, 45), (340, 58)];
        let line = way(1, &[], &points);
        assert_eq!(deck(&points, 1.5).len(), line_footprint(&line, 1.5).len());
    }

    #[test]
    fn no_mooring_keeps_the_piles_below_the_deck() {
        let bounds = XZBBox::rect_from_xz_lengths(100.0, 100.0).unwrap();
        let mut editor = editor(&bounds);
        let pier = way(
            1,
            &[("man_made", "pier"), ("mooring", "no")],
            &[(20, 50), (40, 50)],
        );
        generate_pier(
            &mut editor,
            &ProcessedElement::Way(pier),
            &FloodFillCache::new(),
            &args(),
        );
        assert!(is(&editor, 24, 1, 49, &[SPRUCE_LOG]));
        assert!(!is(&editor, 24, 3, 49, &[SPRUCE_LOG]));
    }

    #[test]
    fn a_shared_node_keeps_both_jetties_open_in_either_generation_order() {
        let bounds = XZBBox::rect_from_xz_lengths(100.0, 100.0).unwrap();
        let tags = &[("man_made", "pier")];
        for (joined, reverse) in [(true, false), (true, true), (false, false)] {
            let main = way(1, tags, &[(18, 40), (30, 40), (48, 40)]);
            let mut arm = way(2, tags, &[(30, 40), (30, 60)]);
            if joined {
                arm.nodes[0].id = main.nodes[1].id;
            }
            let mut piers = vec![ProcessedElement::Way(main), ProcessedElement::Way(arm)];
            if reverse {
                piers.reverse();
            }
            drop_paths_on_piers(&mut piers, 1.0, None);
            let mut editor = editor(&bounds);
            for pier in &piers {
                generate_pier(&mut editor, pier, &FloodFillCache::new(), &args());
            }
            let open = (29..=31).all(|x| (39..=41).all(|z| !is(&editor, x, 3, z, &[SPRUCE_LOG])));
            assert_eq!(open, joined, "only an actual junction stays clear");
            assert!(is(&editor, 30, 1, 39, &[SPRUCE_LOG]), "pile underneath");
            assert!(is(&editor, 34, 3, 39, &[SPRUCE_LOG]), "next mooring post");
        }
    }

    #[test]
    fn floating_pontoon_lies_on_the_water() {
        let xzbbox = XZBBox::rect_from_xz_lengths(100.0, 100.0).unwrap();
        let mut editor = editor(&xzbbox);
        carved_lake(&mut editor);
        let pontoon = way(
            1,
            &[("man_made", "pier"), ("floating", "yes")],
            &[(20, 40), (30, 40), (30, 50), (20, 50), (20, 40)],
        );
        generate_pier(
            &mut editor,
            &ProcessedElement::Way(pontoon),
            &FloodFillCache::new(),
            &args(),
        );

        assert!(
            is(&editor, 25, 1, 45, &[SPRUCE_PLANKS]),
            "filled, not just outlined"
        );
        assert!(is(&editor, 24, 0, 44, &[WATER]), "no piles under a pontoon");
    }

    fn promenade(bounds: &XZBBox) -> WorldEditor<'_> {
        let mut editor = editor(bounds);
        // A promenade three blocks above the sea west of x=22.
        let row: Vec<f32> = (0..100).map(|x| if x < 22 { 3.0 } else { 0.0 }).collect();
        let ground = crate::ground::Ground::new_elevation_test(vec![row; 100], 100, 100);
        editor.set_ground(Arc::new(ground));
        editor
    }

    #[test]
    fn a_one_block_branch_stays_open_across_a_wide_piers_rim() {
        let bounds = XZBBox::rect_from_xz_lengths(100.0, 100.0).unwrap();
        for (width, rim, raised) in [("4", 42, false), ("4", 42, true), ("8", 44, true)] {
            let main = way(
                1,
                &[("man_made", "pier"), ("width", width)],
                &[(18, 40), (30, 40), (48, 40)],
            );
            // Both piers reach the same land, so their decks meet at one height.
            let mut arm = way(
                2,
                &[("man_made", "pier"), ("width", "1")],
                &[(30, 40), (30, 60), (18, 60)],
            );
            arm.nodes[0].id = main.nodes[1].id;
            let mut piers = vec![ProcessedElement::Way(main), ProcessedElement::Way(arm)];
            drop_paths_on_piers(&mut piers, 1.0, None);
            let mut editor = if raised {
                promenade(&bounds)
            } else {
                editor(&bounds)
            };
            for pier in &piers {
                generate_pier(&mut editor, pier, &FloodFillCache::new(), &args());
            }
            let deck = editor.get_ground_level(30, 40) + if raised { 4 } else { 2 };
            let obstacle = if raised { SPRUCE_FENCE } else { SPRUCE_LOG };
            assert!(is(&editor, 38, deck + 1, rim, &[obstacle]), "intact rim");
            for z in 40..=rim + 1 {
                assert!(is(&editor, 30, deck, z, &[SPRUCE_PLANKS]));
                assert!(!is(&editor, 30, deck + 1, z, &[SPRUCE_LOG, SPRUCE_FENCE]));
            }
        }
    }

    #[test]
    fn raised_pier_gets_a_railing_but_stays_open_to_the_land() {
        let xzbbox = XZBBox::rect_from_xz_lengths(100.0, 100.0).unwrap();
        let mut editor = promenade(&xzbbox);
        let pier = way(
            1,
            &[("man_made", "pier")],
            &[(18, 40), (40, 40), (40, 50), (18, 50), (18, 40)],
        );
        generate_pier(
            &mut editor,
            &ProcessedElement::Way(pier),
            &FloodFillCache::new(),
            &args(),
        );

        let deck_y = editor.get_ground_level(30, 45) + 1 + 3;
        assert!(
            is(&editor, 30, deck_y, 45, &[SPRUCE_PLANKS]),
            "deck level with the promenade"
        );
        let fenced = |x: i32| (38..=42).any(|z| is(&editor, x, deck_y + 1, z, &[SPRUCE_FENCE]));
        assert!((30..40).any(fenced), "railing along the seaward edge");
        let landward = editor.get_ground_level(19, 45) + 1;
        assert!(
            !(38..=52).any(|z| is(&editor, 19, landward + 1, z, &[SPRUCE_FENCE])),
            "open where it meets the promenade"
        );
    }

    #[test]
    fn fences_on_a_landing_leave_its_narrow_gangway_open() {
        let bounds = XZBBox::rect_from_xz_lengths(100.0, 100.0).unwrap();
        let mut editor = promenade(&bounds);
        let pier = way(
            1,
            &[("man_made", "pier")],
            &[
                (18, 40),
                (35, 40),
                (35, 35),
                (50, 35),
                (50, 48),
                (35, 48),
                (35, 41),
                (18, 41),
                (18, 40),
            ],
        );
        generate_pier(
            &mut editor,
            &ProcessedElement::Way(pier),
            &FloodFillCache::new(),
            &args(),
        );
        let y = editor.get_ground_level(30, 40) + 4;
        assert!(is(&editor, 42, y + 1, 35, &[SPRUCE_FENCE]));
        assert!((35..=48).all(|z| is(&editor, 50, y + 1, z, &[SPRUCE_FENCE])));
        for x in 20..42 {
            assert!(
                is(&editor, x, y, 40, &[SPRUCE_PLANKS])
                    && !is(&editor, x, y + 1, 40, &[SPRUCE_FENCE]),
                "blocked at x={x}"
            );
        }
    }

    #[test]
    fn diagonal_railings_turn_on_the_deck_unless_disabled() {
        let bounds = XZBBox::rect_from_xz_lengths(100.0, 100.0).unwrap();
        for handrail in ["yes", "no"] {
            let mut editor = promenade(&bounds);
            let pier = way(
                1,
                &[("man_made", "pier"), ("handrail", handrail)],
                &[(18, 40), (40, 62), (50, 52), (28, 30), (18, 40)],
            );
            generate_pier(
                &mut editor,
                &ProcessedElement::Way(pier),
                &FloodFillCache::new(),
                &args(),
            );
            let y = editor.get_ground_level(30, 52) + 5;
            let rail = |x, z| is(&editor, x, y, z, &[SPRUCE_FENCE]);
            for x in 28..36 {
                let z = x + 22;
                assert_eq!(rail(x, z), handrail == "yes");
                assert_eq!(
                    rail(x + 1, z),
                    handrail == "yes",
                    "inside corner at {x},{z}"
                );
                assert!(!rail(x, z + 1), "outside the pier");
            }
        }
    }

    #[test]
    fn breakwater_crown_stands_above_its_flanks() {
        let xzbbox = XZBBox::rect_from_xz_lengths(100.0, 100.0).unwrap();
        let mut editor = editor(&xzbbox);
        carved_lake(&mut editor);
        let breakwater = way(1, &[("man_made", "breakwater")], &[(20, 50), (40, 50)]);
        generate_breakwater(
            &mut editor,
            &ProcessedElement::Way(breakwater),
            &FloodFillCache::new(),
            &args(),
        );

        assert!(is(&editor, 30, 2, 50, RUBBLE), "crown");
        assert!(is(&editor, 30, 1, 52, RUBBLE), "flank");
        assert!(!is(&editor, 30, 2, 52, RUBBLE), "flank stays a row lower");
        assert!(is(&editor, 30, -3, 50, RUBBLE), "mound reaches the bed");
    }

    #[test]
    fn wooden_groyne_is_a_row_of_piles() {
        let xzbbox = XZBBox::rect_from_xz_lengths(100.0, 100.0).unwrap();
        let mut editor = editor(&xzbbox);
        carved_lake(&mut editor);
        let groyne = way(
            1,
            &[("man_made", "groyne"), ("material", "wood")],
            &[(20, 50), (40, 50)],
        );
        generate_breakwater(
            &mut editor,
            &ProcessedElement::Way(groyne),
            &FloodFillCache::new(),
            &args(),
        );

        assert!(
            is(&editor, 30, 1, 50, &[SPRUCE_LOG]),
            "pile above the water"
        );
        assert!(is(&editor, 30, -3, 50, &[SPRUCE_LOG]), "pile into the bed");
        assert!(!is(&editor, 30, 1, 51, &[SPRUCE_LOG]), "one pile wide");
    }

    #[test]
    fn a_submerged_wooden_groyne_stops_at_the_waterline() {
        let xzbbox = XZBBox::rect_from_xz_lengths(100.0, 100.0).unwrap();
        let mut editor = editor(&xzbbox);
        carved_lake(&mut editor);
        let groyne = way(
            1,
            &[
                ("man_made", "groyne"),
                ("material", "wood"),
                ("submerged", "yes"),
            ],
            &[(20, 50), (40, 50)],
        );
        generate_breakwater(
            &mut editor,
            &ProcessedElement::Way(groyne),
            &FloodFillCache::new(),
            &args(),
        );

        assert!(is(&editor, 30, -3, 50, &[SPRUCE_LOG]), "piles are there");
        assert!(
            !(20..=40).any(|x| (1..=3).any(|y| is(&editor, x, y, 50, &[SPRUCE_LOG]))),
            "none stands above the water"
        );
    }

    #[test]
    fn an_area_pier_reaches_its_outline_and_stands_on_edge_piles() {
        let xzbbox = XZBBox::rect_from_xz_lengths(100.0, 100.0).unwrap();
        let mut editor = editor(&xzbbox);
        carved_lake(&mut editor);
        let pier = way(
            1,
            &[("man_made", "pier")],
            &[(20, 40), (40, 40), (40, 50), (20, 50), (20, 40)],
        );
        generate_pier(
            &mut editor,
            &ProcessedElement::Way(pier),
            &FloodFillCache::new(),
            &args(),
        );

        let deck = |x: i32, z: i32| (1..=4).any(|y| is(&editor, x, y, z, &[SPRUCE_PLANKS]));
        assert!(
            deck(30, 40) && deck(20, 45) && deck(40, 45),
            "deck on the outline"
        );
        assert!(!deck(30, 39), "and not past it");
        let piles = (20..=40)
            .filter(|&x| is(&editor, x, -3, 40, &[SPRUCE_LOG]))
            .count();
        assert!(piles >= 3, "piles along the edge, found {piles}");
    }

    #[test]
    fn the_corridor_scan_finds_the_same_cells_as_a_full_scan() {
        for (a, b, width) in [
            ((0, 0), (37, 11), 3.0),
            ((5, 40), (19, -3), 5.0),
            ((0, 0), (0, 25), 4.0),
            ((3, 3), (3, 3), 3.0),
            ((-10, 7), (30, 47), 2.0),
        ] {
            let line = way(1, &[], &[a, b]);
            let got: HashSet<(i32, i32)> = line_footprint(&line, width)
                .iter()
                .map(|c| (c.x, c.z))
                .collect();
            let half = width / 2.0;
            let (ax, az, bx, bz) = (a.0 as f64, a.1 as f64, b.0 as f64, b.1 as f64);
            let (dx, dz) = (bx - ax, bz - az);
            let len2 = (dx * dx + dz * dz).max(1e-9);
            let mut want = HashSet::new();
            for x in a.0.min(b.0) - 5..=a.0.max(b.0) + 5 {
                for z in a.1.min(b.1) - 5..=a.1.max(b.1) + 5 {
                    let t = (((x as f64 - ax) * dx + (z as f64 - az) * dz) / len2).clamp(0.0, 1.0);
                    let d = ((x as f64 - ax - t * dx).powi(2) + (z as f64 - az - t * dz).powi(2))
                        .sqrt();
                    if d <= half {
                        want.insert((x, z));
                    }
                }
            }
            assert_eq!(got, want, "segment {a:?} to {b:?}, width {width}");
        }
    }

    #[test]
    fn a_pier_hole_keeps_its_edge_and_widths_read_units() {
        let ring = |id: u64, (x0, z0): (i32, i32), (x1, z1): (i32, i32)| {
            Arc::new(way(
                id,
                &[],
                &[(x0, z0), (x1, z0), (x1, z1), (x0, z1), (x0, z0)],
            ))
        };
        let pier = ProcessedElement::Relation(crate::osm_parser::ProcessedRelation {
            id: 9,
            tags: HashMap::new(),
            members: vec![
                crate::osm_parser::ProcessedMember {
                    role: ProcessedMemberRole::Outer,
                    way: ring(1, (10, 10), (60, 60)),
                },
                crate::osm_parser::ProcessedMember {
                    role: ProcessedMemberRole::Inner,
                    way: ring(2, (20, 20), (50, 50)),
                },
            ],
        });
        let fill = |w: &ProcessedWay| -> FloodFillResult {
            let pts: Vec<(i32, i32)> = w.nodes.iter().map(|n| (n.x, n.z)).collect();
            Arc::new(flood_fill_area(&pts, None))
        };
        let cells = area_cells(&pier, fill);
        // The hole's outline is the deck's inner edge, its inside is open.
        assert!(cells.contains(&(20, 35)) && cells.contains(&(35, 50)));
        assert!(!cells.contains(&(21, 35)) && !cells.contains(&(35, 35)));
        assert!(cells.contains(&(10, 35)) && cells.contains(&(15, 35)));

        let tags = |w: &str| {
            [("width", w)]
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect::<HashMap<String, String>>()
        };
        assert_eq!(width_blocks(&tags("6m"), 3.0, 1.0), 6.0);
        assert_eq!(width_blocks(&tags("6 m"), 3.0, 1.0), 6.0);
        assert_eq!(width_blocks(&tags("wide"), 3.0, 1.0), 3.0);
    }

    #[test]
    fn a_deck_in_a_pier_hole_is_kept() {
        let ring = |id: u64, x0: i32, x1: i32| crate::osm_parser::ProcessedMember {
            role: if id == 2 {
                ProcessedMemberRole::Inner
            } else {
                ProcessedMemberRole::Outer
            },
            way: Arc::new(way(
                id,
                &[],
                &[(x0, x0), (x1, x0), (x1, x1), (x0, x1), (x0, x0)],
            )),
        };
        let pier = ProcessedElement::Relation(crate::osm_parser::ProcessedRelation {
            id: 9,
            tags: HashMap::new(),
            members: vec![ring(1, 10, 60), ring(2, 20, 50), ring(3, 30, 40)],
        });
        let fill = |w: &ProcessedWay| -> FloodFillResult {
            let pts: Vec<(i32, i32)> = w.nodes.iter().map(|n| (n.x, n.z)).collect();
            Arc::new(flood_fill_area(&pts, None))
        };
        let cells = area_cells(&pier, fill);
        assert!(cells.contains(&(15, 15)) && !cells.contains(&(25, 25)));
        assert!(cells.contains(&(35, 35)), "the deck in the hole");
    }

    #[test]
    fn a_path_through_a_pier_hole_is_kept() {
        let ring = |id: u64, (x0, z0): (i32, i32), (x1, z1): (i32, i32)| {
            Arc::new(way(
                id,
                &[],
                &[(x0, z0), (x1, z0), (x1, z1), (x0, z1), (x0, z0)],
            ))
        };
        let pier = crate::osm_parser::ProcessedRelation {
            id: 9,
            tags: [("man_made", "pier"), ("type", "multipolygon")]
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
            members: vec![
                crate::osm_parser::ProcessedMember {
                    role: ProcessedMemberRole::Outer,
                    way: ring(1, (10, 10), (60, 60)),
                },
                crate::osm_parser::ProcessedMember {
                    role: ProcessedMemberRole::Inner,
                    way: ring(2, (20, 20), (50, 50)),
                },
            ],
        };
        let in_hole = way(3, &[("highway", "footway")], &[(25, 35), (45, 35)]);
        let on_deck = way(4, &[("highway", "footway")], &[(12, 15), (58, 15)]);
        let mut elements = vec![
            ProcessedElement::Relation(pier),
            ProcessedElement::Way(in_hole),
            ProcessedElement::Way(on_deck),
        ];
        assert_eq!(drop_paths_on_piers(&mut elements, 1.0, None), 1);
        let ids: Vec<u64> = elements.iter().map(|e| e.id()).collect();
        assert_eq!(ids, vec![9, 3]);
    }

    #[test]
    fn footpath_along_a_pier_gives_way_to_the_deck() {
        let pier = way(1, &[("man_made", "pier")], &[(20, 50), (40, 50)]);
        let on = way(2, &[("highway", "footway")], &[(21, 50), (39, 50)]);
        let ashore = way(3, &[("highway", "footway")], &[(20, 60), (40, 60)]);
        let mut elements: Vec<ProcessedElement> = [pier, on, ashore]
            .into_iter()
            .map(ProcessedElement::Way)
            .collect();
        assert_eq!(drop_paths_on_piers(&mut elements, 1.0, None), 1);
        let ids: Vec<u64> = elements.iter().map(|e| e.id()).collect();
        assert_eq!(ids, vec![1, 3]);
    }
}
