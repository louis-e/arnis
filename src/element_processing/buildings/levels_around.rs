//! Storeys mapped around a building without its own: what its guess starts from.

use super::*;
use crate::osm_parser::ProcessedElement;

/// The storeys of like buildings around an untagged one, or `CLOSE`.
pub(super) const TAG: &str = "arnis:levels_around";
/// Small flats in a closely built block with no levels mapped around.
pub(super) const CLOSE: &str = "close";

/// How far around like buildings count, the nearer first, in metres.
const REACHES_M: [f64; 2] = [70.0, 150.0];
/// Fewest like buildings that say something of the storeys here.
const LEAST_LIKE: usize = 3;
/// As many like buildings also give the storeys here a storey's spread.
const ENOUGH_FOR_SPREAD: usize = 5;
/// Like buildings have between this share and its inverse of the footprint.
const LEAST_SIZE_SHARE: f64 = 0.4;
/// Half the side of the square whose built share is taken, in metres.
const BLOCK_M: f64 = 50.0;

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    House,
    Flats,
    Plain,
    Office,
    Shop,
    Hotel,
    /// Neither a guess is made for it nor one taken from it.
    Other,
}

impl Kind {
    fn of(tags: &HashMap<String, String>) -> Self {
        let kind = tags.get("building").map_or("yes", String::as_str);
        match untaken_type(kind, tags) {
            "yes" if whole_for_a_use(tags) => Kind::Other,
            "house" | "detached" | "semidetached_house" | "terrace" | "bungalow" | "villa"
            | "farm" => Kind::House,
            "residential" | "apartments" | "dormitory" => Kind::Flats,
            "yes" => Kind::Plain,
            "office" => Kind::Office,
            "commercial" => Kind::Shop,
            "hotel" => Kind::Hotel,
            _ => Kind::Other,
        }
    }

    /// Whether homes of this kind also go by the untyped buildings around.
    fn goes_by_plain(self) -> bool {
        matches!(self, Kind::House | Kind::Flats)
    }
}

/// Whether an untyped building is all of a use that needs its own height, not storeys of flats
/// over a shop, an office or a hotel.
fn whole_for_a_use(tags: &HashMap<String, String>) -> bool {
    const OWN_HEIGHT: [&str; 7] = [
        "leisure",
        "power",
        "industrial",
        "man_made",
        "railway",
        "aeroway",
        "military",
    ];
    let one_of = |key: &str, values: &[&str]| tags.get(key).is_some_and(|v| values.contains(&&**v));
    let other_than = |key: &str, values: &[&str]| tags.contains_key(key) && !one_of(key, values);
    OWN_HEIGHT.iter().any(|k| tags.contains_key(*k))
        || one_of(
            "shop",
            &[
                "supermarket",
                "wholesale",
                "doityourself",
                "trade",
                "mall",
                "department_store",
                "car",
                "garden_centre",
            ],
        )
        || other_than(
            "amenity",
            &[
                "restaurant",
                "cafe",
                "bar",
                "pub",
                "fast_food",
                "ice_cream",
                "bank",
                "pharmacy",
                "doctors",
                "dentist",
            ],
        )
        || other_than(
            "tourism",
            &["hotel", "hostel", "guest_house", "apartment", "chalet"],
        )
        || other_than(
            "building:use",
            &[
                "residential",
                "apartments",
                "house",
                "commercial",
                "retail",
                "office",
                "hotel",
            ],
        )
}

struct Site {
    element: usize,
    kind: Kind,
    x: f64,
    z: f64,
    area_m2: f64,
    levels: Option<f64>,
}

fn rings(element: &ProcessedElement) -> Vec<&[ProcessedNode]> {
    match element {
        ProcessedElement::Way(w) => vec![w.nodes.as_slice()],
        ProcessedElement::Relation(r) => r
            .members
            .iter()
            .filter(|m| m.role == ProcessedMemberRole::Outer)
            .map(|m| m.way.nodes.as_slice())
            .collect(),
        ProcessedElement::Node(_) => Vec::new(),
    }
}

