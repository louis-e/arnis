//! Trim ESA water back to land where OSM shows the shore is somewhere else.
//!
//! ESA WorldCover pixels are 10 m, and a shoreline pixel that is half water is classified
//! as water, so promenades, quays and the first row of a town end up under water. Within a
//! band of the ESA shore, water becomes land where OSM puts a road or its mapped area, a building,
//! a square, a car park or a pitch on it, or where a mapped water area ends further out; a square
//! goes back to land over twice that band. Cells inside OSM water are never touched.
use std::collections::HashMap;

use crate::bresenham::bresenham_line;
use crate::clipping::clip_water_ring_to_bbox;
use crate::coordinate_system::cartesian::XZBBox;
use crate::element_processing::bridges::is_bridge_way;
use crate::element_processing::highways::highway_block_range;
use crate::element_processing::swimming_pools::is_swimming_pool;
use crate::element_processing::waterways::{
    channel_cells, is_channel_waterway, is_underground_waterway, ChannelShape, MAX_WATERWAY_WIDTH,
};
use crate::floodfill_cache::CoordinateBitmap;
use crate::land_cover::unmapped_water::{
    fill_closed, is_extra_water_area, is_highway_area, is_land_area, refill_dropped,
};
use crate::land_cover::{
    compute_water_distance, nearest_land_class, LandCoverData, LC_BARE, LC_BUILT_UP, LC_WATER,
};
use crate::osm_parser::{
    ProcessedElement, ProcessedMemberRole, ProcessedNode, ProcessedRelation, ProcessedWay,
};

/// How far from the ESA shore the classification may be corrected. One and a half ESA
/// pixels, which is the mixed-pixel band that gets misread as water.
pub(crate) const SHORE_BAND_M: f64 = 15.0;
const MIN_BAND_CELLS: i32 = 1;
const MAX_BAND_CELLS: i32 = 64;
/// How far past a pool's outline ESA water goes back to land: the coping and a block more.
const POOL_MARGIN_BLOCKS: f64 = 2.0;
/// A pool window past this many cells is a broken outline, not a pool.
const MAX_POOL_WINDOW_CELLS: usize = 1 << 20;

/// `channels` draws line waterways as their drawing does. `terrain`, the heights on the land
/// cover's grid and their blocks per metre, gets back the ground leveled under a square.
#[allow(clippy::too_many_arguments)]
pub fn apply_osm_land_override(
    land_cover: &mut LandCoverData,
    terrain: Option<(&mut [Vec<f32>], f64)>,
    world_width: usize,
    world_height: usize,
    elements: &[ProcessedElement],
    xzbbox: &XZBBox,
    scale: f64,
    channels: ChannelShape,
) {
    let width = land_cover.width;
    let height = land_cover.height;
    if width < 2 || height < 2 || world_width < 2 || world_height < 2 {
        return;
    }
    let n = width * height;
    let map = GridMap {
        min_x: xzbbox.min_x(),
        min_z: xzbbox.min_z(),
        sx: (width as f64 - 1.0) / (world_width as f64 - 1.0),
        sz: (height as f64 - 1.0) / (world_height as f64 - 1.0),
        width,
        height,
        ox: 0.0,
        oz: 0.0,
    };
    let band = band_cells(land_cover.cells_per_meter);
    let squares = paved_squares(elements, &map, xzbbox, scale, band);
    if let Some(squares) = &squares {
        pave_bare_ground(&mut land_cover.grid, squares, width);
    }
    let grid = &land_cover.grid;
    let water = water_bits(grid, width, height);
    if water.iter().all(|&w| w == 0) {
        return;
    }

    // OSM water areas: authoritative for where the shore is, and never trimmed.
    let mut water_area = vec![0u64; n.div_ceil(64)];
    // Mapped channels: never trimmed, but a centreline says nothing about the true width, nor a
    // dock about the harbour it opens onto.
    let mut water_line = vec![0u64; n.div_ceil(64)];
    // Roads, buildings and paved areas, which only stand on land.
    let mut land = vec![0u64; n.div_ceil(64)];
    // Structures that carry a road out over water, which do not, and fountains.
    let mut over_water = vec![0u64; n.div_ceil(64)];
    // Marinas, which hold a square to the band.
    let mut enclosed = vec![0u64; if squares.is_some() { n.div_ceil(64) } else { 0 }];
    let mut any_area = false;
    let mut any_land = squares.is_some();
    // Pools, handled each on its own window below.
    let mut pools: Vec<Vec<Vec<ProcessedNode>>> = Vec::new();

    for elem in elements {
        match elem {
            ProcessedElement::Way(way) => {
                if way.nodes.len() < 2 {
                    continue;
                }
                if let Some(half) = over_water_half_width(way, scale) {
                    stamp_line(&mut over_water, &way.nodes, half, &map, xzbbox);
                    if is_ring_closed(&way.nodes) {
                        if let Some(ring) = clip_water_ring_to_bbox(&way.nodes, xzbbox) {
                            fill_rings(&mut over_water, &[ring], &map);
                        }
                    }
                    continue;
                }
                if squares.is_some() && is_extra_water_area(&way.tags) {
                    fill_closed(&mut enclosed, way, &map, xzbbox);
                }
                if is_fountain(&way.tags) {
                    fill_closed(&mut over_water, way, &map, xzbbox);
                }
                if is_water_area_way(way) {
                    if is_ring_closed(&way.nodes) {
                        if let Some(ring) = clip_water_ring_to_bbox(&way.nodes, xzbbox) {
                            fill_rings(&mut water_area, &[ring], &map);
                            any_area = true;
                        }
                    }
                } else if let Some(kind) = way.tags.get("waterway") {
                    if is_channel_waterway(kind) && !is_underground_waterway(&way.tags) {
                        let width = channels.width(kind, &way.tags);
                        let roads = channels.roads_at_grade;
                        stamp_channel(&mut water_line, &way.nodes, width, roads, &map, xzbbox);
                    }
                } else if let Some(half) = land_line_half_width(way, scale) {
                    stamp_line(&mut land, &way.nodes, half, &map, xzbbox);
                    if is_unpaved_land(&way.tags) {
                        fill_closed(&mut land, way, &map, xzbbox);
                    }
                    any_land = true;
                } else if (is_building(&way.tags) || is_unpaved_land(&way.tags))
                    && is_ring_closed(&way.nodes)
                {
                    if let Some(ring) = clip_water_ring_to_bbox(&way.nodes, xzbbox) {
                        fill_rings(&mut land, &[ring], &map);
                        any_land = true;
                    }
                } else if is_swimming_pool(&way.tags) && is_ring_closed(&way.nodes) {
                    if let Some(ring) = clip_water_ring_to_bbox(&way.nodes, xzbbox) {
                        pools.push(vec![ring]);
                    }
                }
            }
            ProcessedElement::Relation(rel) => {
                if is_swimming_pool(&rel.tags) {
                    let rings = relation_rings(rel, xzbbox);
                    if !rings.is_empty() {
                        pools.push(rings);
                    }
                    continue;
                }
                if squares.is_some() && is_extra_water_area(&rel.tags) {
                    fill_rings(&mut enclosed, &relation_rings(rel, xzbbox), &map);
                }
                let target = if is_dock(&rel.tags) {
                    &mut water_line
                } else if is_water_area_relation(rel) {
                    any_area = true;
                    &mut water_area
                } else if is_deck_structure(&rel.tags) || is_fountain(&rel.tags) {
                    &mut over_water
                } else if is_building(&rel.tags) || is_unpaved_land(&rel.tags) {
                    any_land = true;
                    &mut land
                } else {
                    continue;
                };
                let rings = relation_rings(rel, xzbbox);
                if !rings.is_empty() {
                    fill_rings(target, &rings, &map);
                }
            }
            _ => {}
        }
    }
    if !any_area && !any_land && pools.is_empty() {
        return;
    }

    let mut changes: Vec<(u32, u32, u8)> = Vec::new();
    let mut paved: Vec<u32> = Vec::new();
    if any_area || any_land {
        // A road stamped across a pier is not evidence of land under it.
        for (l, o) in land.iter_mut().zip(over_water.iter()) {
            *l &= !o;
        }
        drop(over_water);

        // Water within `band` steps of ESA land: the rim the classification may have got wrong.
        let mut dry: Vec<u64> = water.iter().map(|w| !w).collect();
        if let (Some(last), used @ 1..) = (dry.last_mut(), n % 64) {
            *last &= (1 << used) - 1;
        }
        let rim = dilate(&dry, &water, (width, height), band);
        // ESA can be out by more than the band, but a square drawn across a dock is no proof.
        let square_reach = squares
            .as_ref()
            .map(|_| dilate(&dry, &water, (width, height), 2 * band));
        drop(dry);
        // Water reachable from a mapped water area without leaving the water: the same body,
        // past the outline OSM drew for it. Walking over land instead would let a mapped lake
        // condemn a separate body across an isthmus.
        let past_outline = if any_area {
            dilate(&water_area, &water, (width, height), band)
        } else {
            vec![0u64; n.div_ceil(64)]
        };

        let radius = band + 2;
        for (w, &rim) in rim.iter().enumerate() {
            let mapped = water_area[w] | water_line[w];
            let on_square = match (&squares, &square_reach) {
                (Some(s), Some(reach)) => s[w] & (rim | (reach[w] & !enclosed[w])),
                _ => 0,
            };
            let mut cells = !mapped & (on_square | (rim & (past_outline[w] | land[w])));
            while cells != 0 {
                let bit = cells.trailing_zeros() as usize;
                let idx = w * 64 + bit;
                cells &= cells - 1;
                let (x, z) = (idx % width, idx / width);
                if on_square >> bit & 1 != 0 {
                    changes.push((x as u32, z as u32, LC_BUILT_UP));
                    paved.push(idx as u32);
                } else if let Some(c) = nearest_land_class(grid, width, height, x, z, radius) {
                    changes.push((x as u32, z as u32, c));
                }
            }
        }
    }
    // A building in a square and the paths off it rise with it.
    let lifted = match &terrain {
        Some(_) if !paved.is_empty() => {
            let mut changed = vec![0u64; n.div_ceil(64)];
            for &(x, z, _) in &changes {
                set_bit(&mut changed, z as usize * width + x as usize);
            }
            let mut seeds = vec![0u64; n.div_ceil(64)];
            for &i in &paved {
                set_bit(&mut seeds, i as usize);
            }
            let around = dilate(&seeds, &changed, (width, height), 2 * band);
            paved.extend((0..n).filter(|&i| get_bit(&around, i)).map(|i| i as u32));
            Some((paved, water_bits(grid, width, height)))
        }
        _ => None,
    };
    let keep = |idx: usize| get_bit(&water_area, idx) || get_bit(&water_line, idx);
    for rings in &pools {
        pool_changes(grid, rings, &map, keep, &mut changes);
    }
    if changes.is_empty() {
        return;
    }
    for &(x, z, c) in &changes {
        land_cover.grid[z as usize][x as usize] = c;
    }
    if let (Some((heights, blocks_per_meter)), Some((cells, was_water))) = (terrain, lifted) {
        refill_dropped(land_cover, heights, blocks_per_meter, &cells, &was_water);
    }
    eprintln!(
        "OSM land override: {} cells reclassified from ESA water to land",
        changes.len()
    );
    land_cover.water_distance = compute_water_distance(&land_cover.grid, width, height);
    land_cover.invalidate_water_blend_grid();
}

