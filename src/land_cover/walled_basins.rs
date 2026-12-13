//! A pool a bundled landmark builds, such as the 9/11 Memorial's, stands in a level plaza. ESA water
//! in it was leveled to wherever the terrain model saw its floor, and the coastal pull bent the
//! plaza down toward it; both get the ground around them back, so the model meets the plaza.
//! Other fountains keep theirs: there the OSM water override adds the rest of the basin at its
//! own level later.
use std::collections::VecDeque;

use crate::clipping::clip_water_ring_to_bbox;
use crate::coordinate_system::cartesian::XZBBox;
use crate::land_cover::osm_land_override::{
    band_cells, dilate, fill_rings, get_bit, is_ring_closed, relation_rings, set_bit, GridMap,
};
use crate::land_cover::unmapped_water::{refill_ground, take_nearest_land_class, Bounds, Pull};
use crate::land_cover::{water_distance_after_drop, LandCoverData, LC_WATER};
use crate::osm_parser::ProcessedElement;

/// Past this size the water is a lake with a fountain in it.
const MAX_BASIN_M2: f64 = 50_000.0;

/// How far past its outline a basin's rim is level; the ground blends back over the pull's reach.
const RIM_M: f64 = 6.0;

/// Width of the ring past the pull's reach whose ground sets a basin's level.
const RING_M: f64 = 6.0;