fn mapped_levels(tags: &HashMap<String, String>) -> Option<f64> {
    tags.get("building:levels")
        .and_then(|l| l.trim().parse::<f64>().ok())
        .filter(|l| l.is_finite() && *l >= 1.0)
}

/// Buildings, sorted by the grid cell they stand in.
struct Grid<'a> {
    sites: &'a [Site],
    index: Vec<((i32, i32), u32)>,
    scale: f64,
}

impl<'a> Grid<'a> {
    fn cell(v: f64, scale: f64) -> i32 {
        (v / (BLOCK_M * scale)).floor() as i32
    }

    fn new(sites: &'a [Site], scale: f64, keep: impl Fn(&Site) -> bool) -> Self {
        let mut index: Vec<((i32, i32), u32)> = sites
            .iter()
            .enumerate()
            .filter(|(_, s)| keep(s))
            .map(|(i, s)| ((Self::cell(s.x, scale), Self::cell(s.z, scale)), i as u32))
            .collect();
        index.sort_unstable();
        Self {
            sites,
            index,
            scale,
        }
    }

    /// The sites within `reach` metres of `at` along both axes, itself among them.
    fn around(&self, at: &Site, reach: f64) -> impl Iterator<Item = &'a Site> + '_ {
        let r = reach * self.scale;
        let (x, z) = (at.x, at.z);
        let rows = Self::cell(z - r, self.scale)..=Self::cell(z + r, self.scale);
        (Self::cell(x - r, self.scale)..=Self::cell(x + r, self.scale)).flat_map(move |cx| {
            let from = self
                .index
                .partition_point(|&(c, _)| c < (cx, *rows.start()));
            let end = *rows.end();
            self.index[from..]
                .iter()
                .take_while(move |&&((x, z), _)| x == cx && z <= end)
                .map(move |&(_, i)| &self.sites[i as usize])
                .filter(move |s| (s.x - x).abs() <= r && (s.z - z).abs() <= r)
        })
    }
}

/// Storeys like buildings around agree on: one of theirs within a storey of the median.
fn storeys_around(grid: &Grid, site: &Site, seed: u64) -> Option<f64> {
    let like = |other: &Site, plain: bool| {
        (other.kind == site.kind || (plain && other.kind == Kind::Plain))
            && other.area_m2 >= site.area_m2 * LEAST_SIZE_SHARE
            && other.area_m2 * LEAST_SIZE_SHARE <= site.area_m2
    };
    for reach in REACHES_M {
        let near = |other: &Site| (other.x - site.x).hypot(other.z - site.z) <= reach * grid.scale;
        for plain in [false, true] {
            if plain && !site.kind.goes_by_plain() {
                continue;
            }
            let mut storeys: Vec<f64> = grid
                .around(site, reach)
                .filter(|s| like(s, plain) && near(s))
                .filter_map(|s| s.levels)
                .collect();
            if storeys.len() < LEAST_LIKE {
                continue;
            }
            storeys.sort_by(f64::total_cmp);
            let median = storeys[(storeys.len() - 1) / 2];
            // A handful says no more than its median.
            let spread = if storeys.len() < ENOUGH_FOR_SPREAD {
                0.0
            } else {
                1.0
            };
            storeys.retain(|l| (l - median).abs() <= spread);
            let i = element_rng(seed ^ 0x1E7E_15A2_0000_0001).random_range(0..storeys.len());
            return Some(storeys[i].round().clamp(1.0, MAX_RISEN_STOREYS));
        }
    }
    None
}

