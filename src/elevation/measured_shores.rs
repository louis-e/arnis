//! A fine terrain model often has perfectly level water right up to a measured
//! bank. Use it where a mapped canal is missing from the coarser land cover, or
//! where the land cover still shows the sea over a now raised, mapped beach.
//! No inference from elevation alone, and no search for a global sea level.

use super::{detail::cell_coords, postprocess::WATER_UP_TOLERANCE_M, provider::SourcePixels};
use crate::coordinate_system::geographic::LLBBox;
use crate::land_cover::{
    compute_water_distance, LandCoverData, LC_BARE, LC_BEACH, LC_BUILT_UP, LC_WATER,
};
use std::collections::HashMap;

type Point = (f64, f64);

#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Shores {
    pub canals: Vec<Vec<Point>>,
    pub beaches: Vec<Vec<Point>>,
}

fn present(tags: &HashMap<String, String>, key: &str) -> bool {
    tags.get(key)
        .is_some_and(|s| !matches!(s.as_str(), "no" | "false" | "0"))
}

pub(super) fn canal(tags: &HashMap<String, String>) -> bool {
    let inactive = [
        "disused",
        "abandoned",
        "dry",
        "construction",
        "proposed",
        "derelict",
    ];
    let excluded = [
        "covered",
        "bridge",
        "area",
        "lock",
        "intermittent",
        "seasonal",
    ];
    tags.get("waterway").is_some_and(|v| v == "canal")
        && !tags.contains_key("width")
        && !tags.contains_key("natural")
        && !crate::element_processing::waterways::is_underground_waterway(tags)
        && tags.get("location").is_none_or(|v| v == "surface")
        && !inactive.iter().chain(&excluded).any(|k| present(tags, k))
        && !["status", "waterway:status", "canal", "usage"]
            .iter()
            .any(|&k| tags.get(k).is_some_and(|s| inactive.contains(&s.as_str())))
}

pub(super) fn beach(tags: &HashMap<String, String>) -> bool {
    tags.get("natural").is_some_and(|v| v == "beach")
        && tags.get("surface").is_none_or(|v| v == "sand")
        && tags.get("area").is_none_or(|v| v != "no")
        && !present(tags, "tidal")
        && !present(tags, "intermittent")
}

// Sub-metre relief needs a local terrain model. GLO-30 can be resampled
// into the finest zoom, so require coverage information as well.
const MAX_PIXEL_M: f32 = 2.0;
const FLAT_M: f64 = 0.10;
const BANK_M: f64 = 0.65;

pub(super) fn usable(source: &SourcePixels, metres: f64) -> bool {
    (0.1..=1.5).contains(&metres)
        && source.knows_surface_model()
        && (0..source.height()).any(|z| source.row(z).runs().iter().any(|&(_, m)| m <= MAX_PIXEL_M))
}

// Row coordinates for either orientation. A cross section on a north-south
// reach runs along a row, and on an east-west reach along a column.
#[derive(Clone, Copy)]
struct Profile<'a> {
    heights: &'a [Vec<f64>],
    source: &'a SourcePixels,
    metres: f64,
    across_z: bool,
}

// Keep observations independent of direction and polygon order. A span of
// reclaimed sand must never become evidence of dry land for another scan.
struct Span {
    across_z: bool,
    z: i32,
    lo: i32,
    hi: i32,
}

fn orient<T>((x, z): (T, T), across_z: bool) -> (T, T) {
    if across_z {
        (z, x)
    } else {
        (x, z)
    }
}

fn apply(grid: &mut [Vec<u8>], spans: Vec<Span>, class: u8) -> usize {
    let mut count = 0;
    for span in spans {
        for i in span.lo..=span.hi {
            let (x, z) = orient((i, span.z), span.across_z);
            let current = &mut grid[z as usize][x as usize];
            // Leave all existing dry classifications intact on the beach.
            if class == LC_WATER || *current == LC_WATER {
                count += usize::from(*current != class);
                *current = class;
            }
        }
    }
    count
}

