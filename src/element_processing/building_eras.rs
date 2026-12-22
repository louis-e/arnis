//! The era of an undated building, read off the dated, unlisted buildings around it.

use std::collections::HashMap;

use fnv::FnvHashMap;

use crate::osm_parser::{
    building_arch_era_dated, building_start_year, era_for_year, is_listed, ArchEra,
    ProcessedElement,
};

/// Neighbours looked at, in metres.
const RADIUS_M: f64 = 120.0;
/// Fewest dated neighbours that decide.
const MIN_DATED: usize = 5;
/// Weighted share one era needs among them.
const MIN_SHARE: f64 = 0.7;

#[derive(Clone, Copy)]
struct Dated {
    x: i32,
    z: i32,
    year: i32,
}

/// Dated buildings on a grid of cells one radius wide.
pub struct EraIndex {
    cell: i32,
    radius: i32,
    grid: FnvHashMap<(i32, i32), Vec<Dated>>,
}

/// Era bin of a year, as `era_for_year` draws it.
fn bin(era: ArchEra) -> usize {
    match era {
        ArchEra::PostWarPanel => 1,
        ArchEra::Contemporary => 2,
        _ => 0,
    }
}

impl EraIndex {
    pub fn build(elements: &[ProcessedElement], scale: f64) -> Self {
        let radius = (RADIUS_M * scale).round().max(1.0) as i32;
        let mut grid: FnvHashMap<(i32, i32), Vec<Dated>> = FnvHashMap::default();
        for e in elements {
            let ProcessedElement::Way(w) = e else {
                continue;
            };
            if !w.tags.contains_key("building") || w.nodes.len() < 3 {
                continue;
            }
            if is_listed(&w.tags) {
                continue;
            }
            let Some(year) = building_start_year(&w.tags) else {
                continue;
            };
            // A named style says more than the date: those are not ordinary fabric.
            if building_arch_era_dated(&w.tags, Some(year)) != era_for_year(year) {
                continue;
            }
            let (x, z) = centroid(w.nodes.iter().map(|n| (n.x, n.z)));
            grid.entry((x.div_euclid(radius), z.div_euclid(radius)))
                .or_default()
                .push(Dated { x, z, year });
        }
        for v in grid.values_mut() {
            v.sort_unstable_by_key(|d| (d.x, d.z, d.year));
        }
        Self {
            cell: radius,
            radius,
            grid,
        }
    }

    /// The era most of the dated buildings around `(x, z)` share, and their middle year,
    /// where at least five are dated and seven in ten by weight agree.
    pub fn infer(&self, x: i32, z: i32) -> Option<(ArchEra, i32)> {
        let (cx, cz) = (x.div_euclid(self.cell), z.div_euclid(self.cell));
        let r2 = i64::from(self.radius).pow(2);
        let mut found: Vec<(f64, i32, usize)> = Vec::new();
        for gx in cx - 1..=cx + 1 {
            for gz in cz - 1..=cz + 1 {
                for d in self.grid.get(&(gx, gz)).into_iter().flatten() {
                    let (dx, dz) = (i64::from(d.x - x), i64::from(d.z - z));
                    let dist2 = dx * dx + dz * dz;
                    if dist2 > r2 || dist2 == 0 {
                        continue;
                    }
                    let w = 1.0 / ((dist2 as f64).sqrt() + 10.0);
                    found.push((w, d.year, bin(era_for_year(d.year))));
                }
            }
        }
        if found.len() < MIN_DATED {
            return None;
        }
        let mut weight = [0.0f64; 3];
        for &(w, _, b) in &found {
            weight[b] += w;
        }
        let total: f64 = weight.iter().sum();
        let (b, &top) = weight
            .iter()
            .enumerate()
            .max_by(|a, b| a.1.total_cmp(b.1))?;
        if top < MIN_SHARE * total {
            return None;
        }
        let mut years: Vec<(i32, f64)> = found
            .iter()
            .filter(|f| f.2 == b)
            .map(|f| (f.1, f.0))
            .collect();
        years.sort_unstable_by_key(|y| y.0);
        let mut acc = 0.0;
        let year = years
            .iter()
            .find(|y| {
                acc += y.1;
                acc >= top / 2.0
            })
            .map_or(years[0].0, |y| y.0);
        // Only a pre-war majority dates a building: a post-war estate mixes its decades.
        let era = era_for_year(year);
        (era == ArchEra::TraditionalPreWar).then_some((era, year))
    }
}

/// Whether a building may take its neighbours' era: houses, flats and small mixed-use
/// fabric of five storeys or fewer on a modest plot, not towers, halls or institutions.
pub fn takes_neighbours_era(tags: &HashMap<String, String>, footprint_m2: f64) -> bool {
    // One typed by its use looks like the plain building it is mapped as.
    let kind = tags.contains_key(crate::osm_parser::KIND_FROM_USE_TAG)
        || tags.get("building").is_some_and(|b| {
            matches!(
                b.as_str(),
                "yes"
                    | "house"
                    | "detached"
                    | "semidetached_house"
                    | "terrace"
                    | "townhouse"
                    | "residential"
                    | "apartments"
                    | "commercial"
                    | "retail"
            )
        });
    let number = |k: &str| {
        tags.get(k)
            .and_then(|v| v.trim().trim_end_matches('m').trim().parse::<f64>().ok())
    };
    // An institution keeps its own look whatever its neighbours' age.
    let institution = [
        "amenity",
        "office",
        "government",
        "healthcare",
        "tourism",
        "historic",
        "religion",
        "public_transport",
        "military",
    ]
    .iter()
    .any(|k| tags.contains_key(*k));
    kind && !institution
        && number("building:levels").is_none_or(|l| l <= 5.0)
        && number("height").is_none_or(|h| h <= 20.0)
        && footprint_m2 <= 1500.0
}