/// Tags every untagged home, office and hotel with the storeys mapped around it. `pieces` for a
/// One World, whose pieces each see other neighbours: there a home goes by its outline alone.
pub fn mark(elements: &mut [ProcessedElement], scale: f64, pieces: bool) {
    let m2 = scale * scale;
    let mut sites: Vec<Site> = Vec::new();
    // Untagged ones: the site and whether another area may build a part of it.
    let mut untagged: Vec<(u32, bool)> = Vec::new();
    for (element, e) in elements.iter().enumerate() {
        let tags = match e {
            ProcessedElement::Way(w) => &w.tags,
            ProcessedElement::Relation(r) => &r.tags,
            ProcessedElement::Node(_) => continue,
        };
        if !tags.contains_key("building")
            || tags.contains_key("building:part")
            || is_underground_building(tags)
        {
            continue;
        }
        let rings = rings(e);
        // A ring in pieces gives no size to compare.
        let closed = |r: &&[ProcessedNode]| {
            r.len() >= 4 && (r[0].x, r[0].z) == (r[r.len() - 1].x, r[r.len() - 1].z)
        };
        let Some(ring) = rings.first().filter(|_| rings.iter().all(closed)) else {
            continue;
        };
        let n = ring.len() as f64;
        let landmark = landmark_neighbour(tags) || lifted_off_the_ground(tags);
        let levels = mapped_levels(tags).filter(|_| !landmark);
        let site = Site {
            element,
            kind: Kind::of(tags),
            x: ring.iter().map(|p| f64::from(p.x)).sum::<f64>() / n,
            z: ring.iter().map(|p| f64::from(p.z)).sum::<f64>() / n,
            area_m2: rings.iter().map(|r| ring_area_blocks(r)).sum::<f64>() / m2,
            levels,
        };
        let kind = tags.get("building").map_or("yes", String::as_str);
        if !landmark
            && site.kind != Kind::Other
            && site.area_m2 >= MIN_RISING_M2
            && !has_mapped_height(tags)
            && may_rise_to_neighbours(kind, tags)
        {
            let cut = pieces || crate::models_3d::whole_footprint(tags).is_some();
            untagged.push((sites.len() as u32, cut));
        }
        sites.push(site);
    }
    if untagged.is_empty() {
        return;
    }
    let mapped = Grid::new(&sites, scale, |s| s.levels.is_some());
    let mut marks: Vec<(usize, String)> = Vec::new();
    let mut open: Vec<u32> = Vec::new();
    for (i, cut) in untagged {
        let site = &sites[i as usize];
        // Both parts of an outline must come out alike, so they go by no neighbour.
        if cut {
            if site.kind == Kind::Flats {
                marks.push((site.element, CLOSE.to_string()));
            }
        } else if let Some(l) = storeys_around(&mapped, site, elements[site.element].id()) {
            marks.push((site.element, l.to_string()));
        } else if site.kind == Kind::Flats {
            open.push(i);
        }
    }
    if !open.is_empty() {
        let grid = Grid::new(&sites, scale, |_| true);
        let bounds = sites.iter().fold(
            (f64::MAX, f64::MAX, f64::MIN, f64::MIN),
            |(x0, z0, x1, z1), s| (x0.min(s.x), z0.min(s.z), x1.max(s.x), z1.max(s.z)),
        );
        for (&i, walls) in open.iter().zip(walls_shared(elements, &sites, &open)) {
            let site = &sites[i as usize];
            if closely_built(&grid, site, walls, bounds) {
                marks.push((site.element, CLOSE.to_string()));
            }
        }
    }
    for (element, mark) in marks {
        let tags = match &mut elements[element] {
            ProcessedElement::Way(w) => &mut w.tags,
            ProcessedElement::Relation(r) => &mut r.tags,
            ProcessedElement::Node(_) => continue,
        };
        tags.insert(TAG.to_string(), mark);
    }
}