/// The rings of a paved square, cut to the area.
fn square_rings(elem: &ProcessedElement, xzbbox: &XZBBox) -> Vec<Vec<ProcessedNode>> {
    match elem {
        ProcessedElement::Way(way) if is_paved_square(&way.tags) && is_ring_closed(&way.nodes) => {
            let ring = clip_water_ring_to_bbox(&way.nodes, xzbbox);
            ring.into_iter().collect()
        }
        ProcessedElement::Relation(rel) if is_paved_square(&rel.tags) => {
            relation_rings(rel, xzbbox)
        }
        _ => Vec::new(),
    }
}

/// Cells of mapped squares and pedestrian areas with their outlines, less mapped water and decks.
pub(super) fn paved_squares(
    elements: &[ProcessedElement],
    map: &GridMap,
    xzbbox: &XZBBox,
    scale: f64,
    band: i32,
) -> Option<Vec<u64>> {
    let mut squares: Option<Vec<u64>> = None;
    let words = (map.width * map.height).div_ceil(64);
    // Outline that proves nothing alone: a deck's, and the cuts along the edge of the area.
    let mut doubtful: Option<Vec<u64>> = None;
    let mut found: Vec<&ProcessedElement> = Vec::new();
    for elem in elements {
        let rings = square_rings(elem, xzbbox);
        if !rings.is_empty() {
            found.push(elem);
            let bits = squares.get_or_insert_with(|| vec![0u64; words]);
            fill_rings(bits, &rings, map);
            for ring in &rings {
                stamp_line(bits, ring, 0, map, xzbbox);
                for cut in ring.windows(2).filter(|p| runs_along_edge(p, xzbbox)) {
                    let bits = doubtful.get_or_insert_with(|| vec![0u64; words]);
                    stamp_line(bits, cut, 0, map, xzbbox);
                }
            }
        }
    }
    let squares = squares.as_mut()?;
    let mut decks = mapped_water_areas(elements, map, xzbbox);
    let mut deck_lines = vec![0u64; words];
    for elem in elements {
        match elem {
            ProcessedElement::Way(way)
                if covers_square(&way.tags) && is_ring_closed(&way.nodes) =>
            {
                fill_closed(&mut decks, way, map, xzbbox);
                let bits = doubtful.get_or_insert_with(|| vec![0u64; words]);
                stamp_line(bits, &way.nodes, 0, map, xzbbox);
            }
            ProcessedElement::Way(way) if is_deck_line_in(way, squares, map, xzbbox) => {
                let half = over_water_half_width(way, scale).unwrap_or(2);
                stamp_line(&mut deck_lines, &way.nodes, half, map, xzbbox);
            }
            ProcessedElement::Relation(rel) if covers_square(&rel.tags) => {
                let rings = relation_rings(rel, xzbbox);
                fill_rings(&mut decks, &rings, map);
                let bits = doubtful.get_or_insert_with(|| vec![0u64; words]);
                for ring in &rings {
                    stamp_line(bits, ring, 0, map, xzbbox);
                }
            }
            _ => {}
        }
    }
    if deck_lines.iter().any(|&w| w != 0) {
        // The square on a deck is wider than its line.
        let around = dilate(&deck_lines, squares, (map.width, map.height), band);
        for ((d, l), a) in decks.iter_mut().zip(&deck_lines).zip(&around) {
            *d |= l | a;
        }
    }
    for (s, d) in squares.iter_mut().zip(&decks) {
        *s &= !d;
    }
    if let Some(doubtful) = doubtful {
        // Such outline stays only beside what is left inside the squares.
        let mut inside = vec![0u64; words];
        for elem in found {
            fill_rings(&mut inside, &square_rings(elem, xzbbox), map);
        }
        inside.iter_mut().zip(&decks).for_each(|(i, d)| *i &= !d);
        let beside = dilate(&inside, squares, (map.width, map.height), 1);
        for (w, s) in squares.iter_mut().enumerate() {
            *s &= !doubtful[w] | inside[w] | beside[w];
        }
    }
    Some(std::mem::take(squares))
}

/// Cells inside OSM's water areas.
pub(super) fn mapped_water_areas(
    elements: &[ProcessedElement],
    map: &GridMap,
    xzbbox: &XZBBox,
) -> Vec<u64> {
    let mut water = vec![0u64; (map.width * map.height).div_ceil(64)];
    for elem in elements {
        match elem {
            ProcessedElement::Way(way) if is_water_area_way(way) => {
                fill_closed(&mut water, way, map, xzbbox);
            }
            ProcessedElement::Relation(rel) if is_water_area_relation(rel) => {
                fill_rings(&mut water, &relation_rings(rel, xzbbox), map);
            }
            _ => {}
        }
    }
    water
}