/// Sets the ESA water inside the pools landmarks build, and the land the pull bent toward it, at
/// the ground around them, and returns the cells of water it set. `built` tells whether this run
/// places a landmark that builds an OSM element, by its kind and id.
#[allow(clippy::too_many_arguments)]
pub fn level_walled_basins(
    land_cover: &mut LandCoverData,
    (heights, blocks_per_meter): (&mut [Vec<f32>], f64),
    world_width: usize,
    world_height: usize,
    elements: &[ProcessedElement],
    xzbbox: &XZBBox,
    built: &dyn Fn(&str, u64) -> bool,
) -> usize {
    let (width, height) = (land_cover.width, land_cover.height);
    if width < 2 || height < 2 || world_width < 2 || world_height < 2 {
        return 0;
    }
    if heights.len() < height || heights.iter().take(height).any(|r| r.len() < width) {
        return 0;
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
    let Some(inside) = basin_outlines(elements, &map, xzbbox, built) else {
        return 0;
    };
    let grid = &land_cover.grid;
    let is_water = |i: usize| grid[i / width][i % width] == LC_WATER;
    if !(0..n).any(|i| get_bit(&inside, i) && is_water(i)) {
        return 0;
    }
    // ESA blurs a basin's edge, so water just past the outline is the basin's own.
    let band = band_cells(land_cover.cells_per_meter);
    let near = dilate(n, width, height, band, |i| get_bit(&inside, i), is_water);
    let by_basin = |i: usize| get_bit(&inside, i) || get_bit(&near, i);
    let max_cells = MAX_BASIN_M2 * land_cover.cells_per_meter * land_cover.cells_per_meter;

    let words = n.div_ceil(64);
    let mut water = vec![0u64; words];
    for i in (0..n).filter(|&i| is_water(i)) {
        set_bit(&mut water, i);
    }
    let mut seen = vec![0u64; words];
    let mut basin = vec![0u64; words];
    let mut parts: Vec<Vec<u32>> = Vec::new();
    let mut part: Vec<u32> = Vec::new();
    for start in (0..n).filter(|&i| get_bit(&inside, i) && is_water(i)) {
        if get_bit(&seen, start) {
            continue;
        }
        part.clear();
        let (mut on_edge, mut beyond) = (false, 0usize);
        let mut queue = VecDeque::from([start as u32]);
        set_bit(&mut seen, start);
        while let Some(i) = queue.pop_front() {
            let i = i as usize;
            let (x, z) = (i % width, i / width);
            part.push(i as u32);
            on_edge |= x == 0 || z == 0 || x + 1 == width || z + 1 == height;
            beyond += usize::from(!by_basin(i));
            for j in neighbours(i, width, height) {
                if is_water(j) && !get_bit(&seen, j) {
                    set_bit(&mut seen, j);
                    queue.push_back(j as u32);
                }
            }
        }
        // Water running on past the outline, or past the area, is no basin's alone; a few
        // stray cells are the blur of its edge.
        let walled = !on_edge && beyond * 20 <= part.len();
        if walled && (part.len() as f64) <= max_cells {
            for &i in &part {
                set_bit(&mut basin, i as usize);
            }
            parts.push(part.clone());
        }
    }
    if parts.is_empty() {
        return 0;
    }
    let reach = (crate::elevation::COASTAL_PULL_M * land_cover.cells_per_meter).round();
    let reach = reach.clamp(0.0, u16::MAX as f64 - 1.0) as usize;
    let cliff = (crate::elevation::MAX_PULL_DROP_M * blocks_per_meter) as f32;
    let pull = Pull {
        dropped: &basin,
        was_water: &water,
        reach,
        cliff,
    };
    let boxes: Vec<Bounds> = parts.iter().map(|p| Bounds::around(p, width)).collect();
    refill_ground(heights, &land_cover.grid, &pull, (width, height), &boxes);
    let rim = (RIM_M * land_cover.cells_per_meter).round() as usize;
    let ring = ((RING_M * land_cover.cells_per_meter).round() as usize).max(1);
    for part in &parts {
        let reaches = (rim, reach, ring);
        level_rim(
            heights,
            &land_cover.grid,
            &inside,
            part,
            (width, height),
            reaches,
            cliff,
        );
    }
    // ESA's blur past the outline is plaza: the landmark builds the pool, not the water around it.
    let stray: Vec<u32> = parts
        .iter()
        .flatten()
        .copied()
        .filter(|&i| !get_bit(&inside, i as usize))
        .collect();
    if !stray.is_empty() {
        let mut gone = vec![0u64; words];
        for &i in &stray {
            set_bit(&mut gone, i as usize);
        }
        take_nearest_land_class(&mut land_cover.grid, &stray, &gone, width, height);
        for &i in &stray {
            let (x, z) = (i as usize % width, i as usize / width);
            land_cover.inland_water.clear(x, z);
        }
        water_distance_after_drop(
            &land_cover.grid,
            &mut land_cover.water_distance,
            width,
            &stray,
        );
    }
    land_cover.invalidate_water_blend_grid();
    let cells: usize = parts.iter().map(Vec::len).sum();
    eprintln!(
        "Walled basins: set {} fountain or pool basin(s) ({cells} cells) at the ground around them",
        parts.len()
    );
    cells
}

/// Levels a basin and the ground within `rim` cells of its outline at the ground in a `ring`
/// past the pull's `reach`, which neither the pull nor the pit touched, blending back to the
/// ground around by `reach`, as a basin's coping is level.
fn level_rim(
    heights: &mut [Vec<f32>],
    grid: &[Vec<u8>],
    inside: &[u64],
    part: &[u32],
    (width, height): (usize, usize),
    (rim, reach, ring): (usize, usize, usize),
    cliff: f32,
) {
    if reach <= rim {
        return;
    }
    // The outline this water lies in, near enough to be its own.
    let (mut x0, mut z0, mut x1, mut z1) = (usize::MAX, usize::MAX, 0, 0);
    for &i in part {
        let (x, z) = (i as usize % width, i as usize / width);
        (x0, z0, x1, z1) = (x0.min(x), z0.min(z), x1.max(x), z1.max(z));
    }
    let pad = reach + ring;
    let (x0, z0) = (x0.saturating_sub(pad), z0.saturating_sub(pad));
    let (x1, z1) = ((x1 + pad).min(width - 1), (z1 + pad).min(height - 1));
    let ww = x1 - x0 + 1;
    let local = |x: usize, z: usize| (z - z0) * ww + (x - x0);
    let mut dist = vec![u16::MAX; ww * (z1 - z0 + 1)];
    let mut own = vec![false; dist.len()];
    let mut queue: VecDeque<(usize, usize)> = VecDeque::new();
    for &i in part {
        let (x, z) = (i as usize % width, i as usize / width);
        own[local(x, z)] = true;
    }
    for z in z0..=z1 {
        for x in x0..=x1 {
            if own[local(x, z)] || get_bit(inside, z * width + x) {
                dist[local(x, z)] = 0;
                queue.push_back((x, z));
            }
        }
    }
    while let Some((x, z)) = queue.pop_front() {
        let d = dist[local(x, z)];
        if d as usize >= reach + ring {
            continue;
        }
        let next = [
            (x < x1).then(|| (x + 1, z)),
            (x > x0).then(|| (x - 1, z)),
            (z < z1).then(|| (x, z + 1)),
            (z > z0).then(|| (x, z - 1)),
        ];
        for (nx, nz) in next.into_iter().flatten() {
            if dist[local(nx, nz)] == u16::MAX {
                dist[local(nx, nz)] = d + 1;
                queue.push_back((nx, nz));
            }
        }
    }
    let mut around: Vec<f32> = Vec::new();
    for z in z0..=z1 {
        for x in x0..=x1 {
            let d = dist[local(x, z)] as usize;
            if d > reach && d <= reach + ring && grid[z][x] != LC_WATER && heights[z][x].is_finite()
            {
                around.push(heights[z][x]);
            }
        }
    }
    let level = if around.is_empty() {
        let sum: f64 = part
            .iter()
            .map(|&i| f64::from(heights[i as usize / width][i as usize % width]))
            .sum();
        (sum / part.len() as f64) as f32
    } else {
        let mid = around.len() / 2;
        *around.select_nth_unstable_by(mid, f32::total_cmp).1
    };
    if !level.is_finite() {
        return;
    }
    let taper = reach.max(1) as f32;
    for z in z0..=z1 {
        for x in x0..=x1 {
            let k = local(x, z);
            let d = dist[k] as usize;
            if d > reach || (!own[k] && grid[z][x] == LC_WATER) {
                continue;
            }
            let h = heights[z][x];
            // A cliff the pull left alone keeps its ground.
            if !h.is_finite() || (h - level).abs() > cliff {
                continue;
            }
            let blend = if d <= rim {
                1.0
            } else {
                (reach - d) as f32 / (reach - rim) as f32
            };
            // Near the edge of the area the old ground stays, as a neighbouring area still has it.
            let from_edge = x.min(z).min(width - 1 - x).min(height - 1 - z);
            let w = blend * (from_edge as f32 / taper).min(1.0);
            heights[z][x] = h + w * (level - h);
        }
    }
}

/// Water a bundled landmark builds in place of OSM's in this run.
fn is_walled_basin(elem: &ProcessedElement, built: &dyn Fn(&str, u64) -> bool) -> bool {
    let tags = elem.tags();
    let water = tags.get("amenity").map(String::as_str) == Some("fountain")
        || tags.get("natural").map(String::as_str) == Some("water");
    water && built(elem.kind(), elem.id())
}

/// The cells inside the pools landmarks build, or None without any.
fn basin_outlines(
    elements: &[ProcessedElement],
    map: &GridMap,
    xzbbox: &XZBBox,
    built: &dyn Fn(&str, u64) -> bool,
) -> Option<Vec<u64>> {
    let mut inside: Option<Vec<u64>> = None;
    for elem in elements {
        let rings = match elem {
            ProcessedElement::Way(way) if is_walled_basin(elem, built) => {
                is_ring_closed(&way.nodes)
                    .then(|| clip_water_ring_to_bbox(&way.nodes, xzbbox))
                    .flatten()
                    .map(|ring| vec![ring])
                    .unwrap_or_default()
            }
            ProcessedElement::Relation(rel) if is_walled_basin(elem, built) => {
                relation_rings(rel, xzbbox)
            }
            _ => continue,
        };
        if !rings.is_empty() {
            let bits =
                inside.get_or_insert_with(|| vec![0u64; (map.width * map.height).div_ceil(64)]);
            fill_rings(bits, &rings, map);
        }
    }
    inside
}

fn neighbours(i: usize, width: usize, height: usize) -> impl Iterator<Item = usize> {
    let (x, z) = (i % width, i / width);
    [
        (x + 1 < width).then(|| i + 1),
        (x > 0).then(|| i - 1),
        (z + 1 < height).then(|| i + width),
        (z > 0).then(|| i - width),
    ]
    .into_iter()
    .flatten()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::land_cover::{compute_water_distance, LC_BUILT_UP};
    use std::collections::HashMap;

    /// The 9/11 Memorial's north pool, which a landmark builds.
    const POOL: u64 = 697_722_178;
    use crate::osm_parser::{ProcessedNode, ProcessedWay};
    use once_cell::sync::OnceCell;

    fn node(x: i32, z: i32) -> ProcessedNode {
        ProcessedNode {
            id: 1,
            tags: HashMap::new(),
            x,
            z,
        }
    }

    fn square(
        id: u64,
        x0: i32,
        z0: i32,
        x1: i32,
        z1: i32,
        tags: &[(&str, &str)],
    ) -> ProcessedElement {
        ProcessedElement::Way(ProcessedWay {
            id,
            nodes: vec![
                node(x0, z0),
                node(x1, z0),
                node(x1, z1),
                node(x0, z1),
                node(x0, z0),
            ],
            tags: tags
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
        })
    }

    /// Five metres a cell: plaza at 10, ESA water at 1 over x and z in 25..35, the land within
    /// five cells pulled down to it.
    fn pit() -> (LandCoverData, Vec<Vec<f32>>) {
        let water = |x: usize, z: usize| (25..35).contains(&x) && (25..35).contains(&z);
        let grid: Vec<Vec<u8>> = (0..60)
            .map(|z| {
                (0..60)
                    .map(|x| if water(x, z) { LC_WATER } else { LC_BUILT_UP })
                    .collect()
            })
            .collect();
        let heights = (0..60i32)
            .map(|z| {
                (0..60i32)
                    .map(|x| {
                        let d = (25 - x).max(x - 34).max(25 - z).max(z - 34);
                        if d <= 0 {
                            1.0
                        } else {
                            (1.0 + 1.8 * d as f32).min(10.0)
                        }
                    })
                    .collect()
            })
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
            cells_per_meter: 0.2,
        };
        (lc, heights)
    }

    fn run(
        lc: &mut LandCoverData,
        heights: &mut [Vec<f32>],
        elements: &[ProcessedElement],
    ) -> usize {
        let bbox = XZBBox::rect_from_min_max(0, 0, 59, 59).unwrap();
        level_walled_basins(lc, (heights, 1.0), 60, 60, elements, &bbox, &|_, id| {
            id == POOL
        })
    }

    #[test]
    fn a_fountain_basin_sits_at_the_plaza_around_it() {
        let (mut lc, mut heights) = pit();
        let fountain = square(
            POOL,
            24,
            24,
            35,
            35,
            &[("amenity", "fountain"), ("natural", "water")],
        );
        assert_eq!(run(&mut lc, &mut heights, &[fountain]), 100);
        for (x, z) in [(30, 30), (25, 25), (22, 30), (30, 37), (20, 20)] {
            assert!(
                (heights[z][x] - 10.0).abs() < 0.3,
                "{x},{z}: {}",
                heights[z][x]
            );
        }
        // Still water, only higher.
        assert_eq!(lc.grid[30][30], LC_WATER);
    }

    #[test]
    fn a_fountain_no_landmark_builds_keeps_its_banks() {
        let (mut lc, mut heights) = pit();
        let before = heights.clone();
        let fountain = square(
            1,
            24,
            24,
            35,
            35,
            &[("amenity", "fountain"), ("natural", "water")],
        );
        assert_eq!(run(&mut lc, &mut heights, &[fountain]), 0);
        assert_eq!(heights, before);
    }

    #[test]
    fn the_landmarks_parapet_is_no_basin() {
        let (mut lc, mut heights) = pit();
        let parapet = square(697_722_177, 23, 23, 36, 36, &[("barrier", "wall")]);
        assert_eq!(run(&mut lc, &mut heights, &[parapet]), 0);
    }

    #[test]
    fn a_few_cells_past_the_outline_are_the_basins_blur() {
        let (mut lc, mut heights) = pit();
        // One cell of water strays past the outline and the shore band.
        lc.grid[30][35..40].fill(LC_WATER);
        let fountain = square(POOL, 24, 24, 35, 35, &[("amenity", "fountain")]);
        assert_eq!(run(&mut lc, &mut heights, &[fountain]), 105);
        // The stray water is plaza now; the pool stays water.
        assert_eq!(lc.grid[30][38], LC_BUILT_UP);
        assert_eq!(lc.water_distance[30][38], 0);
        assert_eq!(lc.grid[30][30], LC_WATER);
        assert!((heights[30][38] - 10.0).abs() < 0.3);
    }

    #[test]
    fn a_pool_no_landmark_is_placed_for_keeps_its_banks() {
        let (mut lc, mut heights) = pit();
        let before = heights.clone();
        let fountain = square(POOL, 24, 24, 35, 35, &[("amenity", "fountain")]);
        let bbox = XZBBox::rect_from_min_max(0, 0, 59, 59).unwrap();
        let none = level_walled_basins(
            &mut lc,
            (&mut heights, 1.0),
            60,
            60,
            &[fountain],
            &bbox,
            &|_, _| false,
        );
        assert_eq!(none, 0);
        assert_eq!(heights, before);
    }

    #[test]
    fn a_short_elevation_grid_is_left_alone() {
        let (mut lc, mut heights) = pit();
        heights.pop();
        let fountain = square(POOL, 24, 24, 35, 35, &[("amenity", "fountain")]);
        assert_eq!(run(&mut lc, &mut heights, &[fountain]), 0);
    }

    #[test]
    fn a_fountain_in_a_lake_leaves_the_lake() {
        let (mut lc, mut heights) = pit();
        // The water runs on well past the small fountain mapped in it.
        for row in &mut lc.grid[25..35] {
            row[35..55].fill(LC_WATER);
        }
        let before = heights.clone();
        let fountain = square(POOL, 28, 28, 31, 31, &[("amenity", "fountain")]);
        assert_eq!(run(&mut lc, &mut heights, &[fountain]), 0);
        assert_eq!(heights, before);
    }
}