/// How many buildings each of `open` shares a wall with, sheds and garages left out.
fn walls_shared(elements: &[ProcessedElement], sites: &[Site], open: &[u32]) -> Vec<u32> {
    let distinct = |site: &Site| {
        let mut ids: Vec<u64> = rings(&elements[site.element])
            .iter()
            .flat_map(|r| r.iter().map(|n| n.id))
            .collect();
        ids.sort_unstable();
        ids.dedup();
        ids
    };
    let mut index: Vec<(u64, u32)> = open
        .iter()
        .enumerate()
        .flat_map(|(o, &i)| {
            distinct(&sites[i as usize])
                .into_iter()
                .map(move |id| (id, o as u32))
        })
        .collect();
    index.sort_unstable();
    let mut walls = vec![0; open.len()];
    for (i, site) in sites.iter().enumerate() {
        if site.area_m2 < 30.0 {
            continue;
        }
        let mut shared: Vec<u32> = Vec::new();
        for id in distinct(site) {
            let from = index.partition_point(|&(n, _)| n < id);
            shared.extend(
                index[from..]
                    .iter()
                    .take_while(|&&(n, _)| n == id)
                    .map(|&(_, o)| o),
            );
        }
        shared.sort_unstable();
        for run in shared.chunk_by(|a, b| a == b) {
            if run.len() >= 2 && open[run[0] as usize] != i as u32 {
                walls[run[0] as usize] += 1;
            }
        }
    }
    walls
}