fn is_paved_square(tags: &HashMap<String, String>) -> bool {
    let tag = |key: &str| tags.get(key).map(String::as_str);
    let square = tag("place") == Some("square")
        || (matches!(tag("highway"), Some("pedestrian" | "footway")) && is_highway_area(tags));
    let green = tags.contains_key("leisure")
        || tags.contains_key("natural")
        || matches!(
            tag("landuse"),
            Some("grass" | "meadow" | "village_green" | "recreation_ground" | "forest")
        );
    square
        && !green
        && is_land_area(tags)
        && !is_deck(tags)
        && !matches!(
            tag("surface"),
            Some(
                "unpaved"
                    | "gravel"
                    | "fine_gravel"
                    | "compacted"
                    | "pebblestone"
                    | "dirt"
                    | "earth"
                    | "ground"
                    | "soil"
                    | "mud"
                    | "sand"
                    | "grass"
                    | "woodchips"
            )
        )
}

/// ESA reads pale paving as bare ground, which by the water would be drawn as a beach.
fn pave_bare_ground(grid: &mut [Vec<u8>], squares: &[u64], width: usize) {
    for (z, row) in grid.iter_mut().enumerate() {
        for (x, class) in row.iter_mut().enumerate().take(width) {
            if *class == LC_BARE && get_bit(squares, z * width + x) {
                *class = LC_BUILT_UP;
            }
        }
    }
}

/// Land that is no paved square; those are held apart in `paved_squares`.
fn is_unpaved_land(tags: &HashMap<String, String>) -> bool {
    is_land_area(tags) && !is_deck(tags) && !is_paved_square(tags)
}

/// A paved area that may stand over water: a boardwalk, or one on a level of its own.
fn is_deck(tags: &HashMap<String, String>) -> bool {
    matches!(
        tags.get("surface").map(String::as_str),
        Some("wood" | "metal" | "metal_grid")
    ) || tags
        .get("layer")
        .is_some_and(|l| l.trim().parse::<f64>().is_ok_and(|l| l > 0.0))
}

fn is_fountain(tags: &HashMap<String, String>) -> bool {
    tags.get("amenity").map(String::as_str) == Some("fountain")
}

/// A pier or bridge drawn as a line, at least half of it inside a square: the square is its
/// deck. One that only lands on a square runs on outside it.
fn is_deck_line_in(way: &ProcessedWay, squares: &[u64], map: &GridMap, xzbbox: &XZBBox) -> bool {
    if over_water_half_width(way, 1.0).is_none()
        || way.tags.get("man_made").map(String::as_str) == Some("quay")
    {
        return false;
    }
    let in_square = |x: i32, z: i32| {
        let (gx, gz) = (map.gx(x).round(), map.gz(z).round());
        gx >= 0.0
            && gz >= 0.0
            && gx < map.width as f64
            && gz < map.height as f64
            && get_bit(squares, gz as usize * map.width + gx as usize)
    };
    // One the edge of the area cuts outside the square runs on there, however short it is here.
    let runs_on = |n: &ProcessedNode| on_edge(n, xzbbox) && !in_square(n.x, n.z);
    if way.nodes.first().is_some_and(runs_on) || way.nodes.last().is_some_and(runs_on) {
        return false;
    }
    let (mut inside, mut all) = (0usize, 0usize);
    for pair in way.nodes.windows(2) {
        for (x, _, z) in bresenham_line(pair[0].x, 0, pair[0].z, pair[1].x, 0, pair[1].z) {
            all += 1;
            inside += usize::from(in_square(x, z));
        }
    }
    inside > 0 && inside * 2 >= all
}

fn on_edge(n: &ProcessedNode, xzbbox: &XZBBox) -> bool {
    [xzbbox.min_x(), xzbbox.max_x()].contains(&n.x)
        || [xzbbox.min_z(), xzbbox.max_z()].contains(&n.z)
}

/// Whether two neighbouring points of an outline follow the edge of the area, as a cut does.
fn runs_along_edge(pair: &[ProcessedNode], xzbbox: &XZBBox) -> bool {
    let (a, b) = (&pair[0], &pair[1]);
    (a.x == b.x && [xzbbox.min_x(), xzbbox.max_x()].contains(&a.x))
        || (a.z == b.z && [xzbbox.min_z(), xzbbox.max_z()].contains(&a.z))
}

/// A bridge's outline, not the line of its road.
fn is_bridge_area(tags: &HashMap<String, String>) -> bool {
    let is = |key: &str, value: &str| tags.get(key).map(String::as_str) == Some(value);
    is("man_made", "bridge")
        || (tags.get("bridge").is_some_and(|v| v != "no")
            && (is("area", "yes")
                || is("type", "multipolygon")
                || tags.contains_key("area:highway")))
}

/// An outline inside which a square proves nothing: a deck, a bay, a basin, a fountain or a beach.
fn covers_square(tags: &HashMap<String, String>) -> bool {
    is_fountain(tags)
        || is_bridge_area(tags)
        || matches!(
            tags.get("natural").map(String::as_str),
            Some("bay" | "beach" | "sand")
        )
        || tags.get("landuse").map(String::as_str) == Some("basin")
        || (is_deck_structure(tags) && tags.get("area").map(String::as_str) != Some("no"))
}

/// A structure over water that is no quay, which is solid ground.
pub(super) fn is_deck_structure(tags: &HashMap<String, String>) -> bool {
    is_over_water_structure(tags) && tags.get("man_made").map(String::as_str) != Some("quay")
}

/// A dock mapped as nothing but one. It opens onto water often mapped by its coastline alone.
fn is_dock(tags: &HashMap<String, String>) -> bool {
    tags.get("waterway").map(String::as_str) == Some("dock") && !tags.contains_key("natural")
}

/// The band in grid cells. Sized in real metres so it holds at any scale and latitude.
pub(super) fn band_cells(cells_per_meter: f64) -> i32 {
    if !cells_per_meter.is_finite() || cells_per_meter <= 0.0 {
        return MIN_BAND_CELLS;
    }
    ((SHORE_BAND_M * cells_per_meter).round() as i64)
        .clamp(MIN_BAND_CELLS as i64, MAX_BAND_CELLS as i64) as i32
}

/// Cells within `band` 4-connected steps of a seed, expanding only through `pass` cells.
/// Seeds are excluded from the result.
pub(super) fn dilate(
    seed: &[u64],
    pass: &[u64],
    (width, height): (usize, usize),
    band: i32,
) -> Vec<u64> {
    let mut seen = seed.to_vec();
    let mut out = vec![0u64; seed.len()];
    let around = |idx: usize| {
        let (x, z) = (idx % width, idx / width);
        let around = [
            (x > 0).then(|| idx - 1),
            (x + 1 < width).then(|| idx + 1),
            (z > 0).then(|| idx - width),
            (z + 1 < height).then(|| idx + width),
        ];
        around.into_iter().flatten()
    };
    // Only a seed touching a passable cell can reach anything, so the rest stay out of the
    // frontier. On a mostly-land grid that is the shore rather than every cell.
    let mut frontier: Vec<u32> = Vec::new();
    for (w, &seeds) in seed.iter().enumerate().filter(|s| *s.1 != 0) {
        let near = [-1, 1, -(width as i64), width as i64]
            .iter()
            .fold(0, |near, by| near | bits_from(pass, w as i64 * 64 + by));
        let mut near = seeds & near;
        while near != 0 {
            let idx = w * 64 + near.trailing_zeros() as usize;
            near &= near - 1;
            if around(idx).any(|nb| get_bit(pass, nb)) {
                frontier.push(idx as u32);
            }
        }
    }
    let mut next: Vec<u32> = Vec::new();
    for _ in 0..band.max(0) {
        next.clear();
        for &idx in &frontier {
            for nb in around(idx as usize) {
                if !get_bit(&seen, nb) && get_bit(pass, nb) {
                    set_bit(&mut seen, nb);
                    set_bit(&mut out, nb);
                    next.push(nb as u32);
                }
            }
        }
        std::mem::swap(&mut frontier, &mut next);
        if frontier.is_empty() {
            break;
        }
    }
    out
}

/// The 64 cells of `mask` from cell `at` on, unset past either end.
fn bits_from(mask: &[u64], at: i64) -> u64 {
    let word = |w: i64| {
        let word = usize::try_from(w).ok().and_then(|w| mask.get(w));
        word.copied().unwrap_or(0)
    };
    let (w, shift) = (at.div_euclid(64), at.rem_euclid(64));
    match shift {
        0 => word(w),
        _ => word(w) >> shift | word(w + 1) << (64 - shift),
    }
}

