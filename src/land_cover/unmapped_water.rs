//! ESA reads the shadows of towers as water. Water no OSM water accounts for goes back to
//! land where OSM maps streets and buildings over it, and the ground under it is refilled.
use std::collections::{HashMap, VecDeque};

use crate::clipping::clip_water_ring_to_bbox;
use crate::coordinate_system::cartesian::XZBBox;
use crate::element_processing::waterways::{
    is_channel_waterway, is_underground_waterway, ChannelShape,
};
use crate::land_cover::osm_land_override::{
    band_cells, dilate, fill_rings, get_bit, is_building, is_ring_closed, is_water_area_relation,
    is_water_area_way, land_line_half_width, over_water_half_width, relation_rings, set_bit,
    stamp_channel, stamp_line, GridMap,
};
use crate::land_cover::{compute_water_distance, LandCoverData, LC_BUILT_UP, LC_WATER};
use crate::osm_parser::{ProcessedElement, ProcessedWay};

/// Share of a region under OSM roads and buildings from which it is land.
const MIN_LAND_SHARE: f64 = 0.3;

/// A region past this size needs half of it under land: a basin cut off from the sea can be
/// this big, a tower's shadow seldom is.
const LARGE_REGION_M2: f64 = 5_000.0;
const LARGE_LAND_SHARE: f64 = 0.5;

/// No tower's shadow is this big.
const MAX_REGION_M2: f64 = 50_000.0;

/// Rounds of relaxation the refilled ground gets at most.
const MAX_RELAX_ROUNDS: usize = 2_000;

/// Largest change in a round, in blocks, at which the refilled ground has settled.
const RELAX_TOLERANCE: f32 = 0.01;

/// Turns water ESA alone sees back to land where OSM maps land over it, and returns the cells.
/// `terrain`, the heights on the land cover's grid and their blocks per metre, gets back the
/// ground the leveling took. Run it while the land cover holds only the water the leveling left.
#[allow(clippy::too_many_arguments)]
pub fn drop_unmapped_water(
    land_cover: &mut LandCoverData,
    terrain: Option<(&mut [Vec<f32>], f64)>,
    world_width: usize,
    world_height: usize,
    elements: &[ProcessedElement],
    xzbbox: &XZBBox,
    scale: f64,
    channels: ChannelShape,
) -> usize {
    let (width, height) = (land_cover.width, land_cover.height);
    if width < 2 || height < 2 || world_width < 2 || world_height < 2 {
        return 0;
    }
    let n = width * height;
    let words = n.div_ceil(64);
    let grid = &land_cover.grid;
    let is_water = |i: usize| grid[i / width][i % width] == LC_WATER;
    if !(0..n).any(is_water) {
        return 0;
    }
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

    let (areas, lines) = mapped_water(elements, &map, xzbbox, channels);
    let band = band_cells(land_cover.cells_per_meter);
    let near_area = dilate(n, width, height, band, |i| get_bit(&areas, i), is_water);
    let near_line = dilate(n, width, height, band, |i| get_bit(&lines, i), is_water);
    let by_area = |i: usize| get_bit(&areas, i) || get_bit(&near_area, i);
    let by_line = |i: usize| get_bit(&lines, i) || get_bit(&near_line, i);
    let unmapped = |i: usize| is_water(i) && !by_area(i) && !by_line(i);
    // The channel's own cells count before the water override has drawn them in.
    let by_line_only = |i: usize| (is_water(i) || get_bit(&lines, i)) && !by_area(i) && by_line(i);
    if !(0..n).any(unmapped) {
        return 0;
    }
    let land = mapped_land(elements, &map, xzbbox, scale);
    let cell_m2 = land_cover.cells_per_meter * land_cover.cells_per_meter;

    let mut seen = vec![0u64; words];
    let mut drop_cells: Vec<u32> = Vec::new();
    let mut dropped_regions = 0usize;
    for start in 0..n {
        if get_bit(&seen, start) || !unmapped(start) {
            continue;
        }
        let part = flood(
            start,
            &mut seen,
            (width, height),
            &land,
            unmapped,
            by_line_only,
        );
        // Water at the edge of the area may go on past it, and a centreline only guesses how
        // wide its channel is, so the water past it may be the channel's own.
        if part.on_edge || part.by_channel {
            continue;
        }
        let area_m2 = part.cells.len() as f64 / cell_m2;
        let share = if area_m2 > LARGE_REGION_M2 {
            LARGE_LAND_SHARE
        } else {
            MIN_LAND_SHARE
        };
        if area_m2 <= MAX_REGION_M2 && part.on_land as f64 >= share * part.cells.len() as f64 {
            dropped_regions += 1;
            drop_cells.extend_from_slice(&part.cells);
        }
    }
    if drop_cells.is_empty() {
        return 0;
    }

    let mut was_water = vec![0u64; words];
    for i in (0..n).filter(|&i| is_water(i)) {
        set_bit(&mut was_water, i);
    }
    let mut dropped = vec![0u64; words];
    for &i in &drop_cells {
        set_bit(&mut dropped, i as usize);
    }
    take_nearest_land_class(&mut land_cover.grid, &drop_cells, &dropped, width, height);
    // The inland mark spreads from mapped water through the water joined to it.
    for &i in &drop_cells {
        land_cover
            .inland_water
            .clear(i as usize % width, i as usize / width);
    }
    if let Some((heights, blocks_per_meter)) = terrain {
        let reach = (crate::elevation::COASTAL_PULL_M * land_cover.cells_per_meter).round();
        let reach = reach.clamp(0.0, u16::MAX as f64 - 1.0) as usize;
        let cliff = (crate::elevation::MAX_PULL_DROP_M * blocks_per_meter) as f32;
        refill_ground(
            heights,
            &land_cover.grid,
            &dropped,
            &was_water,
            (width, height),
            reach,
            cliff,
        );
    }
    land_cover.water_distance = compute_water_distance(&land_cover.grid, width, height);
    land_cover.invalidate_water_blend_grid();
    eprintln!(
        "Unmapped water: returned {} region(s) ({} cells) under OSM roads and buildings to land",
        dropped_regions,
        drop_cells.len()
    );
    drop_cells.len()
}