/// Whether small flats stand in a closely built block, or among big ones, rather than a village.
fn closely_built(grid: &Grid, site: &Site, walls: u32, bounds: (f64, f64, f64, f64)) -> bool {
    let r = BLOCK_M * grid.scale;
    let (x0, z0, x1, z1) = bounds;
    let wide = (site.x + r).min(x1) - (site.x - r).max(x0);
    let deep = (site.z + r).min(z1) - (site.z - r).max(z0);
    let ground = (wide * deep / (grid.scale * grid.scale)).max(BLOCK_M * BLOCK_M);
    let built: f64 = grid.around(site, BLOCK_M).map(|s| s.area_m2).sum();
    let share = built / ground;
    let (big, all) = grid
        .around(site, REACHES_M[0])
        .filter(|s| s.area_m2 >= 30.0)
        .fold((0.0, 0.0), |(big, all), s| {
            let big_here = if s.area_m2 >= HOUSE_FOOTPRINT_M2 {
                s.area_m2
            } else {
                0.0
            };
            (big + big_here, all + s.area_m2)
        });
    let among_big = big >= all * 0.5;
    match walls {
        1.. if share >= 0.4 => true,
        2.. if share >= 0.3 => true,
        _ => among_big && (share >= 0.3 || site.area_m2 >= HOUSE_FOOTPRINT_M2),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lot(id: u64, x: i32, z: i32, size: (i32, i32), tags: &[(&str, &str)]) -> ProcessedElement {
        let at = |x: i32, z: i32| ProcessedNode {
            id: ((x as u64) << 32) | z as u64,
            tags: Default::default(),
            x,
            z,
        };
        let (w, d) = size;
        ProcessedElement::Way(ProcessedWay {
            id,
            nodes: vec![
                at(x, z),
                at(x + w, z),
                at(x + w, z + d),
                at(x, z + d),
                at(x, z),
            ],
            tags: tags
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
        })
    }

    fn guess(element: &ProcessedElement, area: usize) -> f64 {
        let ProcessedElement::Way(w) = element else {
            panic!()
        };
        match infer_building_height(&w.tags["building"], &w.tags, area, 1.0, w.id) {
            InferredHeight::Levels(l) => l,
            InferredHeight::HallBlocks(b) => panic!("hall of {b}"),
        }
    }

    // Flats of 110 m² in a row of six-storey ones were guessed at two storeys.
    #[test]
    fn a_home_starts_from_the_storeys_around_it() {
        for (kind, levels, range) in [
            ("apartments", ["5", "6", "6", "7", "30"], 5.0..=7.0),
            ("residential", ["1", "1", "1", "1", "6"], 1.0..=1.0),
            ("house", ["2", "2", "2", "3", "3"], 2.0..=3.0),
            ("yes", ["5", "5", "5", "5", "5"], 5.0..=5.0),
            ("yes", ["15", "15", "15", "16", "16"], 7.0..=7.0),
        ] {
            let mut map: Vec<_> = (0..5)
                .map(|i| {
                    let tags = [("building", kind), ("building:levels", levels[i])];
                    lot(i as u64, 12 * i as i32, 0, (10, 11), &tags)
                })
                .collect();
            map.extend((9..30).map(|id| lot(id, 70, 0, (10, 11), &[("building", kind)])));
            mark(&mut map, 1.0, false);
            for home in &map[5..] {
                let storeys = guess(home, 90);
                assert!(range.contains(&storeys), "{kind} {storeys}");
            }
        }
    }

    #[test]
    fn moving_or_reordering_the_same_map_changes_nothing() {
        let marks = |dx: i32, dz: i32, turned: bool| {
            let mut map: Vec<_> = (0..60)
                .map(|i| {
                    let levels = (3 + i * 7 % 4).to_string();
                    let tags = [("building", "apartments"), ("building:levels", &levels)];
                    let tags = if i % 3 == 0 { &tags[..1] } else { &tags[..] };
                    let (x, z) = (17 * (i % 10), 23 * (i / 10));
                    lot(i as u64, 400 + x + dx, 400 + z + dz, (14, 12), tags)
                })
                .collect();
            if turned {
                map.reverse();
            }
            mark(&mut map, 1.0, false);
            let mut marks: Vec<_> = map
                .iter()
                .map(|e| (e.id(), e.tags().get(TAG).cloned()))
                .collect();
            marks.sort();
            marks
        };
        let want = marks(0, 0, false);
        assert!(want.iter().filter(|(_, m)| m.is_some()).count() == 20);
        for (dx, dz, turned) in [(37, 0, false), (-81, 113, false), (250, -199, true)] {
            assert_eq!(marks(dx, dz, turned), want, "{dx} {dz}");
        }
    }

    // Another kind, a warehouse or a block nine times as big says nothing of a home's storeys.
    #[test]
    fn only_like_buildings_count() {
        let marked = |near: &[(&str, &str)], size: (i32, i32), home: &[(&str, &str)]| {
            let mut map: Vec<_> = (0..4)
                .map(|i| lot(i, 40 * i as i32, 0, size, near))
                .collect();
            map.push(lot(9, 60, 40, (10, 10), home));
            mark(&mut map, 1.0, false);
            map[4].tags().get(TAG).cloned()
        };
        let six = [("building", "apartments"), ("building:levels", "6")];
        let flats = [("building", "apartments")];
        assert_eq!(marked(&six, (10, 10), &flats).as_deref(), Some("6"));
        assert_eq!(marked(&six, (10, 10), &[("building", "yes")]), None);
        assert_eq!(marked(&six, (30, 30), &flats).as_deref(), Some(CLOSE));
        // Three give their median, without the spread of a whole street.
        for id in 0..30 {
            let mut map: Vec<_> = ["5", "6", "7"]
                .iter()
                .enumerate()
                .map(|(i, &l)| {
                    let tags = [("building", "yes"), ("building:levels", l)];
                    lot(i as u64, 40 * i as i32, 0, (10, 10), &tags)
                })
                .collect();
            map.push(lot(100 + id, 40, 40, (10, 10), &[("building", "yes")]));
            mark(&mut map, 1.0, false);
            assert_eq!(map[3].tags().get(TAG).map(String::as_str), Some("6"));
        }
        let hall = [("building", "warehouse"), ("building:levels", "6")];
        assert_eq!(marked(&hall, (10, 10), &flats), None);
        let own = [("building", "apartments"), ("height", "9")];
        assert_eq!(marked(&six, (10, 10), &own), None);
    }

    // Small flats of a dense block with nothing mapped keep the storeys of the big ones.
    #[test]
    fn a_closely_built_block_of_flats_is_no_village() {
        let flats = [("building", "residential")];
        let row = |gap: i32| {
            let mut map: Vec<_> = (0..40)
                .map(|i| {
                    let (x, z) = (10 * (i % 8), (12 + gap) * (i / 8));
                    lot(i as u64 + 1, x, z, (10, 12), &flats)
                })
                .collect();
            mark(&mut map, 1.0, false);
            map
        };
        let dense = row(6);
        let storeys: Vec<f64> = dense.iter().map(|h| guess(h, 100)).collect();
        assert!(storeys.iter().all(|&s| (3.0..=6.0).contains(&s)));
        // The same rows with long gardens between them.
        let village = row(40);
        assert!(village.iter().all(|h| !h.tags().contains_key(TAG)));
        assert!(village.iter().all(|h| guess(h, 100) <= 3.0));
        // A detached block of 300 m² among others of its size.
        let mut blocks: Vec<_> = (0..9)
            .map(|i| {
                lot(
                    i + 1,
                    45 * (i as i32 % 3),
                    45 * (i as i32 / 3),
                    (15, 20),
                    &flats,
                )
            })
            .collect();
        mark(&mut blocks, 1.0, false);
        assert!(blocks.iter().all(|b| guess(b, 270) >= 3.0));
    }

    // A house over the seam of two pieces, low homes on one side and tall ones on the other.
    #[test]
    fn a_house_over_a_seam_is_one_height_in_both_pieces() {
        for kind in ["yes", "residential", "apartments", "house"] {
            let mut map = vec![lot(1, 500, 100, (24, 10), &[("building", kind)])];
            for i in 0..5 {
                let low = [("building", kind), ("building:levels", "1")];
                let tall = [("building", kind), ("building:levels", "7")];
                map.push(lot(10 + i, 440, 60 + 20 * i as i32, (24, 10), &low));
                map.push(lot(20 + i, 560, 60 + 20 * i as i32, (24, 10), &tall));
            }
            // What each piece loads: its own side of the seam at 512 and 32 blocks past it.
            let storeys = |pieces: bool| {
                [(0, 544), (480, 1024)].map(|(from, to)| {
                    let inside = |e: &&ProcessedElement| {
                        rings(e)[0].iter().any(|n| (from..=to).contains(&n.x))
                    };
                    let mut piece: Vec<_> = map.iter().filter(inside).cloned().collect();
                    mark(&mut piece, 1.0, pieces);
                    guess(&piece[0], 200)
                })
            };
            let [west, east] = storeys(true);
            assert_eq!(west, east, "{kind}");
            // The same pieces taken for whole areas would tear it apart.
            assert_eq!(storeys(false), [1.0, 7.0], "{kind}");
        }
    }

    // An arena or a substation among like-sized blocks keeps a height of its own.
    #[test]
    fn a_use_of_its_own_takes_no_storeys_from_blocks_around() {
        let marked = |own: &[(&str, &str)]| {
            let six = [("building", "yes"), ("building:levels", "6")];
            let mut map: Vec<_> = (0..4)
                .map(|i| lot(i, 40 * i as i32, 0, (20, 20), &six))
                .collect();
            map.push(lot(9, 60, 40, (20, 20), own));
            mark(&mut map, 1.0, false);
            map[4].tags().get(TAG).cloned()
        };
        for (key, value) in [
            ("leisure", "stadium"),
            ("leisure", "sports_centre"),
            ("power", "substation"),
            ("man_made", "works"),
            ("amenity", "school"),
            ("shop", "supermarket"),
            ("building:use", "industrial"),
        ] {
            assert_eq!(
                marked(&[("building", "yes"), (key, value)]),
                None,
                "{value}"
            );
        }
        let typed = [
            ("building", "sports_hall"),
            ("leisure", "sports_centre"),
            (crate::osm_parser::KIND_FROM_USE_TAG, "yes"),
        ];
        assert_eq!(marked(&typed), None);
        for (key, value) in [
            ("tourism", "hotel"),
            ("shop", "bakery"),
            ("amenity", "cafe"),
        ] {
            let tags = [("building", "yes"), (key, value)];
            assert_eq!(marked(&tags).as_deref(), Some("6"), "{value}");
        }
    }
}