/// One bit per cell that is water, row after row.
pub(super) fn water_bits(grid: &[Vec<u8>], width: usize, height: usize) -> Vec<u64> {
    let mut bits = vec![0u64; (width * height).div_ceil(64)];
    for (z, row) in grid.iter().take(height).enumerate() {
        for (x, _) in row
            .iter()
            .take(width)
            .enumerate()
            .filter(|c| *c.1 == LC_WATER)
        {
            set_bit(&mut bits, z * width + x);
        }
    }
    bits
}

pub(super) struct GridMap {
    pub(super) min_x: i32,
    pub(super) min_z: i32,
    pub(super) sx: f64,
    pub(super) sz: f64,
    pub(super) width: usize,
    pub(super) height: usize,
    /// Grid cell at the map's own (0, 0), for a window into the grid.
    pub(super) ox: f64,
    pub(super) oz: f64,
}

impl GridMap {
    pub(super) fn gx(&self, x: i32) -> f64 {
        (x - self.min_x) as f64 * self.sx - self.ox
    }
    pub(super) fn gz(&self, z: i32) -> f64 {
        (z - self.min_z) as f64 * self.sz - self.oz
    }
}

/// Turns ESA water under a pool and its coping back to land. ESA often reads a pool as a
/// pond, and the lake carve would then flood the basin. No shore band applies here: a
/// pool complex can be water far from any land.
fn pool_changes(
    grid: &[Vec<u8>],
    rings: &[Vec<ProcessedNode>],
    map: &GridMap,
    keep: impl Fn(usize) -> bool,
    out: &mut Vec<(u32, u32, u8)>,
) {
    let (width, height) = (map.width, map.height);
    // Plus one for the last outline row, which the even-odd fill leaves out.
    let margin = ((POOL_MARGIN_BLOCKS * map.sx.max(map.sz)).ceil() as i64).max(1) + 1;
    let (mut lo_x, mut hi_x, mut lo_z, mut hi_z) = (f64::MAX, f64::MIN, f64::MAX, f64::MIN);
    for node in rings.iter().flatten() {
        lo_x = lo_x.min(map.gx(node.x));
        hi_x = hi_x.max(map.gx(node.x));
        lo_z = lo_z.min(map.gz(node.z));
        hi_z = hi_z.max(map.gz(node.z));
    }
    if lo_x > hi_x {
        return;
    }
    let x0 = (lo_x.floor() as i64 - margin).max(0) as usize;
    let z0 = (lo_z.floor() as i64 - margin).max(0) as usize;
    let x1 = ((hi_x.ceil() as i64 + margin).min(width as i64 - 1)).max(0) as usize;
    let z1 = ((hi_z.ceil() as i64 + margin).min(height as i64 - 1)).max(0) as usize;
    if x0 > x1 || z0 > z1 {
        return;
    }
    let (lw, lh) = (x1 - x0 + 1, z1 - z0 + 1);
    if lw * lh > MAX_POOL_WINDOW_CELLS {
        return;
    }
    let window = GridMap {
        width: lw,
        height: lh,
        ox: x0 as f64,
        oz: z0 as f64,
        ..*map
    };
    let mut inside = vec![0u64; (lw * lh).div_ceil(64)];
    fill_rings(&mut inside, rings, &window);

    // A square of `margin` around the pool, one axis at a time.
    let m = margin as usize;
    let mut rows = vec![false; lw * lh];
    for lz in 0..lh {
        for lx in 0..lw {
            rows[lz * lw + lx] = (lx.saturating_sub(m)..=(lx + m).min(lw - 1))
                .any(|x| get_bit(&inside, lz * lw + x));
        }
    }
    let radius = (lw.max(lh) / 2 + m + 2).min(64) as i32;
    for lz in 0..lh {
        for lx in 0..lw {
            if !(lz.saturating_sub(m)..=(lz + m).min(lh - 1)).any(|z| rows[z * lw + lx]) {
                continue;
            }
            let (x, z) = (x0 + lx, z0 + lz);
            if grid[z][x] != LC_WATER || keep(z * width + x) {
                continue;
            }
            let class =
                nearest_land_class(grid, width, height, x, z, radius).unwrap_or(LC_BUILT_UP);
            out.push((x as u32, z as u32, class));
        }
    }
}

/// Even-odd scanline fill of rings given in world coordinates into a grid bitset.
/// Spans are inclusive, matching the fill in `osm_water_override`.
pub(super) fn fill_rings(bits: &mut [u64], rings: &[Vec<ProcessedNode>], map: &GridMap) {
    let (gw, gh) = (map.width, map.height);
    let mut rows: HashMap<usize, Vec<f64>> = HashMap::new();
    for ring in rings {
        let m = ring.len();
        if m < 3 {
            continue;
        }
        for i in 0..m {
            let a = &ring[i];
            let b = &ring[(i + 1) % m];
            let (ay, by) = (map.gz(a.z), map.gz(b.z));
            if ay == by {
                continue;
            }
            let (ax, bx) = (map.gx(a.x), map.gx(b.x));
            let (y_lo, y_hi) = if ay < by { (ay, by) } else { (by, ay) };
            let z_start = y_lo.ceil().max(0.0) as i64;
            let z_end = (y_hi.ceil() as i64).min(gh as i64);
            let mut z = z_start;
            while z < z_end {
                let t = (z as f64 - ay) / (by - ay);
                rows.entry(z as usize).or_default().push(ax + t * (bx - ax));
                z += 1;
            }
        }
    }
    for (z, xs) in rows.iter_mut() {
        xs.sort_unstable_by(|a, b| a.partial_cmp(b).unwrap());
        let mut i = 0;
        while i + 1 < xs.len() {
            let x_start = xs[i].ceil().max(0.0) as i64;
            let x_end = (xs[i + 1].floor() as i64).min(gw as i64 - 1);
            let mut x = x_start;
            while x <= x_end {
                set_bit(bits, z * gw + x as usize);
                x += 1;
            }
            i += 2;
        }
    }
}

/// Stamp the cells a channel `width` blocks wide draws (`channel_cells`) into a grid bitset.
pub(super) fn stamp_channel(
    bits: &mut [u64],
    nodes: &[ProcessedNode],
    width: i32,
    roads_at_grade: Option<&CoordinateBitmap>,
    map: &GridMap,
    xzbbox: &XZBBox,
) {
    let (w, h) = (map.width as i64, map.height as i64);
    let area = (
        xzbbox.min_x(),
        xzbbox.max_x(),
        xzbbox.min_z(),
        xzbbox.max_z(),
    );
    channel_cells(nodes, width, roads_at_grade, area, |x, z| {
        let gx = map.gx(x).round() as i64;
        let gz = map.gz(z).round() as i64;
        if gx >= 0 && gz >= 0 && gx < w && gz < h {
            set_bit(bits, gz as usize * map.width + gx as usize);
        }
    });
}

/// Stamp a polyline of the given half width (in world blocks) into a grid bitset.
pub(super) fn stamp_line(
    bits: &mut [u64],
    nodes: &[ProcessedNode],
    half_width: i32,
    map: &GridMap,
    xzbbox: &XZBBox,
) {
    let half_width = half_width.clamp(0, MAX_WATERWAY_WIDTH);
    let (w, h) = (map.width as i64, map.height as i64);
    for pair in nodes.windows(2) {
        let (x1, z1, x2, z2) = (pair[0].x, pair[0].z, pair[1].x, pair[1].z);
        if x1.max(x2).saturating_add(half_width) < xzbbox.min_x()
            || x1.min(x2).saturating_sub(half_width) > xzbbox.max_x()
            || z1.max(z2).saturating_add(half_width) < xzbbox.min_z()
            || z1.min(z2).saturating_sub(half_width) > xzbbox.max_z()
        {
            continue;
        }
        for (bx, _, bz) in bresenham_line(x1, 0, z1, x2, 0, z2) {
            for dz in -half_width..=half_width {
                for dx in -half_width..=half_width {
                    let gx = map.gx(bx.saturating_add(dx)).round() as i64;
                    let gz = map.gz(bz.saturating_add(dz)).round() as i64;
                    if gx >= 0 && gz >= 0 && gx < w && gz < h {
                        set_bit(bits, gz as usize * map.width + gx as usize);
                    }
                }
            }
        }
    }
}