/// A patch of unmapped water: its cells, how many OSM covers with land, and whether it reaches
/// the edge of the area or water only a waterway's centreline accounts for.
struct Flood {
    cells: Vec<u32>,
    on_land: usize,
    on_edge: bool,
    by_channel: bool,
}

fn flood(
    start: usize,
    seen: &mut [u64],
    (width, height): (usize, usize),
    land: &[u64],
    unmapped: impl Fn(usize) -> bool,
    by_line_only: impl Fn(usize) -> bool,
) -> Flood {
    let mut out = Flood {
        cells: Vec::new(),
        on_land: 0,
        on_edge: false,
        by_channel: false,
    };
    let mut queue = VecDeque::from([start as u32]);
    set_bit(seen, start);
    while let Some(i) = queue.pop_front() {
        let i = i as usize;
        let (x, z) = (i % width, i / width);
        out.cells.push(i as u32);
        out.on_land += usize::from(get_bit(land, i));
        out.on_edge |= x == 0 || z == 0 || x + 1 == width || z + 1 == height;
        for j in neighbours(i, width, height) {
            if unmapped(j) {
                if !get_bit(seen, j) {
                    set_bit(seen, j);
                    queue.push_back(j as u32);
                }
            } else if by_line_only(j) {
                out.by_channel = true;
            }
        }
    }
    out
}

/// Cells OSM maps as water: water areas, marinas and fountains, then the channels of waterways.
fn mapped_water(
    elements: &[ProcessedElement],
    map: &GridMap,
    xzbbox: &XZBBox,
    channels: ChannelShape,
) -> (Vec<u64>, Vec<u64>) {
    let mut water = vec![0u64; (map.width * map.height).div_ceil(64)];
    let mut lines = vec![0u64; water.len()];
    for elem in elements {
        match elem {
            ProcessedElement::Node(node) => {
                if is_water_point(&node.tags) {
                    let gx = map.gx(node.x).round();
                    let gz = map.gz(node.z).round();
                    if gx >= 0.0 && gz >= 0.0 && gx < map.width as f64 && gz < map.height as f64 {
                        set_bit(&mut water, gz as usize * map.width + gx as usize);
                    }
                }
            }
            ProcessedElement::Way(way) => {
                if is_water_area_way(way) || is_extra_water_area(&way.tags) {
                    fill_closed(&mut water, way, map, xzbbox);
                } else if let Some(kind) = way.tags.get("waterway") {
                    if is_channel_waterway(kind) && !is_underground_waterway(&way.tags) {
                        let width = channels.width(kind, &way.tags);
                        let roads = channels.roads_at_grade;
                        stamp_channel(&mut lines, &way.nodes, width, roads, map, xzbbox);
                    }
                }
            }
            ProcessedElement::Relation(rel) => {
                if is_water_area_relation(rel) || is_extra_water_area(&rel.tags) {
                    let rings = relation_rings(rel, xzbbox);
                    if !rings.is_empty() {
                        fill_rings(&mut water, &rings, map);
                    }
                }
            }
        }
    }
    (water, lines)
}