fn centroid(points: impl Iterator<Item = (i32, i32)>) -> (i32, i32) {
    let (mut sx, mut sz, mut n) = (0i64, 0i64, 0i64);
    for (x, z) in points {
        sx += i64::from(x);
        sz += i64::from(z);
        n += 1;
    }
    let n = n.max(1);
    ((sx / n) as i32, (sz / n) as i32)
}

/// Centre of a building's outline, where its era is looked up.
pub fn outline_centre(nodes: &[crate::osm_parser::ProcessedNode]) -> (i32, i32) {
    centroid(nodes.iter().map(|n| (n.x, n.z)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::osm_parser::{ProcessedNode, ProcessedWay};
    use std::collections::HashMap;

    fn dated(
        id: u64,
        x: i32,
        z: i32,
        year: Option<&str>,
        extra: &[(&str, &str)],
    ) -> ProcessedElement {
        let mut tags: HashMap<String, String> = HashMap::new();
        tags.insert("building".into(), "yes".into());
        if let Some(y) = year {
            tags.insert("start_date".into(), y.into());
        }
        for (k, v) in extra {
            tags.insert((*k).into(), (*v).into());
        }
        let node = |i: u64, x: i32, z: i32| ProcessedNode {
            id: id * 10 + i,
            tags: Default::default(),
            x,
            z,
        };
        ProcessedElement::Way(ProcessedWay {
            id,
            nodes: vec![
                node(0, x, z),
                node(1, x + 6, z),
                node(2, x + 6, z + 6),
                node(3, x, z + 6),
                node(0, x, z),
            ],
            tags,
        })
    }

    #[test]
    fn a_clear_pre_war_majority_dates_the_undated() {
        let mut els: Vec<ProcessedElement> = (0..6)
            .map(|i| dated(i + 1, i as i32 * 15, 0, Some("1890"), &[]))
            .collect();
        els.push(dated(20, 40, 30, Some("1965"), &[]));
        let index = EraIndex::build(&els, 1.0);
        let (era, year) = index.infer(40, 10).expect("six of seven are pre-war");
        assert_eq!(era, ArchEra::TraditionalPreWar);
        assert_eq!(year, 1890);
    }

    #[test]
    fn a_post_war_majority_dates_nothing() {
        let els: Vec<ProcessedElement> = (0..7)
            .map(|i| dated(i + 1, i as i32 * 15, 0, Some("1965"), &[]))
            .collect();
        assert!(EraIndex::build(&els, 1.0).infer(40, 10).is_none());
    }

    #[test]
    fn only_modest_houses_and_flats_take_their_neighbours_era() {
        let tags = |kv: &[(&str, &str)]| -> HashMap<String, String> {
            kv.iter()
                .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
                .collect()
        };
        assert!(takes_neighbours_era(
            &tags(&[("building", "apartments")]),
            400.0
        ));
        assert!(!takes_neighbours_era(
            &tags(&[("building", "apartments"), ("building:levels", "9")]),
            400.0
        ));
        assert!(!takes_neighbours_era(&tags(&[("building", "yes")]), 4000.0));
        assert!(!takes_neighbours_era(
            &tags(&[("building", "school")]),
            400.0
        ));
        assert!(!takes_neighbours_era(
            &tags(&[("building", "yes"), ("amenity", "townhall")]),
            400.0
        ));
        assert!(!takes_neighbours_era(
            &tags(&[("building", "yes"), ("office", "government")]),
            400.0
        ));
        assert!(!takes_neighbours_era(
            &tags(&[("building", "yes"), ("height", "35")]),
            400.0
        ));
    }

    #[test]
    fn too_few_or_mixed_neighbours_leave_it_unknown() {
        let few: Vec<ProcessedElement> = (0..4)
            .map(|i| dated(i + 1, i as i32 * 15, 0, Some("1965"), &[]))
            .collect();
        assert!(EraIndex::build(&few, 1.0).infer(20, 10).is_none());
        let mixed: Vec<ProcessedElement> = (0..8)
            .map(|i| {
                let y = if i % 2 == 0 { "1900" } else { "1990" };
                dated(i + 1, i as i32 * 12, 0, Some(y), &[])
            })
            .collect();
        assert!(EraIndex::build(&mixed, 1.0).infer(45, 10).is_none());
        // Far away neighbours say nothing.
        let far: Vec<ProcessedElement> = (0..6)
            .map(|i| dated(i + 1, 1000 + i as i32 * 15, 0, Some("1965"), &[]))
            .collect();
        assert!(EraIndex::build(&far, 1.0).infer(0, 0).is_none());
    }

    #[test]
    fn listed_buildings_do_not_vote() {
        let els: Vec<ProcessedElement> = (0..6)
            .map(|i| dated(i + 1, i as i32 * 15, 0, Some("1700"), &[("heritage", "4")]))
            .collect();
        assert!(EraIndex::build(&els, 1.0).infer(40, 10).is_none());
    }
}