impl Profile<'_> {
    fn cells(self, metres: f64) -> i32 {
        (metres / self.metres).ceil() as i32
    }

    fn span(self, z: i32, a: i32, b: i32) -> Span {
        Span {
            across_z: self.across_z,
            z,
            lo: a.min(b),
            hi: a.max(b),
        }
    }

    fn cell(self, x: i32, z: i32) -> (usize, usize) {
        orient((x as usize, z as usize), self.across_z)
    }

    fn level(self, x: i32, z: i32) -> Option<f64> {
        let (x, z) = self.cell(x, z);
        let y = *self.heights.get(z)?.get(x)?;
        (y.is_finite() && self.source.at(x, z) <= MAX_PIXEL_M).then_some(y)
    }

    // Only the flat part is water. It has to end at a bank, not a crop edge,
    // a drop or a long slope. The last few mixed pixels can rise gradually.
    fn bank(self, x: i32, z: i32, level: f64, step: i32) -> Option<i32> {
        let mut wet = 0;
        for d in 1..=self.cells(24.0) {
            let rise = self.level(x + step * d, z)? - level;
            if rise < -FLAT_M || f64::from(d - wet) * self.metres > 5.0 {
                return None;
            }
            if rise >= BANK_M {
                return (f64::from(wet) * self.metres >= 4.0).then_some(wet);
            }
            if rise <= FLAT_M && wet == d - 1 {
                wet = d;
            }
        }
        None
    }

    // Target the places where the urban blur can erase a canal.
    // Look one smoothing radius past each bank. Wetlands have their own
    // surface water and should not be drawn down to a nearby canal.
    fn developed(self, grid: &[Vec<u8>], z: i32, edge: i32, step: i32) -> bool {
        (1..=self.cells(30.0)).any(|d| {
            let (x, z) = self.cell(edge + step * d, z);
            grid.get(z).and_then(|row| row.get(x)) == Some(&LC_BUILT_UP)
        })
    }

    fn channel(self, grid: &[Vec<u8>], a: Point, b: Point, water: &mut Vec<Span>) {
        let (a, b) = (orient(a, self.across_z), orient(b, self.across_z));
        let (a, b) = if b.1 < a.1 { (b, a) } else { (a, b) };
        if b.1 <= a.1 {
            return;
        }
        let (rows, _) = orient((grid.len(), grid[0].len()), self.across_z);
        let mut spans = Vec::new();
        let axis = |z: i32| (a.0 + (b.0 - a.0) * (f64::from(z) - a.1) / (b.1 - a.1)).round() as i32;
        let start = (a.1.round() as i32).max(0);
        let end = (b.1.round() as i32).min(rows as i32 - 1);
        for z in start..=end {
            let x = axis(z);
            let Some(level) = self.level(x, z) else {
                continue;
            };
            let (Some(left), Some(right)) = (self.bank(x, z, level, -1), self.bank(x, z, level, 1))
            else {
                continue;
            };
            // Both edges should be about equally far from the mapped axis.
            if left.max(right) <= 2 * left.min(right) {
                spans.push((z, x - left, x + right, level));
            }
        }
        // A single flat cross section through a slope is not a canal. Check
        // the whole reach too: a gentle grade can look flat one row at a time.
        for run in spans.chunk_by(|a, b| b.0 == a.0 + 1 && (a.3 - b.3).abs() <= FLAT_M) {
            if run.len() as f64 * self.metres < 5.0
                || run.iter().any(|span| (span.3 - run[0].3).abs() > FLAT_M)
            {
                continue;
            }
            // Look at the reach as a whole; skipping a single unbuilt plot
            // would leave a notch in an otherwise continuous waterfront.
            let urban = run
                .iter()
                .filter(|&&(z, lo, hi, _)| {
                    self.developed(grid, z, lo, -1) && self.developed(grid, z, hi, 1)
                })
                .count();
            if urban * 4 < run.len() {
                continue;
            }
            water.extend(run.iter().map(|&(z, lo, hi, _)| self.span(z, lo, hi)));
            // A side branch interrupts one bank near a junction. Continue the
            // last measured section by at most one channel width to a mapped
            // endpoint, only across the same unbroken plane of water.
            for ((z, lo, hi, level), step, stop) in
                [(run[0], -1, start), (run[run.len() - 1], 1, end)]
            {
                let gap = (stop - z).abs();
                if gap == 0 || gap > hi - lo {
                    continue;
                }
                let flat = |x, row| {
                    self.level(x, row)
                        .is_some_and(|h| (h - level).abs() <= FLAT_M)
                };
                for d in 1..=gap {
                    let row = z + step * d;
                    let x = axis(row);
                    if !flat(x, row) {
                        break;
                    }
                    let bound = |side: i32, reach: i32| {
                        let mut edge = x;
                        for _ in 0..reach {
                            if !flat(edge + side, row) {
                                break;
                            }
                            edge += side;
                        }
                        edge
                    };
                    water.push(self.span(row, bound(-1, axis(z) - lo), bound(1, hi - axis(z))));
                }
            }
        }
    }

    // A survey can include the sloping foreshore at the edge of a beach.
    // Find a continuous ten metres of level water within three land-cover
    // pixels beyond it. Do not look across dry ground or a gap in coverage.
    fn offshore(self, grid: &[Vec<u8>], z: i32, sea: i32, step: i32) -> Option<f64> {
        let mut level = 0.0;
        let mut run = 0;
        for d in 1..=self.cells(30.0) {
            let i = sea + step * d;
            let y = self.level(i, z)?;
            let (x, row) = self.cell(i, z);
            if grid[row][x] != LC_WATER {
                return None;
            }
            if run == 0 || (y - level).abs() > FLAT_M {
                level = y;
                run = 0;
            }
            run += 1;
            if f64::from(run) * self.metres >= 10.0 {
                return Some(level);
            }
        }
        None
    }

    // Beach outlines can extend to low tide. Reclaim only a continuous
    // raised strand inside the outline, attached to at least three metres
    // of dry ground. The anchor may be up to two pixels behind the beach.
    fn strand(
        self,
        grid: &[Vec<u8>],
        z: i32,
        land: i32,
        sea: i32,
        edges: &mut Vec<Span>,
    ) -> Option<Span> {
        let step = (sea - land).signum();
        let level = self.offshore(grid, z, sea, step)?;
        let wet = |i| {
            let (x, row) = self.cell(i, z);
            grid[row][x] == LC_WATER
        };
        let mut dry = 0;
        let mut margin = land;
        for d in 0..=self.cells(20.0) {
            let i = land - step * d;
            let rise = self.level(i, z)? - level;
            if rise < BANK_M {
                return None;
            }
            if wet(i) {
                dry = 0;
                // Cutting off the sea can strand water behind the beach.
                // Keep the connected margin the usual water repair would
                // have marked too high while still at the offshore level.
                if i + step == margin && rise > WATER_UP_TOLERANCE_M {
                    margin = i;
                }
            } else {
                dry += 1;
                if dry >= self.cells(3.0) {
                    break;
                }
            }
        }
        if dry < self.cells(3.0) {
            return None;
        }
        let mut cells = (0..=(sea - land).abs())
            .map(|d| land + step * d)
            .take_while(|&i| self.level(i, z).is_some_and(|y| y - level >= BANK_M))
            .filter(|&i| wet(i));
        let first = cells.next()?;
        if first == land && margin != land {
            edges.push(self.span(z, land - step, margin));
        }
        Some(self.span(z, first, cells.last().unwrap_or(first)))
    }

    fn beach(self, grid: &[Vec<u8>], ring: &[Point], sand: &mut Vec<Span>, fringe: &mut Vec<Span>) {
        let (rows, cols) = orient((grid.len(), grid[0].len()), self.across_z);
        // Sweep only crossing edges. A long coast may have thousands of
        // vertices, but usually only two edges intersect any given row.
        let mut edges = Vec::new();
        for edge in ring.windows(2) {
            let (mut a, mut b) = (
                orient(edge[0], self.across_z),
                orient(edge[1], self.across_z),
            );
            if a.1 > b.1 {
                std::mem::swap(&mut a, &mut b);
            }
            let start = (a.1.ceil() as i32).max(0);
            let stop = (b.1.ceil() as i32).min(rows as i32);
            if start < stop {
                edges.push((start, stop, a, b));
            }
        }
        edges.sort_unstable_by_key(|e| e.0);
        let Some(&(lo, ..)) = edges.first() else {
            return;
        };
        let hi = edges.iter().map(|e| e.1).max().unwrap_or(lo);
        let mut next = edges.into_iter().peekable();
        let mut active: Vec<(i32, i32, Point, Point)> = Vec::new();
        let mut cuts = Vec::new();
        for z in lo..hi {
            active.retain(|e| e.1 > z);
            while let Some(edge) = next.next_if(|e| e.0 == z) {
                active.push(edge);
            }
            cuts.clear();
            for &(_, _, a, b) in &active {
                cuts.push(a.0 + (b.0 - a.0) * (f64::from(z) - a.1) / (b.1 - a.1));
            }
            cuts.sort_unstable_by(f64::total_cmp);
            for &[left, right] in cuts.as_chunks::<2>().0 {
                let a = (left.ceil() as i32).max(0);
                let b = (right.floor() as i32).min(cols as i32 - 1);
                if a < b {
                    sand.extend(self.strand(grid, z, a, b, fringe));
                    sand.extend(self.strand(grid, z, b, a, fringe));
                }
            }
        }
    }
}