/// Cells under OSM's own roads, rails, buildings, squares and car parks, but not on a bridge
/// or a pier. Overture's footprints are left out: some are boats.
fn mapped_land(
    elements: &[ProcessedElement],
    map: &GridMap,
    xzbbox: &XZBBox,
    scale: f64,
) -> Vec<u64> {
    let words = (map.width * map.height).div_ceil(64);
    let mut land = vec![0u64; words];
    let mut over_water = vec![0u64; words];
    for elem in elements {
        if crate::overture::is_overture_id(elem.id()) {
            continue;
        }
        match elem {
            ProcessedElement::Way(way) => {
                if way.nodes.len() < 2 {
                    continue;
                }
                if let Some(half) = over_water_half_width(way, scale) {
                    stamp_line(&mut over_water, &way.nodes, half, map, xzbbox);
                    fill_closed(&mut over_water, way, map, xzbbox);
                } else if let Some(half) = land_line_half_width(way, scale) {
                    stamp_line(&mut land, &way.nodes, half, map, xzbbox);
                } else if is_land_area(&way.tags) {
                    fill_closed(&mut land, way, map, xzbbox);
                }
            }
            ProcessedElement::Relation(rel) if is_land_area(&rel.tags) => {
                let rings = relation_rings(rel, xzbbox);
                if !rings.is_empty() {
                    fill_rings(&mut land, &rings, map);
                }
            }
            _ => {}
        }
    }
    for (l, o) in land.iter_mut().zip(&over_water) {
        *l &= !o;
    }
    land
}

fn is_water_point(tags: &HashMap<String, String>) -> bool {
    tags.get("amenity").map(String::as_str) == Some("fountain")
        || tags.get("natural").map(String::as_str) == Some("water")
}

fn is_extra_water_area(tags: &HashMap<String, String>) -> bool {
    tags.get("leisure").map(String::as_str) == Some("marina")
        || tags.get("amenity").map(String::as_str) == Some("fountain")
        || tags.get("natural").map(String::as_str) == Some("bay")
        || tags.get("landuse").map(String::as_str) == Some("basin")
}

fn is_land_area(tags: &HashMap<String, String>) -> bool {
    if tags.contains_key("bridge")
        || tags.contains_key("man_made")
        || tags.get("location").map(String::as_str) == Some("underground")
    {
        return false;
    }
    if let Some(kind) = tags.get("building").filter(|_| is_building(tags)) {
        // A roof, a part or a raised floor can stand over water.
        let above_ground = |key: &str| {
            tags.get(key)
                .and_then(|v| v.trim().trim_end_matches('m').trim().parse::<f64>().ok())
                .is_some_and(|v| v > 0.0)
        };
        let raised = ["min_level", "building:min_level", "min_height"]
            .into_iter()
            .any(above_ground);
        return !raised
            && !matches!(
                kind.as_str(),
                "roof" | "canopy" | "carport" | "houseboat" | "boathouse" | "bridge"
            );
    }
    if tags.contains_key("building:part") {
        return false;
    }
    let road = tags.contains_key("area:highway")
        || (tags.contains_key("highway") && tags.get("area").map(String::as_str) == Some("yes"));
    let parking = tags.get("amenity").map(String::as_str) == Some("parking")
        && tags.get("parking").map(String::as_str) != Some("underground");
    road || parking || tags.get("place").map(String::as_str) == Some("square")
}

fn fill_closed(bits: &mut [u64], way: &ProcessedWay, map: &GridMap, xzbbox: &XZBBox) {
    if is_ring_closed(&way.nodes) {
        if let Some(ring) = clip_water_ring_to_bbox(&way.nodes, xzbbox) {
            fill_rings(bits, &[ring], map);
        }
    }
}

fn neighbours(i: usize, width: usize, height: usize) -> impl Iterator<Item = usize> {
    let (x, z) = (i % width, i / width);
    // The coastal pull's order, so the refill gives a tie between two waters as it did.
    [
        (x + 1 < width).then(|| i + 1),
        (x > 0).then(|| i - 1),
        (z + 1 < height).then(|| i + width),
        (z > 0).then(|| i - width),
    ]
    .into_iter()
    .flatten()
}