pub(super) fn relation_rings(rel: &ProcessedRelation, xzbbox: &XZBBox) -> Vec<Vec<ProcessedNode>> {
    let mut outer: Vec<Vec<ProcessedNode>> = Vec::new();
    let mut inner: Vec<Vec<ProcessedNode>> = Vec::new();
    for member in &rel.members {
        if member.way.nodes.len() < 2 {
            continue;
        }
        match member.role {
            ProcessedMemberRole::Outer => outer.push(member.way.nodes.clone()),
            ProcessedMemberRole::Inner => inner.push(member.way.nodes.clone()),
            _ => {}
        }
    }
    crate::element_processing::merge_way_segments(&mut outer);
    crate::element_processing::merge_way_segments(&mut inner);
    outer
        .into_iter()
        .chain(inner)
        .filter(|r| is_ring_closed(r))
        .filter_map(|r| clip_water_ring_to_bbox(&r, xzbbox))
        .collect()
}

pub(super) fn is_ring_closed(nodes: &[ProcessedNode]) -> bool {
    if nodes.len() < 3 {
        return false;
    }
    let (first, last) = (&nodes[0], nodes.last().unwrap());
    first.id == last.id || ((first.x - last.x).abs() <= 1 && (first.z - last.z).abs() <= 1)
}

fn has_explicit_water_tag(tags: &HashMap<String, String>) -> bool {
    tags.get("water")
        .is_some_and(|v| !matches!(v.as_str(), "no" | "0" | "false"))
}

pub(super) fn is_water_area_way(way: &ProcessedWay) -> bool {
    let tags = &way.tags;
    matches!(tags.get("natural").map(String::as_str), Some("water"))
        || has_explicit_water_tag(tags)
        || matches!(tags.get("landuse").map(String::as_str), Some("reservoir"))
        || matches!(
            tags.get("waterway").map(String::as_str),
            Some("dock" | "riverbank")
        )
}

pub(super) fn is_water_area_relation(rel: &ProcessedRelation) -> bool {
    matches!(
        rel.tags.get("natural").map(String::as_str),
        Some("water" | "bay")
    ) || has_explicit_water_tag(&rel.tags)
        || matches!(
            rel.tags.get("landuse").map(String::as_str),
            Some("reservoir")
        )
        || matches!(
            rel.tags.get("waterway").map(String::as_str),
            Some("dock" | "riverbank")
        )
}

pub(super) fn is_building(tags: &HashMap<String, String>) -> bool {
    // The laser's sheds give no land: where one stands on water it is a boat.
    if tags.get("source").map(String::as_str) == Some("garden_detail") {
        return false;
    }
    tags.get("building")
        .is_some_and(|v| !matches!(v.as_str(), "no" | "0" | "false"))
        || tags.contains_key("building:part")
}

/// A structure OSM maps out over water to stand on: a pier, a wharf, a pontoon.
pub(crate) fn is_over_water_structure(tags: &HashMap<String, String>) -> bool {
    matches!(
        tags.get("man_made").map(String::as_str),
        Some("pier" | "breakwater" | "groyne" | "dolphin" | "quay")
    ) || tags.get("floating").map(String::as_str) == Some("yes")
}

/// Half width of a structure that carries ground out over water, so anything stamped on
/// it proves nothing about the shore.
pub(crate) fn over_water_half_width(way: &ProcessedWay, scale: f64) -> Option<i32> {
    let tags = &way.tags;
    if !(is_over_water_structure(tags) || is_bridge_way(way)) {
        return None;
    }
    let road = tags
        .get("highway")
        .map(|kind| highway_block_range(kind, tags, scale));
    Some(road.unwrap_or(2).max(2))
}

/// Half width of a road or rail line that only stands on land, or None for anything else.
pub(super) fn land_line_half_width(way: &ProcessedWay, scale: f64) -> Option<i32> {
    let tags = &way.tags;
    if tags
        .get("tunnel")
        .is_some_and(|v| !matches!(v.as_str(), "no" | "0" | "false"))
        || tags.get("area").map(String::as_str) == Some("yes")
        || tags.contains_key("man_made")
    {
        return None;
    }
    if let Some(kind) = tags.get("highway") {
        if matches!(kind.as_str(), "proposed" | "construction" | "raceway") {
            return None;
        }
        return Some(highway_block_range(kind, tags, scale).max(0));
    }
    if let Some(kind) = tags.get("railway") {
        if matches!(
            kind.as_str(),
            "rail" | "light_rail" | "tram" | "subway" | "narrow_gauge" | "monorail"
        ) && tags.get("location").map(String::as_str) != Some("underground")
        {
            return Some(1);
        }
    }
    None
}

#[inline(always)]
pub(super) fn get_bit(mask: &[u64], idx: usize) -> bool {
    (mask[idx >> 6] >> (idx & 63)) & 1 != 0
}