impl Shores {
    pub(super) fn restore(
        &self,
        heights: &[Vec<f64>],
        lc: &mut LandCoverData,
        source: &SourcePixels,
        bbox: &LLBBox,
        metres: f64,
    ) {
        let (w, h) = (lc.width, lc.height);
        if w < 2
            || h < 2
            || (self.canals.is_empty() && self.beaches.is_empty())
            || heights.len() != h
            || heights.iter().any(|r| r.len() != w)
            || lc.grid.len() != h
            || lc.grid.iter().any(|r| r.len() != w)
            || h != source.height()
        {
            return;
        }
        let cell = |p: &Point| cell_coords(bbox, (w, h), *p);
        let profile = |across_z| Profile {
            heights,
            source,
            metres,
            across_z,
        };
        let mut strands = Vec::new();
        let mut fringe = Vec::new();
        for way in &self.beaches {
            if way.len() < 4 || way.first() != way.last() {
                continue;
            }
            let ring: Vec<_> = way.iter().map(cell).collect();
            for across_z in [false, true] {
                profile(across_z).beach(&lc.grid, &ring, &mut strands, &mut fringe);
            }
        }
        let mut water = Vec::new();
        for way in &self.canals {
            if way.first() == way.last() {
                continue;
            }
            for pair in way.windows(2) {
                let (a, b) = (cell(&pair[0]), cell(&pair[1]));
                let across_z = (a.0 - b.0).abs() > (a.1 - b.1).abs();
                profile(across_z).channel(&lc.grid, a, b, &mut water);
            }
        }
        let sand = apply(&mut lc.grid, strands, LC_BEACH) + apply(&mut lc.grid, fringe, LC_BARE);
        let wet = apply(&mut lc.grid, water, LC_WATER);
        if wet + sand > 0 {
            lc.water_distance = compute_water_distance(&lc.grid, w, h);
            lc.invalidate_water_blend_grid();
            eprintln!(
                "Measured shores: {wet} canal cells restored, {sand} beach cells returned to land"
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::elevation::provider::SourceRow;

    const N: usize = 64;

    fn canal_cells(p: Profile<'_>, grid: &mut [Vec<u8>], a: Point, b: Point) -> usize {
        let mut water = Vec::new();
        p.channel(grid, a, b, &mut water);
        apply(grid, water, LC_WATER)
    }

    fn source(metres: f32, surface: bool) -> SourcePixels {
        let mut row = SourceRow::default();
        row.push(0, metres);
        let mut source = SourcePixels::new(vec![row; N]);
        let (w, h) = SourcePixels::lattice_dims(N, N, 8);
        source.mark_surface_model(N, 8, vec![surface; w * h], 30.0);
        source
    }

    fn cover(grid: Vec<Vec<u8>>) -> LandCoverData {
        LandCoverData {
            water_distance: compute_water_distance(&grid, N, N),
            grid,
            water_blend_cache: Default::default(),
            beach_tiles: Default::default(),
            inland_water: Default::default(),
            width: N,
            height: N,
            cells_per_meter: 1.0,
        }
    }

    #[test]
    fn only_measured_ground_and_untagged_widths_are_candidates() {
        assert!(usable(&source(1.0, false), 1.0));
        assert!(!usable(&source(1.0, true), 1.0));
        assert!(!usable(&source(10.0, false), 1.0));
        assert!(!usable(&source(1.0, false), 4.0));
        let tags = HashMap::from([("waterway".to_owned(), "canal".to_owned())]);
        assert!(canal(&tags));
        for (k, v) in [
            ("width", "2"),
            ("tunnel", "culvert"),
            ("layer", "-1"),
            ("bridge", "aqueduct"),
            ("lock", "yes"),
            ("intermittent", "yes"),
            ("covered", "yes"),
            ("location", "underground"),
            ("disused", "yes"),
            ("status", "dry"),
            ("waterway:status", "abandoned"),
            ("construction", "canal"),
            ("canal", "disused"),
            ("waterway", "ditch"),
        ] {
            let mut tags = tags.clone();
            tags.insert(k.to_owned(), v.to_owned());
            assert!(!canal(&tags), "{k}={v}");
        }
        let mut tags = HashMap::from([("natural".to_owned(), "beach".to_owned())]);
        assert!(beach(&tags));
        tags.insert("tidal".to_owned(), "yes".to_owned());
        assert!(!beach(&tags));
    }

    #[test]
    fn a_mapped_canal_follows_both_measured_banks_and_keeps_a_low_island() {
        let source = source(1.0, false);
        let mut terrain = vec![vec![113.0; N]; N];
        for row in &mut terrain {
            row[22..43].fill(111.0);
        }
        // A low island on one bank occupies part of the level channel.
        for row in &mut terrain[26..38] {
            row[22..26].fill(111.8);
        }
        let mut lc = cover(vec![vec![LC_BUILT_UP; N]; N]);
        let shores = Shores {
            canals: vec![vec![(0.0, 32.0), (63.0, 32.0)]],
            ..Default::default()
        };
        let bbox = LLBBox::new(0.0, 0.0, 63.0, 63.0).unwrap();
        let mut wetland = cover(vec![vec![crate::land_cover::LC_WETLAND; N]; N]);
        let old = wetland.grid.clone();
        shores.restore(&terrain, &mut wetland, &source, &bbox, 1.0);
        assert_eq!(wetland.grid, old);
        shores.restore(&terrain, &mut lc, &source, &bbox, 1.0);
        for z in 0..N {
            for x in 0..N {
                assert_eq!(
                    lc.grid[z][x] == LC_WATER,
                    terrain[z][x] == 111.0,
                    "({x},{z})"
                );
                assert_eq!(lc.water_distance[z][x] > 0, lc.grid[z][x] == LC_WATER);
            }
        }
    }

    #[test]
    fn a_branch_does_not_pinch_the_channel_or_cross_a_rise_in_the_bed() {
        let source = source(1.0, false);
        let mut terrain = vec![vec![3.0; N]; N];
        for row in &mut terrain {
            row[26..39].fill(1.0);
        }
        for row in &mut terrain[26..39] {
            row[..26].fill(1.0);
        }
        // The channel loses its left bank at the T. A rise in that reach
        // still stops the extension, even if the plane resumes beyond it.
        terrain[28][36] = 1.3;
        let p = Profile {
            heights: &terrain,
            source: &source,
            metres: 1.0,
            across_z: false,
        };
        let mut grid = vec![vec![LC_BUILT_UP; N]; N];
        canal_cells(p, &mut grid, (32.0, 0.0), (32.0, 32.0));
        assert!(grid[32][26..39].iter().all(|&c| c == LC_WATER));
        assert_eq!(grid[28][35], LC_WATER);
        assert_eq!(grid[28][36], LC_BUILT_UP);
        assert_eq!(grid[28][37], LC_BUILT_UP);
        assert_eq!(grid[33][32], LC_BUILT_UP);
        let mut reversed = vec![vec![LC_BUILT_UP; N]; N];
        canal_cells(p, &mut reversed, (32.0, 32.0), (32.0, 0.0));
        assert_eq!(grid, reversed);
    }

    #[test]
    fn flat_land_a_hillside_and_a_single_bank_are_insufficient() {
        let source = source(1.0, false);
        let mut grid = vec![vec![LC_BUILT_UP; N]; N];
        for terrain in [
            vec![vec![0.0; N]; N],
            (0..N)
                .map(|z| (0..N).map(|x| (x + z) as f64 * 0.4).collect())
                .collect(),
            (0..N)
                .map(|z| {
                    (0..N)
                        .map(|x| z as f64 * 0.06 + if (22..38).contains(&x) { 0.0 } else { 2.0 })
                        .collect()
                })
                .collect(),
            vec![(0..N).map(|x| if x < 20 { 2.0 } else { 0.0 }).collect(); N],
        ] {
            let p = Profile {
                heights: &terrain,
                source: &source,
                metres: 1.0,
                across_z: false,
            };
            assert_eq!(canal_cells(p, &mut grid, (30.0, -500.0), (30.0, 500.0)), 0);
        }
    }

    #[test]
    fn a_beach_needs_raised_sand_attached_to_land_and_measured_open_water() {
        let source = source(1.0, false);
        let mut grid = vec![vec![LC_WATER; N]; N];
        let mut heights = vec![vec![0.0; N]; N];
        for row in &mut grid {
            row[0..18].fill(LC_BUILT_UP);
        }
        for row in &mut heights {
            row[0..31].fill(1.4);
        }
        // Keep a shallow tidal fringe, an isolated hummock and a row where
        // there is no reliable water level offshore.
        heights[20][31..35].fill(0.3);
        heights[20][35..39].fill(1.2);
        heights[21][49..N].fill(2.0);
        grid[22].fill(LC_WATER);
        let mut lc = cover(grid);
        let shores = Shores {
            beaches: vec![vec![
                (58.0, 10.0),
                (58.0, 42.0),
                (5.0, 42.0),
                (5.0, 10.0),
                (58.0, 10.0),
            ]],
            ..Default::default()
        };
        let bbox = LLBBox::new(0.0, 0.0, 63.0, 63.0).unwrap();
        shores.restore(&heights, &mut lc, &source, &bbox, 1.0);
        assert!(lc.grid[20][18..31].iter().all(|&c| c == LC_BEACH));
        assert!(lc.grid[20][31..].iter().all(|&c| c == LC_WATER));
        assert_eq!(lc.grid[20][17], LC_BUILT_UP);
        assert_eq!(lc.grid[21][23], LC_WATER);
        assert_eq!(lc.grid[22][23], LC_WATER);
        assert_eq!(lc.grid[60][23], LC_WATER);
        assert_eq!(lc.water_distance[20][30], 0);
        assert_eq!(lc.water_distance[20][31], 1);
    }

    #[test]
    fn sand_needs_independent_dry_support_even_on_overlapping_outlines() {
        let source = source(1.0, false);
        let mut grid = vec![vec![LC_WATER; N]; N];
        let mut heights = vec![vec![0.0; N]; N];
        for row in &mut grid {
            row[..8].fill(LC_BUILT_UP);
        }
        for row in &mut heights {
            row[..43].fill(1.2);
            for (i, y) in row[43..52].iter_mut().enumerate() {
                *y = 0.6 - i as f64 * 0.06;
            }
        }
        // A high margin behind the outline remains land, as it would
        // while connected to the main body. Only mapped beach becomes sand.
        heights[23][..19].fill(3.0);
        let ring = |l, r| vec![(58.0, l), (58.0, r), (5.0, r), (5.0, l), (58.0, l)];
        let mut shores = Shores {
            beaches: vec![ring(12.0, 36.0), ring(33.0, 43.0)],
            ..Default::default()
        };
        let bbox = LLBBox::new(0.0, 0.0, 63.0, 63.0).unwrap();
        let mut lc = cover(grid.clone());
        shores.restore(&heights, &mut lc, &source, &bbox, 1.0);
        assert_eq!(lc.grid[20][10], LC_WATER);
        assert_eq!(lc.grid[23][10], LC_BARE);
        assert!(lc.grid[20][12..=36].iter().all(|&c| c == LC_BEACH));
        assert_eq!(lc.grid[20][37], LC_WATER);
        shores.beaches.reverse();
        let mut reversed = cover(grid);
        shores.restore(&heights, &mut reversed, &source, &bbox, 1.0);
        assert_eq!(lc.grid, reversed.grid);
    }
}