/// Each dropped cell takes the class of the nearest land, spread in from the region's rim.
fn take_nearest_land_class(
    grid: &mut [Vec<u8>],
    drop_cells: &[u32],
    dropped: &[u64],
    width: usize,
    height: usize,
) {
    let mut open = dropped.to_vec();
    let mut frontier: VecDeque<u32> = VecDeque::new();
    for &i in drop_cells {
        let i = i as usize;
        let rim = neighbours(i, width, height).find(|&j| {
            let c = grid[j / width][j % width];
            c != LC_WATER && c != 0 && !get_bit(dropped, j)
        });
        if let Some(j) = rim {
            grid[i / width][i % width] = grid[j / width][j % width];
            frontier.push_back(i as u32);
        }
    }
    for &i in &frontier {
        clear_bit(&mut open, i as usize);
    }
    while let Some(i) = frontier.pop_front() {
        let i = i as usize;
        let class = grid[i / width][i % width];
        for j in neighbours(i, width, height) {
            if get_bit(&open, j) {
                clear_bit(&mut open, j);
                grid[j / width][j % width] = class;
                frontier.push_back(j as u32);
            }
        }
    }
    // A region with no land on its rim borders only water.
    for &i in drop_cells {
        let i = i as usize;
        if get_bit(&open, i) {
            grid[i / width][i % width] = LC_BUILT_UP;
        }
    }
}

/// Refills the ground the leveling flattened under dropped water, and the land the coastal pull
/// bent toward it, as a smooth surface spanned by the land around.
fn refill_ground(
    heights: &mut [Vec<f32>],
    grid: &[Vec<u8>],
    dropped: &[u64],
    was_water: &[u64],
    (width, height): (usize, usize),
    reach: usize,
    cliff: f32,
) {
    if heights.len() < height || heights.iter().take(height).any(|r| r.len() < width) {
        return;
    }
    let n = width * height;
    let words = n.div_ceil(64);
    let height_at = |heights: &[Vec<f32>], i: usize| heights[i / width][i % width];
    let mut unknown = dropped.to_vec();
    if reach > 0 {
        // The pull's own walk: each cell takes the level of the nearest water, and land whose
        // nearest water was dropped was pulled toward it unless it stood a cliff above.
        let mut dist = vec![u16::MAX; n];
        let mut level = vec![0f32; n];
        let mut by_dropped = vec![0u64; words];
        let mut queue: VecDeque<u32> = VecDeque::new();
        for i in (0..n).filter(|&i| get_bit(was_water, i)) {
            dist[i] = 0;
            level[i] = height_at(heights, i);
            if get_bit(dropped, i) {
                set_bit(&mut by_dropped, i);
            }
            queue.push_back(i as u32);
        }
        while let Some(i) = queue.pop_front() {
            let i = i as usize;
            if dist[i] as usize >= reach {
                continue;
            }
            for j in neighbours(i, width, height) {
                if dist[j] == u16::MAX {
                    dist[j] = dist[i] + 1;
                    level[j] = level[i];
                    if get_bit(&by_dropped, i) {
                        set_bit(&mut by_dropped, j);
                    }
                    queue.push_back(j as u32);
                }
            }
        }
        for i in 0..n {
            let pulled = height_at(heights, i) - level[i] <= cliff;
            if dist[i] > 0 && get_bit(&by_dropped, i) && pulled {
                set_bit(&mut unknown, i);
            }
        }
    }
    let known = |heights: &[Vec<f32>], i: usize| {
        !get_bit(&unknown, i)
            && grid[i / width][i % width] != LC_WATER
            && height_at(heights, i).is_finite()
    };
    // Near the edge of the area the old ground stays, as a neighbouring area still has it.
    let taper = reach.max(1) as f32;
    let edge_weight = |i: usize| {
        let (x, z) = (i % width, i / width);
        let from_edge = x.min(z).min(width - 1 - x).min(height - 1 - z);
        (from_edge as f32 / taper).min(1.0)
    };

    let mut seen = vec![0u64; words];
    let mut filled = vec![0u64; words];
    let mut patch: Vec<u32> = Vec::new();
    let mut order: Vec<u32> = Vec::new();
    let mut before: Vec<f32> = Vec::new();
    let mut queue: VecDeque<(u32, usize)> = VecDeque::new();
    for start in 0..n {
        if !get_bit(&unknown, start) || get_bit(&seen, start) {
            continue;
        }
        patch.clear();
        set_bit(&mut seen, start);
        patch.push(start as u32);
        let mut k = 0;
        while k < patch.len() {
            let i = patch[k] as usize;
            k += 1;
            for j in neighbours(i, width, height) {
                if get_bit(&unknown, j) && !get_bit(&seen, j) {
                    set_bit(&mut seen, j);
                    patch.push(j as u32);
                }
            }
        }
        // Seed each cell with the known height nearest it, then relax toward a membrane.
        order.clear();
        for &i in &patch {
            let i = i as usize;
            let (mut sum, mut count) = (0f32, 0f32);
            for j in neighbours(i, width, height).filter(|&j| known(heights, j)) {
                sum += height_at(heights, j);
                count += 1.0;
            }
            if count > 0.0 {
                order.push(i as u32);
                before.push(height_at(heights, i));
                heights[i / width][i % width] = sum / count;
                set_bit(&mut filled, i);
                queue.push_back((i as u32, 1));
            }
        }
        let mut depth = 1;
        while let Some((i, d)) = queue.pop_front() {
            let i = i as usize;
            depth = depth.max(d);
            for j in neighbours(i, width, height) {
                if get_bit(&unknown, j) && !get_bit(&filled, j) {
                    set_bit(&mut filled, j);
                    order.push(j as u32);
                    before.push(height_at(heights, j));
                    heights[j / width][j % width] = height_at(heights, i);
                    queue.push_back((j as u32, d + 1));
                }
            }
        }
        // Over-relaxed Gauss-Seidel, the factor that settles a patch this deep fastest.
        let omega = 2.0 / (1.0 + (std::f32::consts::PI / (2 * depth + 2) as f32).sin());
        let omega = omega.clamp(1.0, 1.95);
        for _ in 0..MAX_RELAX_ROUNDS {
            let mut largest = 0f32;
            for &i in &order {
                let i = i as usize;
                let (mut sum, mut count) = (0f32, 0f32);
                for j in neighbours(i, width, height) {
                    if get_bit(&filled, j) || known(heights, j) {
                        sum += height_at(heights, j);
                        count += 1.0;
                    }
                }
                let here = height_at(heights, i);
                let step = omega * (sum / count - here);
                heights[i / width][i % width] = here + step;
                largest = largest.max(step.abs());
            }
            if largest < RELAX_TOLERANCE {
                break;
            }
        }
        for (&i, &old) in order.iter().zip(&before) {
            let i = i as usize;
            let w = edge_weight(i);
            if w < 1.0 {
                let new = height_at(heights, i);
                heights[i / width][i % width] = old + w * (new - old);
            }
        }
        before.clear();
    }
}