#[inline(always)]
pub(super) fn set_bit(mask: &mut [u64], idx: usize) {
    mask[idx >> 6] |= 1u64 << (idx & 63);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::land_cover::LC_GRASSLAND;
    use once_cell::sync::OnceCell;

    fn node(id: u64, x: i32, z: i32) -> ProcessedNode {
        ProcessedNode {
            id,
            tags: Default::default(),
            x,
            z,
        }
    }

    fn way(id: u64, nodes: Vec<ProcessedNode>, tags: &[(&str, &str)]) -> ProcessedElement {
        ProcessedElement::Way(ProcessedWay {
            id,
            nodes,
            tags: tags
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
        })
    }

    fn grid_from(f: impl Fn(usize, usize) -> u8) -> (LandCoverData, XZBBox) {
        let grid: Vec<Vec<u8>> = (0..60)
            .map(|z| (0..60).map(|x| f(x, z)).collect())
            .collect();
        let water_distance = compute_water_distance(&grid, 60, 60);
        let lc = LandCoverData {
            grid,
            water_distance,
            water_blend_cache: OnceCell::new(),
            beach_tiles: OnceCell::new(),
            inland_water: Default::default(),
            width: 60,
            height: 60,
            cells_per_meter: 1.0,
        };
        (lc, XZBBox::rect_from_min_max(0, 0, 59, 59).unwrap())
    }

    /// 60x60 grid over a 60x60 world; water for x >= 30, land west of it.
    fn coast() -> (LandCoverData, XZBBox) {
        grid_from(|x, _| if x >= 30 { LC_WATER } else { LC_GRASSLAND })
    }

    fn run(lc: &mut LandCoverData, bbox: &XZBBox, elements: &[ProcessedElement]) {
        apply_osm_land_override(
            lc,
            None,
            60,
            60,
            elements,
            bbox,
            1.0,
            ChannelShape::default(),
        );
    }

    #[test]
    fn road_along_the_shore_reclaims_water_under_it() {
        let (mut lc, bbox) = coast();
        let elements = vec![way(
            1,
            vec![node(1, 32, 0), node(2, 32, 59)],
            &[("highway", "footway")],
        )];
        run(&mut lc, &bbox, &elements);
        assert_eq!(lc.grid[30][32], LC_GRASSLAND);
        assert_eq!(lc.grid[30][50], LC_WATER);
    }

    #[test]
    fn water_area_boundary_trims_the_esa_rim() {
        let (mut lc, bbox) = coast();
        let ring = vec![
            node(1, 34, -5),
            node(2, 80, -5),
            node(3, 80, 65),
            node(4, 34, 65),
            node(1, 34, -5),
        ];
        let elements = vec![way(2, ring, &[("natural", "water")])];
        run(&mut lc, &bbox, &elements);
        for (x, &cell) in lc.grid[30].iter().enumerate().take(34).skip(30) {
            assert_ne!(cell, LC_WATER, "x={x} should be land");
        }
        for (x, &cell) in lc.grid[30].iter().enumerate().take(60).skip(34) {
            assert_eq!(cell, LC_WATER, "x={x} should stay water");
        }
    }

    #[test]
    fn a_waterway_centreline_never_defines_the_shore() {
        // ESA sees a 20 cell wide river, OSM maps only its centreline. The banks must not
        // close in to the tagged channel width.
        let (mut lc, bbox) = grid_from(|x, _| {
            if (20..40).contains(&x) {
                LC_WATER
            } else {
                LC_GRASSLAND
            }
        });
        let elements = vec![way(
            3,
            vec![node(1, 30, 0), node(2, 30, 59)],
            &[("waterway", "stream")],
        )];
        run(&mut lc, &bbox, &elements);
        for (x, &cell) in lc.grid[30].iter().enumerate().take(40).skip(20) {
            assert_eq!(cell, LC_WATER, "x={x} should stay water");
        }
    }

    #[test]
    fn a_mapped_pond_does_not_condemn_water_across_land() {
        // Two bodies separated by land. Only the mapped one may lose its rim.
        let (mut lc, bbox) = grid_from(|x, _| {
            if (5..15).contains(&x) || (40..55).contains(&x) {
                LC_WATER
            } else {
                LC_GRASSLAND
            }
        });
        let ring = vec![
            node(1, 7, 5),
            node(2, 13, 5),
            node(3, 13, 55),
            node(4, 7, 55),
            node(1, 7, 5),
        ];
        let elements = vec![way(4, ring, &[("natural", "water")])];
        run(&mut lc, &bbox, &elements);
        for (x, &cell) in lc.grid[30].iter().enumerate().take(55).skip(40) {
            assert_eq!(cell, LC_WATER, "unmapped body at x={x} was trimmed");
        }
    }

    #[test]
    fn esa_water_on_a_pool_goes_back_to_land() {
        // ESA reads a pool as a small pond, a little wider than the pool.
        let (mut lc, bbox) = grid_from(|x, z| {
            if (18..32).contains(&x) && (18..28).contains(&z) {
                LC_WATER
            } else {
                LC_GRASSLAND
            }
        });
        let ring = vec![
            node(1, 20, 20),
            node(2, 29, 20),
            node(3, 29, 25),
            node(4, 20, 25),
            node(1, 20, 20),
        ];
        run(
            &mut lc,
            &bbox,
            &[way(5, ring, &[("leisure", "swimming_pool")])],
        );
        for (x, &cell) in lc.grid[22].iter().enumerate().take(32).skip(18) {
            assert_eq!(cell, LC_GRASSLAND, "x={x} still water");
        }
        for (z, row) in lc.grid.iter().enumerate().take(28).skip(18) {
            assert_eq!(row[19], LC_GRASSLAND, "coping cell z={z} still water");
        }
    }

    #[test]
    fn a_pool_complex_far_from_land_goes_back_to_land_whole() {
        // One ESA blob 50 cells wide, farther than the shore band from any land.
        let (mut lc, bbox) = grid_from(|x, z| {
            if (5..55).contains(&x) && (5..55).contains(&z) {
                LC_WATER
            } else {
                LC_GRASSLAND
            }
        });
        let ring = vec![
            node(1, 8, 8),
            node(2, 51, 8),
            node(3, 51, 51),
            node(4, 8, 51),
            node(1, 8, 8),
        ];
        run(
            &mut lc,
            &bbox,
            &[way(6, ring, &[("leisure", "swimming_pool")])],
        );
        assert_ne!(lc.grid[30][30], LC_WATER, "the middle stayed water");
        assert_ne!(lc.grid[30][7], LC_WATER, "the coping stayed water");
    }

    #[test]
    fn a_pool_inside_a_mapped_lake_leaves_the_lake_alone() {
        let (mut lc, bbox) = coast();
        let lake = vec![
            node(1, 30, -5),
            node(2, 80, -5),
            node(3, 80, 65),
            node(4, 30, 65),
            node(1, 30, -5),
        ];
        let pool = vec![
            node(5, 40, 20),
            node(6, 50, 20),
            node(7, 50, 30),
            node(8, 40, 30),
            node(5, 40, 20),
        ];
        run(
            &mut lc,
            &bbox,
            &[
                way(7, lake, &[("natural", "water")]),
                way(8, pool, &[("leisure", "swimming_pool")]),
            ],
        );
        assert_eq!(lc.grid[25][45], LC_WATER);
    }

    #[test]
    fn piers_and_bridges_are_not_land() {
        let (mut lc, bbox) = coast();
        let elements = vec![
            way(
                5,
                vec![node(1, 32, 10), node(2, 32, 20)],
                &[("highway", "footway"), ("bridge", "yes")],
            ),
            way(
                6,
                vec![node(3, 34, 30), node(4, 34, 40)],
                &[("man_made", "pier")],
            ),
            // The footway drawn on top of that pier shares its geometry.
            way(
                7,
                vec![node(5, 34, 30), node(6, 34, 40)],
                &[("highway", "footway")],
            ),
        ];
        run(&mut lc, &bbox, &elements);
        assert_eq!(lc.grid[15][32], LC_WATER, "bridge deck became land");
        assert_eq!(lc.grid[35][34], LC_WATER, "pier became land");
    }

    #[test]
    fn open_water_far_from_shore_is_never_trimmed() {
        let (mut lc, bbox) = coast();
        let ring = vec![
            node(1, 0, 0),
            node(2, 59, 0),
            node(3, 59, 59),
            node(4, 0, 59),
            node(1, 0, 0),
        ];
        let elements = vec![way(8, ring, &[("building", "yes")])];
        run(&mut lc, &bbox, &elements);
        assert_ne!(lc.grid[30][31], LC_WATER);
        assert_eq!(lc.grid[30][50], LC_WATER);
    }

    #[test]
    fn an_absurd_width_tag_is_clamped() {
        let (mut lc, bbox) = coast();
        let elements = vec![way(
            9,
            vec![node(1, 32, 0), node(2, 32, 59)],
            &[("waterway", "river"), ("width", "999999999")],
        )];
        run(&mut lc, &bbox, &elements);
        assert_eq!(lc.grid[30][50], LC_WATER);
    }

    fn outline(first: u64, x0: i32, z0: i32, x1: i32, z1: i32) -> Vec<ProcessedNode> {
        vec![
            node(first, x0, z0),
            node(first + 1, x1, z0),
            node(first + 2, x1, z1),
            node(first + 3, x0, z1),
            node(first, x0, z0),
        ]
    }

    /// A closed way.
    fn area(
        id: u64,
        (x0, z0, x1, z1): (i32, i32, i32, i32),
        tags: &[(&str, &str)],
    ) -> ProcessedElement {
        way(id, outline(id * 10, x0, z0, x1, z1), tags)
    }

    /// A multipolygon with one hole.
    fn multipolygon(
        outer: Vec<ProcessedNode>,
        inner: Vec<ProcessedNode>,
        tags: &[(&str, &str)],
    ) -> ProcessedElement {
        let member = |id, nodes, role| crate::osm_parser::ProcessedMember {
            role,
            way: std::sync::Arc::new(ProcessedWay {
                id,
                nodes,
                tags: HashMap::new(),
            }),
        };
        let mut tags: HashMap<String, String> = tags
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        tags.insert("type".to_string(), "multipolygon".to_string());
        ProcessedElement::Relation(ProcessedRelation {
            id: 100,
            tags,
            members: vec![
                member(101, outer, ProcessedMemberRole::Outer),
                member(102, inner, ProcessedMemberRole::Inner),
            ],
        })
    }

    #[test]
    fn a_waterfront_square_is_dry_paving_up_to_its_edge() {
        // ESA: bare ground, then sea from x = 30. The square reaches x = 50, past the shore band.
        let sea = |x: usize| if x >= 30 { LC_WATER } else { LC_BARE };
        for tags in [
            &[("highway", "pedestrian")][..],
            &[("highway", "pedestrian"), ("area", "yes")],
            &[("place", "square")],
        ] {
            let (mut lc, bbox) = grid_from(|x, _| sea(x));
            let square = multipolygon(outline(1, 10, 10, 50, 50), outline(5, 32, 20, 36, 26), tags);
            run(&mut lc, &bbox, &[square]);
            for (x, &class) in lc.grid[40].iter().enumerate().take(50).skip(11) {
                assert_eq!(class, LC_BUILT_UP, "{tags:?} x={x}");
            }
            assert_eq!(lc.grid[40][52], LC_WATER, "{tags:?} the sea past the edge");
            assert_eq!(lc.grid[23][34], LC_WATER, "{tags:?} the hole");
            assert_eq!(lc.grid[40][5], LC_BARE, "{tags:?} ground beside the square");
        }
    }

    const PLAZA: &[(&str, &str)] = &[("highway", "pedestrian"), ("area", "yes")];

    #[test]
    fn a_pier_in_a_square_stays_over_water_and_a_quay_line_cuts_nothing() {
        let (mut lc, bbox) = coast();
        let deck = [("highway", "pedestrian"), ("man_made", "pier")];
        let quay = way(
            3,
            vec![node(90, 38, 10), node(91, 38, 50)],
            &[("man_made", "quay")],
        );
        let elements = vec![
            multipolygon(
                outline(1, 33, 10, 45, 20),
                outline(5, 40, 14, 41, 15),
                &deck,
            ),
            area(9, (25, 10, 40, 50), PLAZA),
            quay,
        ];
        run(&mut lc, &bbox, &elements);
        assert_eq!(lc.grid[15][35], LC_WATER, "the pier became land");
        for x in 30..=40 {
            assert_eq!(lc.grid[40][x], LC_BUILT_UP, "x={x}");
            assert_eq!(lc.grid[50][x], LC_BUILT_UP, "the last row, x={x}");
        }
        assert_eq!(lc.grid[51][38], LC_WATER);
    }

    #[test]
    fn a_square_the_edge_of_the_area_cuts_closes_no_basin_in_it() {
        // A quay around three sides of a basin that runs on past the last row.
        let basin = |x: usize, z: usize| (21..40).contains(&x) && z > 20;
        let corners = [
            (10, 10),
            (50, 10),
            (50, 80),
            (40, 80),
            (40, 20),
            (20, 20),
            (20, 80),
            (10, 80),
            (10, 10),
        ];
        let ring = corners.iter().enumerate();
        let ring = ring.map(|(i, &(x, z))| node(i as u64 % 8, x, z)).collect();
        let (mut lc, bbox) = grid_from(|x, z| if basin(x, z) { LC_WATER } else { LC_BARE });
        run(&mut lc, &bbox, &[way(1, ring, PLAZA)]);
        for z in [30, 58, 59] {
            assert_eq!(lc.grid[z][30], LC_WATER, "the basin, z={z}");
            assert_eq!(lc.grid[z][15], LC_BUILT_UP, "the quay, z={z}");
            assert_eq!(lc.grid[z][45], LC_BUILT_UP, "the quay, z={z}");
        }
    }

    #[test]
    fn a_square_on_a_pier_of_its_outline_leaves_no_rim_and_one_beside_a_pier_no_gap() {
        let pier = |at| area(2, at, &[("man_made", "pier")]);
        let (mut lc, bbox) = coast();
        let at = (31, 10, 45, 30);
        run(&mut lc, &bbox, &[area(1, at, PLAZA), pier(at)]);
        for row in &lc.grid[9..32] {
            assert!(row[30..47].iter().all(|&c| c == LC_WATER), "{row:?}");
        }
        let (mut lc, bbox) = coast();
        let square = area(1, (10, 30, 45, 50), PLAZA);
        run(&mut lc, &bbox, &[square, pier((34, 5, 40, 30))]);
        let row = &lc.grid[30];
        assert!(row[30..=45].iter().all(|&c| c == LC_BUILT_UP), "{row:?}");
        assert_eq!(lc.grid[29][37], LC_WATER);
    }

    #[test]
    fn a_bridge_cut_beside_a_square_is_no_deck_of_it() {
        // Half of what the area holds of the bridge lies in the square; it runs on outside.
        let (mut lc, bbox) = coast();
        let bridge = way(
            2,
            vec![node(90, 40, 30), node(91, 59, 30)],
            &[("highway", "footway"), ("bridge", "yes")],
        );
        run(&mut lc, &bbox, &[area(1, (10, 10, 50, 50), PLAZA), bridge]);
        assert_eq!(lc.grid[25][45], LC_BUILT_UP);
    }

    #[test]
    fn a_road_on_a_quay_mapped_as_a_multipolygon_is_land() {
        let road = way(
            1,
            vec![node(90, 33, 0), node(91, 33, 59)],
            &[("highway", "residential")],
        );
        let quay = multipolygon(
            outline(1, 25, 0, 40, 59),
            outline(5, 27, 2, 28, 3),
            &[("man_made", "quay")],
        );
        let (mut lc, bbox) = coast();
        run(&mut lc, &bbox, &[road, quay]);
        assert_ne!(lc.grid[30][33], LC_WATER);
    }

    #[test]
    fn a_dock_mapped_as_a_multipolygon_stays_open_to_the_sea() {
        // Quays on both sides of a dock, and the sea past its mouth at x = 40.
        let water = |x: usize, z: usize| x > 40 || (x > 10 && (20..40).contains(&z));
        let (mut lc, bbox) = grid_from(|x, z| if water(x, z) { LC_WATER } else { LC_BUILT_UP });
        let dock = multipolygon(
            outline(1, 11, 20, 40, 39),
            outline(5, 20, 25, 21, 26),
            &[("waterway", "dock")],
        );
        run(&mut lc, &bbox, &[dock]);
        for x in [35, 41, 45, 50] {
            assert_eq!(lc.grid[30][x], LC_WATER, "x={x}");
        }
    }

    #[test]
    fn a_mapped_beach_under_a_square_stays_sand() {
        let (mut lc, bbox) = grid_from(|_, _| LC_BARE);
        let beach = area(2, (30, 5, 59, 55), &[("natural", "beach")]);
        run(&mut lc, &bbox, &[area(1, (10, 10, 45, 50), PLAZA), beach]);
        assert_eq!(lc.grid[30][20], LC_BUILT_UP);
        assert_eq!(lc.grid[30][29], LC_BUILT_UP);
        assert_eq!(lc.grid[30][40], LC_BARE);
    }

    #[test]
    fn a_square_under_a_cliff_stands_at_a_quays_height() {
        let (mut lc, bbox) = coast();
        let row = |x: usize| if x >= 30 { 0.0 } else { 25.0 };
        let mut heights: Vec<Vec<f32>> = vec![(0..60).map(row).collect(); 60];
        apply_osm_land_override(
            &mut lc,
            Some((&mut heights, 1.0)),
            60,
            60,
            &[area(1, (20, 0, 42, 59), PLAZA)],
            &bbox,
            1.0,
            ChannelShape::default(),
        );
        assert_eq!(lc.grid[30][36], LC_BUILT_UP);
        assert!(
            (1.0..=8.0).contains(&heights[30][36]),
            "{}",
            heights[30][36]
        );
        assert_eq!((heights[30][20], heights[30][50]), (25.0, 0.0));
    }

    #[test]
    fn a_square_closed_without_area_yes_is_filled() {
        let (mut lc, bbox) = coast();
        let tags = [("highway", "pedestrian"), ("place", "square")];
        run(&mut lc, &bbox, &[area(1, (10, 5, 55, 55), &tags)]);
        assert_eq!(lc.grid[30][50], LC_BUILT_UP);
    }

    #[test]
    fn a_square_across_a_dock_stops_short_of_its_middle() {
        let wide = |x: usize, _| if x >= 10 { LC_WATER } else { LC_BUILT_UP };
        let square = || area(1, (2, 5, 57, 55), &[("place", "square")]);
        let (mut lc, bbox) = grid_from(wide);
        run(&mut lc, &bbox, &[square()]);
        assert_eq!(lc.grid[30][35], LC_BUILT_UP);
        assert_eq!(lc.grid[30][45], LC_WATER, "past twice the band");

        let (mut lc, bbox) = grid_from(wide);
        let marina = area(2, (5, 0, 59, 59), &[("leisure", "marina")]);
        run(&mut lc, &bbox, &[square(), marina]);
        assert_eq!(lc.grid[30][20], LC_BUILT_UP);
        assert_eq!(lc.grid[30][30], LC_WATER, "a marina past the band");

        let (mut lc, bbox) = grid_from(wide);
        let basin = area(2, (12, 20, 20, 40), &[("landuse", "basin")]);
        run(&mut lc, &bbox, &[square(), basin]);
        assert_eq!(lc.grid[30][15], LC_WATER, "a basin in the square");
    }

    #[test]
    fn decks_and_construction_are_no_land_and_green_or_sandy_squares_no_paving() {
        for tags in [
            &[("highway", "construction"), ("area", "yes")][..],
            &[
                ("highway", "pedestrian"),
                ("area", "yes"),
                ("surface", "wood"),
            ],
            &[("highway", "pedestrian"), ("area", "yes"), ("layer", "1")],
            &[("amenity", "parking"), ("layer", "1")],
        ] {
            let (mut lc, bbox) = coast();
            run(&mut lc, &bbox, &[area(1, (10, 10, 50, 50), tags)]);
            assert_eq!(lc.grid[30][33], LC_WATER, "{tags:?}");
        }
        for tags in [
            &[("place", "square"), ("surface", "sand")][..],
            &[("place", "square"), ("leisure", "park")],
            &[("place", "square"), ("landuse", "grass")],
        ] {
            let (mut lc, bbox) = grid_from(|_, _| LC_BARE);
            run(&mut lc, &bbox, &[area(1, (10, 10, 40, 50), tags)]);
            assert_eq!(lc.grid[30][30], LC_BARE, "{tags:?}");
        }
    }

    #[test]
    fn paving_over_leveled_water_gets_the_ground_around_it_back() {
        // A strip of water at level 0 across ground at 4, bent toward it as the coastal pull does.
        let strip = |x: usize| (28..34).contains(&x);
        let (mut lc, bbox) = grid_from(|x, _| if strip(x) { LC_WATER } else { LC_BUILT_UP });
        let mut heights: Vec<Vec<f32>> = (0..60)
            .map(|_| {
                (0..60usize)
                    .map(|x| {
                        let d = if strip(x) {
                            0
                        } else {
                            x.abs_diff(28).min(x.abs_diff(33))
                        };
                        4.0 * (d as f32 / 25.0).min(1.0)
                    })
                    .collect()
            })
            .collect();
        apply_osm_land_override(
            &mut lc,
            Some((&mut heights, 1.0)),
            60,
            60,
            &[area(1, (5, 0, 59, 59), PLAZA)],
            &bbox,
            1.0,
            ChannelShape::default(),
        );
        assert_eq!(lc.grid[30][30], LC_BUILT_UP);
        assert!(heights[30][30] > 3.0, "still sunk at {}", heights[30][30]);
    }

    #[test]
    fn a_footbridge_landing_on_a_quay_square_leaves_its_paving() {
        // Sea from x = 30, the square on ESA's bare ground and water, the bridge off its edge.
        let (mut lc, bbox) = grid_from(|x, _| if x >= 30 { LC_WATER } else { LC_BARE });
        let bridge = way(
            2,
            vec![node(90, 30, 30), node(91, 59, 30)],
            &[("highway", "footway"), ("bridge", "yes")],
        );
        // A mapped river under the square's last cells, which ESA reads as the bridge.
        let river = area(3, (38, 0, 59, 59), &[("natural", "water")]);
        let elements = [area(1, (5, 5, 40, 55), PLAZA), bridge, river];
        run(&mut lc, &bbox, &elements);
        lc.grid[30][39] = LC_BUILT_UP;
        let mut heights = vec![vec![0f32; 60]; 60];
        crate::land_cover::bridge_repair::apply_bridge_land_cover_repair(
            &mut lc,
            &mut heights,
            60,
            60,
            &elements,
            &bbox,
            1.0,
        );
        for (x, &class) in lc.grid[30].iter().enumerate().take(37).skip(20) {
            assert_eq!(class, LC_BUILT_UP, "x={x}");
        }
        assert_eq!(lc.grid[30][39], LC_WATER, "mapped water under the bridge");
    }

    #[test]
    fn a_square_on_a_bridge_or_a_pier_line_leaves_the_water_under_it() {
        let line = |tags: &[(&str, &str)]| way(2, vec![node(90, 28, 25), node(91, 56, 25)], tags);
        for deck in [
            area(2, (28, 18, 58, 32), &[("man_made", "bridge")]),
            area(2, (28, 18, 58, 32), &[("bridge", "yes"), ("area", "yes")]),
            line(&[("man_made", "pier")]),
            line(&[("highway", "footway"), ("bridge", "yes")]),
        ] {
            let (mut lc, bbox) = coast();
            run(
                &mut lc,
                &bbox,
                &[area(1, (25, 19, 55, 31), PLAZA), deck.clone()],
            );
            for (x, z) in [(31, 25), (33, 20), (40, 30), (50, 25)] {
                assert_eq!(lc.grid[z][x], LC_WATER, "{:?} ({x}, {z})", deck.tags());
            }
        }
    }

    #[test]
    fn docks_and_bays_keep_their_water_as_ways_and_as_relations() {
        let hole = || outline(50, 52, 52, 54, 54);
        for tags in [
            &[("waterway", "dock")][..],
            &[("waterway", "riverbank")],
            &[("natural", "bay")],
        ] {
            for water in [
                area(2, (30, 0, 59, 59), tags),
                multipolygon(outline(20, 30, 0, 59, 59), hole(), tags),
            ] {
                let (mut lc, bbox) = coast();
                run(&mut lc, &bbox, &[area(1, (10, 10, 45, 50), PLAZA), water]);
                for x in [31, 40] {
                    assert_eq!(lc.grid[30][x], LC_WATER, "{tags:?} x={x}");
                }
            }
        }
    }

    #[test]
    fn bridge_water_does_not_pass_a_square_onto_the_bank_behind_it() {
        // The bank ends at x = 25, a narrow square lines it, the sea starts at x = 30.
        let (mut lc, bbox) = coast();
        let bridge = way(
            2,
            vec![node(90, 15, 30), node(91, 59, 30)],
            &[("highway", "footway"), ("bridge", "yes")],
        );
        for row in lc.grid.iter_mut() {
            row[..30].fill(LC_BUILT_UP);
        }
        let elements = [area(1, (26, 0, 29, 59), PLAZA), bridge];
        let mut heights = vec![vec![0f32; 60]; 60];
        crate::land_cover::bridge_repair::apply_bridge_land_cover_repair(
            &mut lc,
            &mut heights,
            60,
            60,
            &elements,
            &bbox,
            1.0,
        );
        for (x, &class) in lc.grid[30].iter().enumerate().take(30).skip(10) {
            assert_eq!(class, LC_BUILT_UP, "x={x}");
        }
    }

    #[test]
    fn a_mapped_river_under_a_bridge_stays_water_beside_a_square() {
        // ESA reads the bridge as a built-up strip across the river from x = 20.
        let (mut lc, bbox) = grid_from(|x, z| {
            if x >= 20 && !(24..=36).contains(&z) {
                LC_WATER
            } else {
                LC_BUILT_UP
            }
        });
        let bridge = way(
            2,
            vec![node(90, 19, 30), node(91, 59, 30)],
            &[("highway", "footway"), ("bridge", "yes")],
        );
        let river = area(3, (20, 0, 59, 59), &[("natural", "water")]);
        let elements = [area(1, (0, 0, 19, 59), PLAZA), bridge, river];
        let mut heights = vec![vec![0f32; 60]; 60];
        crate::land_cover::bridge_repair::apply_bridge_land_cover_repair(
            &mut lc,
            &mut heights,
            60,
            60,
            &elements,
            &bbox,
            1.0,
        );
        assert_eq!(lc.grid[30][18], LC_BUILT_UP);
        for (x, &class) in lc.grid[30].iter().enumerate().take(59).skip(21) {
            assert_eq!(class, LC_WATER, "x={x}");
        }
    }

    #[test]
    fn a_fountain_on_a_square_keeps_its_water() {
        let (mut lc, bbox) = grid_from(|x, z| {
            if (20..30).contains(&x) && (20..30).contains(&z) {
                LC_WATER
            } else {
                LC_BUILT_UP
            }
        });
        let elements = vec![
            way(11, outline(1, 5, 5, 55, 55), &[("place", "square")]),
            way(12, outline(5, 20, 20, 26, 29), &[("amenity", "fountain")]),
        ];
        run(&mut lc, &bbox, &elements);
        assert_eq!(lc.grid[25][23], LC_WATER);
        assert_eq!(lc.grid[25][28], LC_BUILT_UP);
    }
}