#[inline(always)]
fn clear_bit(mask: &mut [u64], idx: usize) {
    mask[idx >> 6] &= !(1u64 << (idx & 63));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::land_cover::LC_GRASSLAND;
    use crate::osm_parser::ProcessedNode;
    use once_cell::sync::OnceCell;

    fn node(id: u64, x: i32, z: i32) -> ProcessedNode {
        ProcessedNode {
            id,
            tags: HashMap::new(),
            x,
            z,
        }
    }

    fn tags(pairs: &[(&str, &str)]) -> HashMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    fn way(id: u64, nodes: Vec<ProcessedNode>, pairs: &[(&str, &str)]) -> ProcessedElement {
        ProcessedElement::Way(ProcessedWay {
            id,
            nodes,
            tags: tags(pairs),
        })
    }

    fn rect(
        id: u64,
        x0: i32,
        z0: i32,
        x1: i32,
        z1: i32,
        pairs: &[(&str, &str)],
    ) -> ProcessedElement {
        let ring = vec![
            node(1, x0, z0),
            node(2, x1, z0),
            node(3, x1, z1),
            node(4, x0, z1),
            node(1, x0, z0),
        ];
        way(id, ring, pairs)
    }

    fn grid_from(cells_per_meter: f64, f: impl Fn(usize, usize) -> u8) -> LandCoverData {
        let grid: Vec<Vec<u8>> = (0..60)
            .map(|z| (0..60).map(|x| f(x, z)).collect())
            .collect();
        let water_distance = compute_water_distance(&grid, 60, 60);
        LandCoverData {
            grid,
            water_distance,
            water_blend_cache: OnceCell::new(),
            beach_tiles: OnceCell::new(),
            inland_water: Default::default(),
            width: 60,
            height: 60,
            cells_per_meter,
        }
    }

    /// Built-up land with ESA water over x and z in 25..35.
    fn blob() -> LandCoverData {
        grid_from(1.0, |x, z| {
            if (25..35).contains(&x) && (25..35).contains(&z) {
                LC_WATER
            } else {
                LC_BUILT_UP
            }
        })
    }

    fn run(
        lc: &mut LandCoverData,
        heights: Option<&mut [Vec<f32>]>,
        elements: &[ProcessedElement],
    ) -> usize {
        let bbox = XZBBox::rect_from_min_max(0, 0, 59, 59).unwrap();
        drop_unmapped_water(
            lc,
            heights.map(|h| (h, 1.0)),
            60,
            60,
            elements,
            &bbox,
            1.0,
            ChannelShape::default(),
        )
    }

    fn water_cells(lc: &LandCoverData) -> usize {
        lc.grid.iter().flatten().filter(|&&c| c == LC_WATER).count()
    }

    #[test]
    fn a_tower_shadow_under_streets_and_buildings_is_land() {
        let mut lc = blob();
        let elements = vec![
            rect(1, 20, 20, 40, 29, &[("building", "yes")]),
            way(
                2,
                vec![node(5, 0, 32), node(6, 59, 32)],
                &[("highway", "primary")],
            ),
        ];
        assert_eq!(run(&mut lc, None, &elements), 100);
        assert_eq!(water_cells(&lc), 0);
        assert_eq!(lc.grid[30][30], LC_BUILT_UP);
        assert_eq!(lc.water_distance[30][30], 0);
    }

    #[test]
    fn dropped_water_loses_the_inland_mark() {
        let mut lc = blob();
        lc.inland_water = crate::land_cover::InlandWater::new(60, 60);
        lc.inland_water.set(30, 30);
        let building = rect(1, 20, 20, 40, 40, &[("building", "yes")]);
        assert_eq!(run(&mut lc, None, &[building]), 100);
        assert!(!lc.inland_water.get(30, 30));
    }

    #[test]
    fn a_large_region_needs_half_of_it_under_land() {
        // Two metres a cell: a 40 by 40 cell blob is 6400 square metres.
        let blob = |_: ()| {
            grid_from(0.5, |x, z| {
                if (10..50).contains(&x) && (10..50).contains(&z) {
                    LC_WATER
                } else {
                    LC_BUILT_UP
                }
            })
        };
        let mut lc = blob(());
        let quays = rect(1, 5, 10, 55, 26, &[("building", "yes")]);
        assert_eq!(run(&mut lc, None, &[quays]), 0, "two fifths is not enough");
        let mut lc = blob(());
        let block = rect(1, 5, 10, 55, 34, &[("building", "yes")]);
        assert_eq!(run(&mut lc, None, &[block]), 1600);
    }

    #[test]
    fn roofs_and_parts_over_water_prove_no_land() {
        for tags in [
            &[("building", "roof")][..],
            &[("building:part", "yes")][..],
            &[("building", "yes"), ("min_level", "2")][..],
            &[("building", "yes"), ("min_height", "6")][..],
        ] {
            let mut lc = blob();
            assert_eq!(
                run(&mut lc, None, &[rect(1, 20, 20, 40, 40, tags)]),
                0,
                "{tags:?}"
            );
        }
    }

    #[test]
    fn a_bay_drawn_as_a_way_accounts_for_its_water() {
        let mut lc = blob();
        let elements = vec![
            rect(1, 25, 25, 34, 34, &[("natural", "bay")]),
            rect(2, 20, 20, 40, 40, &[("building", "yes")]),
        ];
        assert_eq!(run(&mut lc, None, &elements), 0);
    }

    #[test]
    fn an_unmapped_pond_in_a_park_stays() {
        let mut lc = grid_from(1.0, |x, z| {
            if (25..35).contains(&x) && (25..35).contains(&z) {
                LC_WATER
            } else {
                LC_GRASSLAND
            }
        });
        let path = way(
            1,
            vec![node(1, 25, 0), node(2, 25, 59)],
            &[("highway", "footway")],
        );
        assert_eq!(run(&mut lc, None, &[path]), 0);
        assert_eq!(water_cells(&lc), 100);
    }

    #[test]
    fn water_osm_maps_stays_under_a_road() {
        let mut lc = blob();
        let elements = vec![
            rect(1, 25, 25, 34, 34, &[("natural", "water")]),
            way(
                2,
                vec![node(5, 0, 30), node(6, 59, 30)],
                &[("highway", "primary")],
            ),
            rect(3, 20, 20, 40, 29, &[("building", "yes")]),
        ];
        assert_eq!(run(&mut lc, None, &elements), 0);
        assert_eq!(water_cells(&lc), 100);
    }

    #[test]
    fn water_spilling_past_a_mapped_pool_onto_streets_is_land() {
        let mut lc = grid_from(1.0, |x, z| {
            if (10..50).contains(&x) && (20..40).contains(&z) {
                LC_WATER
            } else {
                LC_BUILT_UP
            }
        });
        let elements = vec![
            rect(1, 10, 20, 19, 39, &[("natural", "water")]),
            rect(2, 30, 15, 55, 45, &[("building", "yes")]),
        ];
        assert!(run(&mut lc, None, &elements) > 0);
        assert_eq!(lc.grid[30][15], LC_WATER, "the pool stays");
        assert_eq!(
            lc.grid[30][25], LC_WATER,
            "the rim beside the pool is the land override's"
        );
        assert_eq!(
            lc.grid[30][45], LC_BUILT_UP,
            "the spill onto the block goes"
        );
    }

    #[test]
    fn a_bridge_over_unmapped_water_proves_no_land() {
        let mut lc = blob();
        let bridge = way(
            1,
            vec![node(1, 0, 30), node(2, 59, 30)],
            &[("highway", "motorway"), ("bridge", "yes"), ("width", "12")],
        );
        assert_eq!(run(&mut lc, None, &[bridge]), 0);
        assert_eq!(water_cells(&lc), 100);
    }

    #[test]
    fn overture_footprints_prove_no_land() {
        let mut lc = blob();
        let boat = rect(
            0x8000_0000_0000_0001,
            20,
            20,
            40,
            40,
            &[("building", "yes")],
        );
        assert_eq!(run(&mut lc, None, &[boat]), 0);
        assert_eq!(water_cells(&lc), 100);
    }

    #[test]
    fn a_fountain_point_accounts_for_the_water_around_it() {
        let mut lc = blob();
        let mut fountain = node(9, 30, 30);
        fountain.tags = tags(&[("amenity", "fountain")]);
        let elements = vec![
            ProcessedElement::Node(fountain),
            rect(1, 20, 20, 40, 40, &[("place", "square")]),
        ];
        assert_eq!(run(&mut lc, None, &elements), 0);
        assert_eq!(water_cells(&lc), 100);
    }

    #[test]
    fn water_mostly_clear_of_mapped_land_stays() {
        let mut lc = blob();
        // A footway along the blob's edge covers two of its ten rows.
        let path = way(
            1,
            vec![node(1, 0, 25), node(2, 59, 25)],
            &[("highway", "footway")],
        );
        assert_eq!(run(&mut lc, None, &[path]), 0);
        assert_eq!(water_cells(&lc), 100);
    }

    #[test]
    fn water_beside_a_channel_mapped_as_a_line_stays() {
        // A river ESA sees 40 cells wide that OSM maps only as a centreline.
        let mut lc = grid_from(0.2, |x, z| {
            if (5..55).contains(&x) && (10..51).contains(&z) {
                LC_WATER
            } else {
                LC_BUILT_UP
            }
        });
        let elements = vec![
            way(
                1,
                vec![node(1, 0, 30), node(2, 59, 30)],
                &[("waterway", "river"), ("width", "4")],
            ),
            // Quays over half the water past the line on the north side.
            rect(2, 5, 10, 54, 17, &[("building", "yes")]),
        ];
        assert_eq!(run(&mut lc, None, &elements), 0);
        assert_eq!(lc.grid[12][30], LC_WATER);
    }

    #[test]
    fn a_shadow_clear_of_a_channel_mapped_as_a_line_still_goes() {
        let mut lc = grid_from(0.2, |x, z| {
            let shadow = (10..50).contains(&x) && (10..19).contains(&z);
            let river = (5..55).contains(&x) && (26..35).contains(&z);
            if shadow || river {
                LC_WATER
            } else {
                LC_BUILT_UP
            }
        });
        let elements = vec![
            way(
                1,
                vec![node(1, 0, 30), node(2, 59, 30)],
                &[("waterway", "river"), ("width", "4")],
            ),
            rect(2, 5, 5, 54, 21, &[("building", "yes")]),
        ];
        assert_eq!(run(&mut lc, None, &elements), 360);
        assert_eq!(lc.grid[14][30], LC_BUILT_UP);
        assert_eq!(lc.grid[30][30], LC_WATER);
    }

    #[test]
    fn water_at_the_edge_of_the_area_stays() {
        let mut lc = grid_from(1.0, |x, z| {
            if x < 10 && (25..35).contains(&z) {
                LC_WATER
            } else {
                LC_BUILT_UP
            }
        });
        let building = rect(1, -5, 20, 15, 40, &[("building", "yes")]);
        assert_eq!(run(&mut lc, None, &[building]), 0);
        assert_eq!(water_cells(&lc), 100);
    }

    #[test]
    fn the_ground_under_dropped_water_is_refilled_from_the_land_around() {
        // Five metres a cell: a shore band of 3 cells and a pull reach of 5.
        let in_blob = |x: usize, z: usize| (25..35).contains(&x) && (25..35).contains(&z);
        let mut lc = grid_from(
            0.2,
            |x, z| if in_blob(x, z) { LC_WATER } else { LC_BUILT_UP },
        );
        // Land at 10 leveled to 4 under the blob and pulled toward it within five cells.
        let mut heights: Vec<Vec<f32>> = (0..60)
            .map(|z| {
                (0..60)
                    .map(|x| {
                        if in_blob(x, z) {
                            return 4.0;
                        }
                        let dx = 25usize.saturating_sub(x).max(x.saturating_sub(34));
                        let dz = 25usize.saturating_sub(z).max(z.saturating_sub(34));
                        let d = dx + dz;
                        if d <= 5 {
                            let w = (5 - d) as f32 / 5.0;
                            10.0 * (1.0 - w) + 4.0 * w
                        } else {
                            10.0
                        }
                    })
                    .collect()
            })
            .collect();
        let building = rect(1, 20, 20, 40, 40, &[("building", "yes")]);
        assert_eq!(run(&mut lc, Some(&mut heights), &[building]), 100);
        for (z, row) in heights.iter().enumerate().take(42).skip(18) {
            for (x, &h) in row.iter().enumerate().take(42).skip(18) {
                assert!((h - 10.0).abs() < 0.05, "({x}, {z}) at {h}");
            }
        }
    }

    #[test]
    fn a_cliff_the_pull_left_alone_keeps_its_ground() {
        let in_blob = |x: usize, z: usize| (25..35).contains(&x) && (25..35).contains(&z);
        let mut lc = grid_from(
            0.2,
            |x, z| if in_blob(x, z) { LC_WATER } else { LC_BUILT_UP },
        );
        let mut heights: Vec<Vec<f32>> = (0..60)
            .map(|z| {
                (0..60)
                    .map(|x| if in_blob(x, z) { 4.0 } else { 10.0 })
                    .collect()
            })
            .collect();
        // Two cells off the blob, a crag 26 blocks above its water: past the pull's cliff.
        heights[30][37] = 30.0;
        let building = rect(1, 20, 20, 40, 40, &[("building", "yes")]);
        assert_eq!(run(&mut lc, Some(&mut heights), &[building]), 100);
        assert_eq!(heights[30][37], 30.0);
    }

    #[test]
    fn the_refill_fades_out_toward_the_edge_of_the_area() {
        // A blob two cells in from the west edge, with land pulled toward it on the edge itself.
        let in_blob = |x: usize, z: usize| (2..12).contains(&x) && (25..35).contains(&z);
        let mut lc = grid_from(
            0.2,
            |x, z| if in_blob(x, z) { LC_WATER } else { LC_BUILT_UP },
        );
        let mut heights: Vec<Vec<f32>> = (0..60)
            .map(|z| {
                (0..60)
                    .map(|x| match (in_blob(x, z), x, z) {
                        (true, _, _) => 4.0,
                        (false, 0..=1, 25..=34) => 6.0,
                        _ => 10.0,
                    })
                    .collect()
            })
            .collect();
        let building = rect(1, -5, 20, 20, 40, &[("building", "yes")]);
        assert_eq!(run(&mut lc, Some(&mut heights), &[building]), 100);
        assert_eq!(heights[30][0], 6.0, "the edge keeps what a neighbour sees");
        assert!(heights[30][1] > 6.0 && heights[30][1] < 10.0);
        assert!((heights[30][8] - 10.0).abs() < 0.05);
    }

    #[test]
    fn land_pulled_toward_real_water_keeps_its_ground() {
        let mut lc = grid_from(0.2, |x, z| {
            if (25..35).contains(&x) && (25..35).contains(&z) || x >= 55 {
                LC_WATER
            } else {
                LC_BUILT_UP
            }
        });
        let mut heights: Vec<Vec<f32>> = (0..60)
            .map(|_| (0..60).map(|x| if x >= 50 { 2.0 } else { 10.0 }).collect())
            .collect();
        let elements = vec![
            rect(1, 20, 20, 40, 40, &[("building", "yes")]),
            rect(2, 55, -5, 70, 65, &[("natural", "water")]),
        ];
        assert_eq!(run(&mut lc, Some(&mut heights), &elements), 100);
        assert_eq!(heights[10][52], 2.0, "the sea's own pull stays");
        assert!((heights[30][30] - 10.0).abs() < 0.05);
    }
}
