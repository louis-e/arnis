//! Motorway guide signs at exits. Finds each exit leaving a motorway or trunk road, plans
//! what its signs say in the country's style (`crate::country`), and builds them: a gantry
//! over the carriageway where the exit starts, with the exit tab above it in North America,
//! and a sign in the gore where the exit leaves. The panels are
//! drawn by `crate::decals::guide`.

use crate::block_definitions::*;
use crate::decals::guide::{GuidePanel, Kind, Layout, Line, Mark, Route, Side, Tint};
use crate::decals::region::SignRegion;
use crate::decals::{font, DecalKey};
use crate::element_processing::bridges::BridgeSurfaceMap;
use crate::element_processing::highways::highway_block_range;
use crate::floodfill_cache::BuildingFootprintBitmap;
use crate::osm_parser::{ProcessedElement, ProcessedNode, ProcessedWay};
use crate::world_editor::WorldEditor;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::f64::consts::{FRAC_1_SQRT_2, PI};

// ---------- country style ----------

/// How a country letters its motorway guide signs.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Style {
    country: Option<&'static str>,
    layout: Layout,
    motorway: Tint,
    trunk: Tint,
    drives_on_left: bool,
}

/// European countries whose motorway signs are green, not blue.
const GREEN_MOTORWAYS: &[&str] = &[
    "IT", "CH", "LI", "SM", "CZ", "SK", "SI", "HR", "RS", "BA", "ME", "MK", "AL", "XK", "GR", "BG",
    "RO", "MD", "TR", "RU", "UA", "LT", "DK", "FI", "CY",
];

/// Countries in Europe, where motorway signs are blue unless listed above.
const EUROPE: &[&str] = &[
    "DE", "AT", "FR", "NL", "BE", "LU", "ES", "PT", "GB", "IE", "PL", "SE", "NO", "HU", "EE", "LV",
    "BY", "IS", "AD", "MC", "MT",
];

/// Countries driving on the left beyond what `SignRegion` knows.
const LEFT_HAND: &[&str] = &[
    "GB", "IE", "JP", "AU", "NZ", "IN", "PK", "BD", "LK", "NP", "TH", "MY", "SG", "ID", "ZA", "KE",
    "TZ", "UG", "ZM", "ZW", "MZ", "BW", "NA", "MW", "CY", "MT", "HK", "MO", "BN", "JM", "TT", "BS",
    "GY", "SR", "FJ", "PG", "TL", "SZ", "LS", "BT", "FK", "SB", "MU", "BB", "MV", "SC", "WS", "TO",
    "KI", "LC", "VC", "GD", "AG", "DM", "KN",
];

// Small left-driving territories missing from the 1:110m map. Rectangular
// bounds for HK and MO also catch parts of Shenzhen and Zhuhai. Include
// the waters between islands so reclaimed roads get the same driving side.
//
// Simplified (latitude, longitude) in degrees. HK and MO use the boundary
// points in State Council orders 221 and 665 respectively (WGS84).
// https://www.hmo.gov.cn/2026/08/21/ARTIQs4UPhwNh2jSc65woA4v260821.shtml
// https://www.hmo.gov.cn/2026/08/21/ARTILryBdEqoiIjAxVYDoRr1260821.shtml
// The HK land border between points 5 and 6 and the convex hull of Malta
// and Gozo come from Natural Earth 1:10m Admin 0 v5.1.1 (public domain).
// https://www.naturalearthdata.com/downloads/10m-cultural-vectors/10m-admin-0-countries/
#[rustfmt::skip]
const SMALL_TERRITORIES: &[(&str, &[(f64, f64)])] = &[
    ("HK", &[
        (22.5437, 114.2263), (22.5460, 114.2257), (22.5480, 114.2269), (22.5565, 114.2067),
        (22.5562, 114.1830), (22.5639, 114.1732), (22.5605, 114.1620), (22.5519, 114.1539),
        (22.5381, 114.1487), (22.5393, 114.1382), (22.5381, 114.1289), (22.5276, 114.1171),
        (22.5288, 114.1140), (22.5344, 114.1084), (22.5344, 114.0915), (22.5294, 114.0824),
        (22.5229, 114.0853), (22.5197, 114.0783), (22.5159, 114.0658), (22.5088, 114.0618),
        (22.5049, 114.0580), (22.5010, 114.0422), (22.5101, 113.9951), (22.4724, 113.9478),
        (22.4288, 113.8691), (22.3333, 113.8691), (22.2731, 113.8474), (22.2677, 113.8390),
        (22.2171, 113.8171), (22.1839, 113.8324), (22.1425, 113.8966), (22.1367, 113.9224),
        (22.1485, 113.9396), (22.1485, 114.2360), (22.1386, 114.2552), (22.1485, 114.2840),
        (22.1485, 114.5024), (22.3651, 114.5024), (22.4687, 114.4549), (22.5450, 114.4551),
        (22.5620, 114.4340), (22.5683, 114.3330), (22.5667, 114.3091), (22.5655, 114.2760),
        (22.5557, 114.2487), (22.5507, 114.2371), (22.5437, 114.2336),
    ]),
    ("MO", &[
        (22.2154, 113.5509), (22.2170, 113.5508), (22.2166, 113.5476), (22.2170, 113.5444),
        (22.2163, 113.5434), (22.2132, 113.5417), (22.2130, 113.5409), (22.2136, 113.5381),
        (22.2135, 113.5349), (22.2123, 113.5331), (22.2074, 113.5347), (22.2067, 113.5354),
        (22.2023, 113.5356), (22.1945, 113.5336), (22.1885, 113.5292), (22.1879, 113.5302),
        (22.1866, 113.5292), (22.1845, 113.5284), (22.1822, 113.5282), (22.1770, 113.5294),
        (22.1733, 113.5320), (22.1721, 113.5321), (22.1570, 113.5395), (22.1508, 113.5452),
        (22.1454, 113.5496), (22.1156, 113.5483), (22.1089, 113.5496), (22.0988, 113.5710),
        (22.0767, 113.5710), (22.0767, 113.6102), (22.1089, 113.6301), (22.1656, 113.6301),
        (22.2041, 113.6052), (22.2040, 113.5711), (22.2091, 113.5690), (22.2122, 113.5623),
        (22.2160, 113.5520),
    ]),
    ("MT", &[
        (35.8012, 14.5275), (35.8237, 14.4245), (35.8430, 14.3815), (36.0346, 14.1849),
        (36.0648, 14.1836), (36.0756, 14.2566), (36.0679, 14.2826), (36.0511, 14.3148),
        (35.9285, 14.5078), (35.8900, 14.5480), (35.8700, 14.5632), (35.8456, 14.5671),
        (35.8298, 14.5618),
    ]),
];

impl Style {
    /// The style at a place: its country's, or a plain green one at sea.
    pub fn at(lat: f64, lon: f64) -> Style {
        let country = SMALL_TERRITORIES
            .iter()
            .find_map(|&(code, ring)| {
                crate::osm_parser::point_in_ring(lat, lon, ring).then_some(code)
            })
            .or_else(|| crate::country::country_at(lat, lon));
        let region = SignRegion::detect(lat, lon);
        Style::for_country(country, region.drives_on_left())
    }

    pub(crate) fn for_country(country: Option<&'static str>, region_left: bool) -> Style {
        let c = country.unwrap_or("");
        let layout = match c {
            "US" | "CA" | "MX" | "PR" => Layout::NorthAmerica,
            "GB" | "IE" => Layout::Britain,
            "" => Layout::NorthAmerica,
            _ if GREEN_MOTORWAYS.contains(&c) || EUROPE.contains(&c) => Layout::Europe,
            // Asia, Africa, South America and Oceania mostly set legends like Europe.
            _ => Layout::Europe,
        };
        let motorway = if EUROPE.contains(&c) {
            Tint::Blue
        } else {
            Tint::Green
        };
        // Trunk roads: Germany signs them yellow, Britain, Ireland and France green, most of
        // Europe and East Asia blue, Spain and Portugal white; elsewhere as motorways.
        let trunk = match c {
            "DE" => Tint::Yellow,
            "GB" | "IE" | "FR" | "PL" => Tint::Green,
            "ES" | "PT" => Tint::White,
            "JP" | "CN" | "KR" | "TW" => Tint::Blue,
            _ if GREEN_MOTORWAYS.contains(&c) || EUROPE.contains(&c) => Tint::Blue,
            _ => motorway,
        };
        Style {
            country,
            layout,
            motorway,
            trunk,
            // A known country decides; the coarse region only where none is known.
            drives_on_left: if country.is_some() {
                LEFT_HAND.contains(&c)
            } else {
                region_left
            },
        }
    }

    pub(crate) fn country(&self) -> Option<&'static str> {
        self.country
    }

    pub(crate) fn drives_on_left(&self) -> bool {
        self.drives_on_left
    }

    /// Whether the country is in Europe, where signs follow the Vienna Convention.
    pub(crate) fn european(&self) -> bool {
        self.country
            .is_some_and(|c| EUROPE.contains(&c) || GREEN_MOTORWAYS.contains(&c))
    }

    /// Distances an advance sign is put up at, longest first, with how they are lettered.
    fn advance_distances(&self) -> &'static [(f64, &'static str)] {
        match self.country.unwrap_or("") {
            "US" | "PR" => &[(1609.0, "1 Mile"), (805.0, "½ Mile"), (402.0, "¼ Mile")],
            "GB" => &[(1609.0, "1 mile"), (805.0, "½ mile"), (402.0, "¼ mile")],
            _ => &[(1000.0, "1000 m"), (500.0, "500 m"), (300.0, "300 m")],
        }
    }

    fn panel_tint(&self, motorway: bool) -> Tint {
        if motorway {
            self.motorway
        } else {
            self.trunk
        }
    }

    /// The route mark for a `ref`, and a cardinal direction lettered with it ("I 95 North").
    fn mark(&self, raw: &str) -> Option<(Mark, Option<String>)> {
        let (number, cardinal) = split_cardinal(raw);
        let number = number.trim();
        if number.is_empty() || number.chars().count() > 9 || !font::road_supports(number) {
            return None;
        }
        let c = self.country.unwrap_or("");
        let compact: String = number.chars().filter(|ch| !ch.is_whitespace()).collect();
        let prefix: String = compact
            .chars()
            .take_while(|ch| ch.is_ascii_alphabetic())
            .collect::<String>()
            .to_ascii_uppercase();
        let digits = compact[prefix.len()..].trim_start_matches(['-', '.']);
        let plate = |bg: Tint, fg: Tint| Mark::Plate {
            text: number.to_string(),
            bg,
            fg,
        };
        // European routes are green with white numbers everywhere they are signed.
        if prefix == "E" && !matches!(c, "US" | "CA" | "MX" | "JP") && !digits.is_empty() {
            return Some((plate(Tint::Green, Tint::White), cardinal));
        }
        let mark = match c {
            "US" | "PR" => match prefix.as_str() {
                "I" => Mark::Interstate(digits.to_string()),
                "US" => Mark::UsRoute(digits.to_string()),
                _ if !digits.is_empty() => Mark::Oval(digits.to_string()),
                _ => return None,
            },
            "CA" | "MX" => {
                if digits.is_empty() {
                    return None;
                }
                Mark::Oval(digits.to_string())
            }
            "GB" | "IE" => match prefix.as_str() {
                "M" => plate(Tint::Blue, Tint::White),
                "A" | "N" => plate(Tint::Green, Tint::Yellow),
                _ => plate(Tint::White, Tint::Black),
            },
            "DE" | "AT" | "LU" => match prefix.as_str() {
                "A" | "S" => plate(Tint::Blue, Tint::White),
                "B" if c == "DE" => plate(Tint::Yellow, Tint::Black),
                "B" => plate(Tint::Blue, Tint::White),
                _ => return None,
            },
            "CH" | "LI" => match prefix.as_str() {
                "A" | "N" => plate(Tint::Red, Tint::White),
                _ => plate(Tint::Blue, Tint::White),
            },
            "FR" => match prefix.as_str() {
                "A" | "N" | "RN" => plate(Tint::Red, Tint::White),
                "D" | "M" => plate(Tint::Yellow, Tint::Black),
                _ => return None,
            },
            "IT" | "SM" => match prefix.as_str() {
                "A" | "RA" | "T" => plate(Tint::Green, Tint::White),
                _ => plate(Tint::Blue, Tint::White),
            },
            "ES" => match prefix.as_str() {
                "A" | "AP" | "R" => plate(Tint::Blue, Tint::White),
                "N" => plate(Tint::Red, Tint::White),
                _ => plate(Tint::Orange, Tint::Black),
            },
            "PT" => match prefix.as_str() {
                "A" => plate(Tint::Blue, Tint::White),
                _ => plate(Tint::White, Tint::Black),
            },
            "NL" | "BE" => match prefix.as_str() {
                "A" if c == "NL" => plate(Tint::Red, Tint::White),
                "N" if c == "NL" => plate(Tint::Yellow, Tint::Black),
                "S" => plate(Tint::White, Tint::Black),
                _ => plate(Tint::Blue, Tint::White),
            },
            "PL" | "CZ" | "SK" => match prefix.as_str() {
                "A" | "S" | "D" | "R" => plate(Tint::Red, Tint::White),
                _ => plate(Tint::Blue, Tint::White),
            },
            "JP" => match prefix.as_str() {
                "E" | "C" => plate(Tint::Green, Tint::White),
                _ => plate(Tint::Blue, Tint::White),
            },
            "CN" => match prefix.as_str() {
                "G" => plate(Tint::Red, Tint::White),
                "S" => plate(Tint::Yellow, Tint::Black),
                _ => plate(Tint::White, Tint::Black),
            },
            "AU" | "NZ" => match prefix.as_str() {
                "M" => plate(Tint::Green, Tint::Yellow),
                "A" | "SH" => plate(Tint::Red, Tint::White),
                "B" => plate(Tint::Yellow, Tint::Black),
                _ => plate(Tint::White, Tint::Black),
            },
            _ => {
                if self.layout == Layout::NorthAmerica && !digits.is_empty() {
                    Mark::Oval(digits.to_string())
                } else {
                    plate(Tint::White, Tint::Black)
                }
            }
        };
        Some((mark, cardinal))
    }
}

/// Splits a trailing cardinal direction off a route reference: "I 95 North" -> ("I 95",
/// "NORTH"), "US-1 S" -> ("US-1", "SOUTH").
fn split_cardinal(raw: &str) -> (&str, Option<String>) {
    let raw = raw.trim();
    let Some((head, last)) = raw.rsplit_once(' ') else {
        return (raw, None);
    };
    let cardinal = match last.to_ascii_lowercase().as_str() {
        "north" | "n" | "nb" => "NORTH",
        "south" | "s" | "sb" => "SOUTH",
        "east" | "e" | "eb" => "EAST",
        "west" | "w" | "wb" => "WEST",
        _ => return (raw, None),
    };
    // "A 2" is a number, not a direction: the head must still hold the route's own digits.
    if !head.chars().any(|c| c.is_ascii_digit()) {
        return (raw, None);
    }
    (head.trim(), Some(cardinal.to_string()))
}

// ---------- the road network around exits ----------

/// Way classes an exit leaves from.
fn is_main(highway: &str) -> bool {
    matches!(highway, "motorway" | "trunk")
}

fn is_link(highway: &str) -> bool {
    matches!(highway, "motorway_link" | "trunk_link")
}

/// Which way traffic may drive along a road's node order.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Flow {
    Forward,
    Backward,
    Both,
}

fn flow(way: &ProcessedWay) -> Flow {
    let highway = way.tags.get("highway").map(String::as_str).unwrap_or("");
    match way.tags.get("oneway").map(String::as_str) {
        Some("yes" | "1" | "true") => Flow::Forward,
        Some("-1" | "reverse") => Flow::Backward,
        Some("no" | "false" | "0") => Flow::Both,
        // Motorways, their links and roundabouts are one-way unless tagged otherwise.
        _ if matches!(highway, "motorway" | "motorway_link")
            || way.tags.get("junction").map(String::as_str) == Some("roundabout") =>
        {
            Flow::Forward
        }
        _ => Flow::Both,
    }
}

struct Road<'a> {
    way: &'a ProcessedWay,
    highway: &'a str,
    flow: Flow,
}

/// A way's nodes in driving order from position `i`, `forward` along its node order.
fn walk<'a>(
    nodes: &'a [ProcessedNode],
    i: usize,
    forward: bool,
) -> Box<dyn Iterator<Item = &'a ProcessedNode> + 'a> {
    if forward {
        Box::new(nodes[i..].iter())
    } else {
        Box::new(nodes[..=i].iter().rev())
    }
}

/// Unit direction from the first node toward the point `reach` blocks along `path`.
fn heading_along<'a>(
    path: impl Iterator<Item = &'a ProcessedNode>,
    reach: f64,
) -> Option<(f64, f64)> {
    let mut path = path.peekable();
    let start = path.peek().map(|n| (n.x, n.z))?;
    let mut last = start;
    let mut run = 0.0;
    for n in path {
        let step = ((n.x - last.0) as f64).hypot((n.z - last.1) as f64);
        run += step;
        last = (n.x, n.z);
        if run >= reach {
            break;
        }
    }
    let (dx, dz) = ((last.0 - start.0) as f64, (last.1 - start.1) as f64);
    let len = dx.hypot(dz);
    (len > 0.5).then_some((dx / len, dz / len))
}

/// Cells along `path` in driving order, each with the way it lies on and the heading there,
/// up to `reach` blocks.
/// A centreline cell, the heading of traffic there and the way it lies on.
type PathCell = ((i32, i32), (f64, f64), u64);

fn cells_along(path: &[(&ProcessedNode, u64)], reach: f64) -> Vec<PathCell> {
    let mut out = Vec::new();
    let mut run = 0.0;
    for w in path.windows(2) {
        // A segment lies on the way of its far node: where the path crosses onto the next
        // way, its first node is still the last way's.
        let ((a, _), (b, way)) = (w[0], w[1]);
        let (dx, dz) = ((b.x - a.x) as f64, (b.z - a.z) as f64);
        let len = dx.hypot(dz);
        if len < 0.5 {
            continue;
        }
        let dir = (dx / len, dz / len);
        let steps = len.ceil() as i32;
        for s in 0..steps {
            let t = s as f64 / steps as f64;
            let cell = (
                (a.x as f64 + dx * t).round() as i32,
                (a.z as f64 + dz * t).round() as i32,
            );
            if out.last().map(|(c, _, _)| *c) != Some(cell) {
                out.push((cell, dir, way));
            }
            run += len / steps as f64;
            if run >= reach {
                return out;
            }
        }
    }
    out
}

// ---------- the plan ----------

/// A place a gantry may stand: a centreline cell, the heading of traffic there, and the
/// way it lies on.
#[derive(Clone, Debug, PartialEq)]
pub struct Spot {
    pub x: i32,
    pub z: i32,
    pub dir: (f64, f64),
    pub way: u64,
}

/// A sign of one exit, placed by its owner way at the first spot that has room.
#[derive(Clone, Debug, PartialEq)]
pub enum Site {
    /// Over the carriageway where the exit starts. `spots` run from the preferred one.
    Gantry {
        spots: Vec<Spot>,
        half: i32,
        side: Side,
        panel: DecalKey,
        tab: Option<DecalKey>,
    },
    /// In the gore, facing traffic heading `dir`; `spots` run down the exit from its nose.
    Gore {
        spots: Vec<(i32, i32)>,
        dir: (f64, f64),
        panel: DecalKey,
    },
}

impl Site {
    fn keys(&self) -> impl Iterator<Item = &DecalKey> {
        let (panel, tab) = match self {
            Site::Gantry { panel, tab, .. } => (panel, tab.as_ref()),
            Site::Gore { panel, .. } => (panel, None),
        };
        std::iter::once(panel).chain(tab)
    }
}

/// Every exit's signs, by the way that places them.
#[derive(Default)]
pub struct GuidePlan {
    sites: HashMap<u64, Vec<Site>>,
}

impl GuidePlan {
    pub fn keys(&self) -> BTreeSet<DecalKey> {
        let mut keys = BTreeSet::new();
        for site in self.sites.values().flatten() {
            match site {
                Site::Gantry { panel, tab, .. } => {
                    keys.insert(panel.clone());
                    keys.extend(tab.clone());
                }
                Site::Gore { panel, .. } => {
                    keys.insert(panel.clone());
                }
            }
        }
        keys
    }

    pub fn sites_for(&self, way: u64) -> &[Site] {
        self.sites.get(&way).map_or(&[], Vec::as_slice)
    }

    /// Keeps the plan's map tiles within `max`: advance signs go first, then gore signs,
    /// then exits from the highest way id down.
    pub fn trim(&mut self, max: u32) {
        let cost = |k: &DecalKey| k.dims().0 * k.dims().1;
        let total = |plan: &GuidePlan| plan.keys().iter().map(cost).sum::<u32>();
        let advance = |site: &Site| matches!(site, Site::Gantry { panel: DecalKey::Guide(p), .. } if p.is_advance());
        let gore = |site: &Site| matches!(site, Site::Gore { .. });
        for drop in [&advance as &dyn Fn(&Site) -> bool, &gore] {
            if total(self) <= max {
                return;
            }
            for sites in self.sites.values_mut() {
                sites.retain(|s| !drop(s));
            }
            self.sites.retain(|_, s| !s.is_empty());
        }
        // Exits share no panels but tabs, so a key is let go when its last user is.
        let mut uses: HashMap<&DecalKey, u32> = HashMap::new();
        for site in self.sites.values().flatten() {
            for key in site.keys() {
                *uses.entry(key).or_default() += 1;
            }
        }
        let mut left: u32 = uses.keys().map(|k| cost(k)).sum();
        let mut ways: Vec<u64> = self.sites.keys().copied().collect();
        ways.sort_unstable();
        let mut gone: Vec<u64> = Vec::new();
        while left > max {
            let Some(way) = ways.pop() else {
                break;
            };
            for key in self.sites[&way].iter().flat_map(Site::keys) {
                let n = uses.get_mut(key).expect("counted above");
                *n -= 1;
                if *n == 0 {
                    left -= cost(key);
                }
            }
            gone.push(way);
        }
        for way in gone {
            self.sites.remove(&way);
        }
    }

    #[cfg(test)]
    fn all(&self) -> impl Iterator<Item = (&u64, &Site)> {
        self.sites
            .iter()
            .flat_map(|(w, s)| s.iter().map(move |site| (w, site)))
    }
}

/// How far ahead of the exit a gantry stands, in metres, and how far either side of that it
/// may move to find room.
const GANTRY_BACK_M: f64 = 45.0;
const GANTRY_SLACK_M: f64 = 30.0;
/// Heading is measured over this many metres, so a kink at the node does not skew it.
const HEADING_REACH_M: f64 = 20.0;
/// Sharpest bend at a node that is still the same road going on, in degrees.
const MAX_BEND: f64 = 50.0;
/// Furthest off square a gantry may stand to its road, in degrees.
const MAX_SKEW: f64 = 30.0;
/// Sharpest turn from the carriageway an exit may take at its start, in degrees.
const MAX_EXIT_ANGLE: f64 = 70.0;
/// Whether a trunk road is built like a motorway at `node`: signed as a motorroad or an
/// expressway, or the exit there is mapped as a numbered junction.
fn grade_separated(way: &ProcessedWay, node: &ProcessedNode) -> bool {
    let tag = |k: &str| way.tags.get(k).map(String::as_str);
    tag("motorroad") == Some("yes")
        || tag("expressway") == Some("yes")
        || node.tags.get("highway").map(String::as_str) == Some("motorway_junction")
}

/// Nearest an advance sign may stand to its exit, and how far it may move, in metres.
const MIN_ADVANCE_M: f64 = 250.0;
const ADVANCE_SLACK_M: f64 = 40.0;
/// Exits that say the same within this far of each other are one, in metres: the lanes of a
/// toll or customs plaza. Further apart they are exits of their own, as at a cloverleaf.
const PLAZA_M: f64 = 120.0;
/// Most destination lines and route marks on a panel.
const MAX_LINES: usize = 3;
const MAX_ROUTES: usize = 3;

pub fn plan(elements: &[ProcessedElement], style: Style, scale: f64, bedrock: bool) -> GuidePlan {
    let mut roads: Vec<Road> = Vec::new();
    for element in elements {
        let ProcessedElement::Way(way) = element else {
            continue;
        };
        let Some(highway) = way.tags.get("highway").map(String::as_str) else {
            continue;
        };
        if !(is_main(highway) || is_link(highway))
            || way.nodes.len() < 2
            || way.tags.get("area").map(String::as_str) == Some("yes")
        {
            continue;
        }
        roads.push(Road {
            way,
            highway,
            flow: flow(way),
        });
    }
    if roads.is_empty() {
        return GuidePlan::default();
    }
    let mut at_node: HashMap<u64, Vec<(usize, usize)>> = HashMap::new();
    for (r, road) in roads.iter().enumerate() {
        for (i, node) in road.way.nodes.iter().enumerate() {
            at_node.entry(node.id).or_default().push((r, i));
        }
    }
    // The other roads at the ends of the links, for naming where an exit leads when it is
    // not tagged. Kept to those nodes, so a large map does not index every street.
    let link_ends: HashSet<u64> = roads
        .iter()
        .filter(|r| is_link(r.highway))
        .flat_map(|r| [r.way.nodes[0].id, r.way.nodes[r.way.nodes.len() - 1].id])
        .collect();
    let mut named_at: HashMap<u64, Vec<&ProcessedWay>> = HashMap::new();
    for element in elements {
        if let ProcessedElement::Way(way) = element {
            let Some(h) = way.tags.get("highway") else {
                continue;
            };
            if is_link(h) || !super::highways::is_carriageway(h) {
                continue;
            }
            for node in &way.nodes {
                if link_ends.contains(&node.id) {
                    named_at.entry(node.id).or_default().push(way);
                }
            }
        }
    }

    let reach = heading_reach(scale);
    let mut plan = GuidePlan::default();
    let mut done: HashSet<(u64, u64)> = HashSet::new();
    let mut exits: Vec<(Approach, Exit, Content)> = Vec::new();
    // In node order, so the same map always plans the same signs.
    let mut order: Vec<&u64> = at_node.keys().collect();
    order.sort_unstable();
    for here in order.into_iter().map(|n| &at_node[n]) {
        if here.len() < 2 {
            continue;
        }
        // Each way through the node, in each direction traffic may leave it.
        let mut leaving: Vec<(usize, usize, bool, (f64, f64))> = Vec::new();
        let mut arriving: Vec<(usize, usize, bool, (f64, f64))> = Vec::new();
        for &(r, i) in here {
            let road = &roads[r];
            let nodes = &road.way.nodes;
            for forward in [true, false] {
                let allowed = match road.flow {
                    Flow::Forward => forward,
                    Flow::Backward => !forward,
                    Flow::Both => true,
                };
                if !allowed {
                    continue;
                }
                // Leaving the node this way, and arriving at it from the other side.
                if (forward && i + 1 < nodes.len()) || (!forward && i > 0) {
                    if let Some(d) = heading_along(walk(nodes, i, forward), reach) {
                        leaving.push((r, i, forward, d));
                    }
                }
                if (forward && i > 0) || (!forward && i + 1 < nodes.len()) {
                    if let Some(d) = heading_along(walk(nodes, i, !forward), reach) {
                        arriving.push((r, i, forward, (-d.0, -d.1)));
                    }
                }
            }
        }
        for &(ar, ai, a_forward, d_in) in &arriving {
            if !is_main(roads[ar].highway) {
                continue;
            }
            // A trunk road's slip lanes are exits only where it is built like a motorway.
            if roads[ar].highway == "trunk"
                && !grade_separated(roads[ar].way, &roads[ar].way.nodes[ai])
            {
                continue;
            }
            let angle = |d: (f64, f64)| {
                (d_in.0 * d.0 + d_in.1 * d.1)
                    .clamp(-1.0, 1.0)
                    .acos()
                    .to_degrees()
            };
            let continuation = leaving
                .iter()
                .filter(|(r, _, _, d)| is_main(roads[*r].highway) && angle(*d) < MAX_BEND)
                .min_by(|a, b| angle(a.3).total_cmp(&angle(b.3)));
            let Some(&(cr, _, _, _)) = continuation else {
                continue;
            };
            let right = (-d_in.1, d_in.0);
            let two_way = roads[ar].flow == Flow::Both;
            let near_side_right = !style.drives_on_left;
            let branch = leaving
                .iter()
                .filter(|(r, _, _, d)| {
                    let road = &roads[*r];
                    if *r == cr || *r == ar || !(is_link(road.highway) || is_main(road.highway)) {
                        return false;
                    }
                    if angle(*d) > MAX_EXIT_ANGLE || angle(*d) < 3.0 {
                        return false;
                    }
                    // A road that also brings traffic in here is a merge, not an exit.
                    if road.flow == Flow::Both
                        && arriving.iter().any(|(r2, _, _, _)| r2 == r)
                        && is_main(road.highway)
                    {
                        return false;
                    }
                    // Off a two-way road only to the near side; across traffic is a turn.
                    let on_right = d.0 * right.0 + d.1 * right.1 > 0.0;
                    !two_way || on_right == near_side_right
                })
                .min_by(|a, b| angle(a.3).total_cmp(&angle(b.3)));
            let Some(&(br, bi, b_forward, d_out)) = branch else {
                continue;
            };
            if !done.insert((roads[ar].way.id, roads[br].way.id)) {
                continue;
            }
            let side = if d_out.0 * right.0 + d_out.1 * right.1 > 0.0 {
                Side::Right
            } else {
                Side::Left
            };
            let node = &roads[ar].way.nodes[ai];
            let approach = Approach {
                road: &roads[ar],
                index: ai,
                forward: a_forward,
                dir: d_in,
            };
            let exit = Exit {
                node,
                branch: &roads[br],
                index: bi,
                forward: b_forward,
                side,
            };
            let content = content(&exit, &roads, &at_node, &named_at, style);
            exits.push((approach, exit, content));
        }
    }
    let before = repeats(&exits, &roads, &at_node, scale);
    // From the first exit of a row on, so that each knows whether an earlier one is signed; in
    // a loop of repeats the first in order starts.
    let mut signed: Vec<Option<bool>> = vec![None; exits.len()];
    while let Some(first) = signed.iter().position(Option::is_none) {
        let ready =
            |e: &usize| signed[*e].is_none() && before[*e].iter().all(|&o| signed[o].is_some());
        let e = (first..exits.len()).find(ready).unwrap_or(first);
        let (approach, exit, content) = &exits[e];
        signed[e] = Some(
            !before[e].iter().any(|&o| signed[o] == Some(true))
                && add_sites(
                    &mut plan, approach, exit, &roads, &at_node, content, style, scale, reach,
                    bedrock,
                ),
        );
    }
    plan
}

/// For each exit, the ones shortly before it on the same carriageway that say the same.
fn repeats(
    exits: &[(Approach, Exit, Content)],
    roads: &[Road],
    at_node: &HashMap<u64, Vec<(usize, usize)>>,
    scale: f64,
) -> Vec<Vec<usize>> {
    let mut by_node: HashMap<u64, Vec<usize>> = HashMap::new();
    for (e, (_, exit, _)) in exits.iter().enumerate() {
        by_node.entry(exit.node.id).or_default().push(e);
    }
    exits
        .iter()
        .map(|(approach, exit, content)| {
            let untagged = *content == Content::default();
            let far = PLAZA_M * scale;
            let path = upstream(
                approach,
                roads,
                at_node,
                far,
                heading_reach(scale),
                &mut HashSet::new(),
            );
            let mut run = 0.0;
            let mut dir = approach.dir;
            let mut same = Vec::new();
            for pair in path.windows(2) {
                let ((a, _), (b, _)) = (pair[0], pair[1]);
                // `path` runs against traffic, so traffic heads from b to a.
                let step = ((a.x - b.x) as f64, (a.z - b.z) as f64);
                if step != (0.0, 0.0) {
                    dir = step;
                }
                run += step.0.hypot(step.1);
                if run > far {
                    break;
                }
                for &o in by_node.get(&b.id).into_iter().flatten() {
                    let (other, there, says) = &exits[o];
                    // Lanes of a plaza fan out to both sides. With nothing but a sign in the
                    // gore, the other side is another exit.
                    let side = there.side == exit.side || !untagged;
                    if b.id != exit.node.id
                        && says == content
                        && side
                        && other.dir.0 * dir.0 + other.dir.1 * dir.1 > 0.0
                    {
                        same.push(o);
                    }
                }
            }
            same
        })
        .collect()
}

/// Blocks a heading is measured over.
fn heading_reach(scale: f64) -> f64 {
    (HEADING_REACH_M * scale).max(6.0)
}

struct Approach<'a> {
    road: &'a Road<'a>,
    index: usize,
    forward: bool,
    dir: (f64, f64),
}

struct Exit<'a> {
    node: &'a ProcessedNode,
    branch: &'a Road<'a>,
    index: usize,
    forward: bool,
    side: Side,
}

/// What an exit's signs say.
#[derive(Default, Debug, PartialEq)]
struct Content {
    number: Option<String>,
    lines: Vec<Line>,
    routes: Vec<Route>,
}

/// Cleans a sign legend: whitespace collapsed, kept short, and only text the sign face
/// can letter.
fn legend(raw: &str, max_chars: usize) -> Option<String> {
    let text: String = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    if text.is_empty() || text.chars().count() > max_chars || !font::road_supports(&text) {
        return None;
    }
    Some(text)
}

/// A `;`-separated tag as its parts, in the tag or its English or Latin version when the
/// sign face cannot letter the tag itself (Japanese, Chinese, Arabic, ...).
fn tag_list(tags: &HashMap<String, String>, key: &str) -> Vec<String> {
    let parts = |k: &str| -> Option<Vec<String>> {
        let raw = tags.get(k)?;
        let all: Vec<&str> = raw
            .split(';')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .collect();
        let kept: Vec<String> = all.iter().filter_map(|s| legend(s, 32)).collect();
        (!kept.is_empty() && kept.len() == all.len()).then_some(kept)
    };
    parts(key)
        .or_else(|| parts(&format!("{key}:en")))
        .or_else(|| parts(&format!("{key}:lang:en")))
        .or_else(|| parts(&format!("{key}:latn")))
        .unwrap_or_default()
}

fn tint_named(name: &str) -> Option<Tint> {
    Some(match name.trim().to_ascii_lowercase().as_str() {
        "white" => Tint::White,
        "blue" => Tint::Blue,
        "green" => Tint::Green,
        "yellow" => Tint::Yellow,
        "orange" => Tint::Orange,
        "red" => Tint::Red,
        "brown" => Tint::Brown,
        "black" => Tint::Black,
        _ => return None,
    })
}

fn content(
    exit: &Exit,
    roads: &[Road],
    at_node: &HashMap<u64, Vec<(usize, usize)>>,
    named_at: &HashMap<u64, Vec<&ProcessedWay>>,
    style: Style,
) -> Content {
    let branch = exit.branch.way;
    let node_tags = &exit.node.tags;
    let junction = node_tags.get("highway").map(String::as_str) == Some("motorway_junction");
    let number = junction
        .then(|| node_tags.get("ref"))
        .flatten()
        .or_else(|| branch.tags.get("junction:ref"))
        .and_then(|r| legend(r.split(';').next().unwrap_or(""), 6));

    let mut lines: Vec<String> = tag_list(&branch.tags, "destination");
    let colours: Vec<Option<Tint>> = branch
        .tags
        .get("destination:colour")
        .map(|c| c.split(';').map(tint_named).collect())
        .unwrap_or_default();
    let mut refs: Vec<(String, Option<String>)> = tag_list(&branch.tags, "destination:ref")
        .into_iter()
        .map(|r| (r, None))
        .collect();
    refs.extend(
        tag_list(&branch.tags, "destination:int_ref")
            .into_iter()
            .map(|r| (r, None)),
    );
    refs.extend(
        tag_list(&branch.tags, "destination:ref:to")
            .into_iter()
            .map(|r| (r, Some("TO".to_string()))),
    );
    if lines.is_empty() {
        // The older tagging on the junction node.
        let mut exit_to = Vec::new();
        for part in tag_list(&exit.node.tags, "exit_to") {
            if style.mark(&part).is_some() && part.chars().any(|c| c.is_ascii_digit()) {
                refs.push((part, None));
            } else {
                exit_to.push(part);
            }
        }
        lines = exit_to;
    }
    lines.extend(tag_list(&branch.tags, "destination:street"));
    if lines.is_empty() && refs.is_empty() {
        // Untagged: the road the exit leads to, by its name and number.
        if is_main(exit.branch.highway) {
            if let Some(r) = branch.tags.get("ref") {
                refs.extend(r.split(';').map(|p| (p.trim().to_string(), None)));
            }
        } else if let Some(end) = leads_to(exit, roads, at_node, named_at) {
            if let Some(name) = end.tags.get("name").and_then(|n| legend(n, 32)) {
                lines.push(name);
            }
            if let Some(r) = end.tags.get("ref") {
                refs.extend(r.split(';').map(|p| (p.trim().to_string(), None)));
            }
        }
    }
    let mut seen = HashSet::new();
    lines.retain(|l| seen.insert(l.clone()));
    let lines = lines
        .into_iter()
        .take(MAX_LINES)
        .enumerate()
        .map(|(i, text)| Line {
            text,
            tint: colours.get(i).copied().flatten(),
        })
        .collect();
    let mut seen = HashSet::new();
    let routes = refs
        .into_iter()
        .filter_map(|(r, label)| {
            let (mark, cardinal) = style.mark(&r)?;
            seen.insert(mark.clone()).then_some(Route {
                mark,
                label: label.or(cardinal),
            })
        })
        .take(MAX_ROUTES)
        .collect();
    Content {
        number,
        lines,
        routes,
    }
}

/// The first road that is not a link where an exit's ramp ends, followed through ramp
/// splits by its straightest way on.
fn leads_to<'a>(
    exit: &Exit,
    roads: &'a [Road],
    at_node: &HashMap<u64, Vec<(usize, usize)>>,
    named_at: &HashMap<u64, Vec<&'a ProcessedWay>>,
) -> Option<&'a ProcessedWay> {
    let mut way = exit.branch.way;
    let mut forward = exit.forward;
    let mut seen = HashSet::new();
    for _ in 0..12 {
        if !seen.insert(way.id) {
            return None;
        }
        let end = if forward {
            way.nodes.last()?
        } else {
            way.nodes.first()?
        };
        if let Some(found) = named_at.get(&end.id).and_then(|ways| {
            ways.iter().find(|w| {
                w.id != way.id && !is_main(w.tags.get("highway").map_or("", |h| h.as_str()))
            })
        }) {
            return Some(found);
        }
        // On along the next link starting here.
        let next = at_node.get(&end.id)?.iter().find(|&&(r, i)| {
            let road = &roads[r];
            road.way.id != way.id
                && is_link(road.highway)
                && ((i == 0 && road.flow != Flow::Backward)
                    || (i + 1 == road.way.nodes.len() && road.flow != Flow::Forward))
        })?;
        way = roads[next.0].way;
        forward = next.1 == 0;
    }
    None
}

/// Plans an exit's signs; whether it has the one that counts, over the road for an exit that
/// says something and in the gore for one that does not.
#[allow(clippy::too_many_arguments)]
fn add_sites(
    plan: &mut GuidePlan,
    approach: &Approach,
    exit: &Exit,
    roads: &[Road],
    at_node: &HashMap<u64, Vec<(usize, usize)>>,
    content: &Content,
    style: Style,
    scale: f64,
    heading: f64,
    bedrock: bool,
) -> bool {
    let tint = style.panel_tint(approach.road.highway == "motorway");
    let mut signed = false;
    let american = style.layout == Layout::NorthAmerica;
    // The gantry panel: destinations and routes, the exit number on a tab or in its box.
    let gantry_panel = {
        let mut lines = content.lines.clone();
        let mut routes = content.routes.clone();
        loop {
            let made = GuidePanel::new(
                style.layout,
                tint,
                Kind::Direction,
                exit.side,
                if american {
                    None
                } else {
                    content.number.clone()
                },
                routes.clone(),
                lines.clone(),
            );
            if made.is_some() || (lines.is_empty() && routes.is_empty()) {
                break made;
            }
            // Too big for a gantry: drop the last line, then the last route.
            if lines.len() > 1 || routes.is_empty() {
                lines.pop();
            } else {
                routes.pop();
            }
        }
    };
    let tab = if american {
        content.number.clone().and_then(|n| {
            GuidePanel::new(
                Layout::NorthAmerica,
                tint,
                Kind::Tab,
                exit.side,
                Some(n),
                Vec::new(),
                Vec::new(),
            )
        })
    } else {
        None
    };
    let gore_panel = GuidePanel::new(
        style.layout,
        tint,
        Kind::Gore,
        exit.side,
        content.number.clone(),
        Vec::new(),
        Vec::new(),
    );

    let approach_way = approach.road.way;
    let half = highway_block_range(approach.road.highway, &approach_way.tags, scale);
    if let Some(panel) = gantry_panel {
        let back = (GANTRY_BACK_M * scale).max(16.0);
        let slack = (GANTRY_SLACK_M * scale).max(10.0);
        let spots = gantry_spots(approach, roads, at_node, back, slack, heading, false);
        if !spots.is_empty() {
            signed = true;
            let (spots, folded) = across(spots, bedrock);
            plan.sites
                .entry(spots[0].way)
                .or_default()
                .push(Site::Gantry {
                    half,
                    side: exit.side,
                    panel: panel_key(&panel, folded),
                    tab: tab.as_ref().map(|t| panel_key(t, folded)),
                    spots,
                });
        }
    }
    // An advance sign further back, at the longest signed distance the road allows before
    // an earlier exit.
    if !content.lines.is_empty() || !content.routes.is_empty() {
        for (metres, label) in style.advance_distances() {
            let back = metres * scale;
            let slack = (ADVANCE_SLACK_M * scale).max(10.0);
            if back < (MIN_ADVANCE_M * scale).max(60.0) {
                continue;
            }
            let spots = gantry_spots(approach, roads, at_node, back, slack, heading, true);
            if spots.is_empty() {
                continue;
            }
            let (spots, folded) = across(spots, bedrock);
            let mut lines = content.lines.clone();
            let advance = loop {
                let made = GuidePanel::new(
                    style.layout,
                    tint,
                    Kind::Advance(label.to_string()),
                    exit.side,
                    if american {
                        None
                    } else {
                        content.number.clone()
                    },
                    content.routes.clone(),
                    lines.clone(),
                );
                if made.is_some() || lines.is_empty() {
                    break made;
                }
                lines.pop();
            };
            if let Some(advance) = advance {
                plan.sites
                    .entry(spots[0].way)
                    .or_default()
                    .push(Site::Gantry {
                        half,
                        side: exit.side,
                        panel: panel_key(&advance, folded),
                        tab: tab.as_ref().map(|t| panel_key(t, folded)),
                        spots,
                    });
            }
            break;
        }
    }
    if let Some(panel) = gore_panel {
        // Down the exit from the node, to where the gap between it and the carriageway has
        // room for the sign across it; the sign stands in the middle of the gap.
        let nodes = &exit.branch.way.nodes;
        let path: Vec<(&ProcessedNode, u64)> = walk(nodes, exit.index, exit.forward)
            .map(|n| (n, exit.branch.way.id))
            .collect();
        let branch_half = highway_block_range(exit.branch.highway, &exit.branch.way.tags, scale);
        let (cols, _) = panel.dims();
        let cells = cells_along(&path, 200.0 * scale.max(0.5));
        let node = (exit.node.x as f64, exit.node.z as f64);
        let d = approach.dir;
        let mut spots: Vec<(i32, i32)> = Vec::new();
        for ((x, z), _, _) in &cells {
            let (vx, vz) = (*x as f64 - node.0, *z as f64 - node.1);
            let along = vx * d.0 + vz * d.1;
            let across = vx * -d.1 + vz * d.0;
            let a = across.abs();
            let gap = a - (branch_half + half + 1) as f64;
            if along <= 0.0 || gap < cols as f64 + 2.0 {
                continue;
            }
            let mid = (half as f64 + a - branch_half as f64) / 2.0 * across.signum();
            let spot = (
                (node.0 + d.0 * along - d.1 * mid).round() as i32,
                (node.1 + d.1 * along + d.0 * mid).round() as i32,
            );
            if spots.last() != Some(&spot) {
                spots.push(spot);
            }
            if spots.len() >= 40 {
                break;
            }
        }
        if !spots.is_empty() {
            signed |= content.lines.is_empty() && content.routes.is_empty();
            plan.sites
                .entry(exit.branch.way.id)
                .or_default()
                .push(Site::Gore {
                    spots,
                    dir: approach.dir,
                    panel: DecalKey::Guide(Box::new(panel)),
                });
        }
    }
    signed
}

/// Whether a gantry over `spots` lies diagonally, as its first one asks, and the spots it does
/// not lie too skewed over, on a curve.
fn across(mut spots: Vec<Spot>, bedrock: bool) -> (Vec<Spot>, bool) {
    // At every inside corner the folded panel needs two frames in one cell.
    // Bedrock uses the nearest cardinal face instead. The gantry span below
    // already accounts for the angle across the road.
    if bedrock {
        return (spots, false);
    }
    let folded = spots.first().is_some_and(|s| is_diagonal(s.dir));
    spots.retain(|s| {
        let (x, z) = (s.dir.0.abs(), s.dir.1.abs());
        let square = if folded {
            (x + z) * FRAC_1_SQRT_2
        } else {
            x.max(z)
        };
        square >= MAX_SKEW.to_radians().cos()
    });
    (spots, folded)
}

fn panel_key(panel: &GuidePanel, folded: bool) -> DecalKey {
    DecalKey::Guide(Box::new(if folded {
        panel.folded()
    } else {
        panel.clone()
    }))
}

/// Centreline cells `back` blocks (give or take `slack`) ahead of the exit along its
/// approach, the nearest to `back` first. Cells on a way in a tunnel are left out; with
/// `before_exits`, so is anything past an earlier exit, which the sign would come before.
fn gantry_spots(
    approach: &Approach,
    roads: &[Road],
    at_node: &HashMap<u64, Vec<(usize, usize)>>,
    back: f64,
    slack: f64,
    heading: f64,
    before_exits: bool,
) -> Vec<Spot> {
    let mut dark: HashSet<u64> = HashSet::new();
    let mut path = upstream(
        approach,
        roads,
        at_node,
        back + slack + 2.0,
        heading,
        &mut dark,
    );
    if before_exits {
        // Cut at the first node behind the exit where another link leaves the road.
        if let Some(cut) = path.iter().skip(1).position(|(n, way)| {
            at_node.get(&n.id).is_some_and(|here| {
                here.iter().any(|&(r, i)| {
                    let road = &roads[r];
                    road.way.id != *way
                        && is_link(road.highway)
                        && ((i == 0 && road.flow != Flow::Backward)
                            || (i + 1 == road.way.nodes.len() && road.flow == Flow::Backward))
                })
            })
        }) {
            path.truncate(cut + 1);
        }
    }
    let cells = cells_along(&path, back + slack + 2.0);
    let mut spots: Vec<(f64, Spot)> = cells
        .iter()
        .enumerate()
        .filter(|(_, (_, _, way))| !dark.contains(way))
        .filter_map(|(k, &((x, z), dir, way))| {
            let from_exit = k as f64;
            (from_exit >= back - slack && from_exit <= back + slack).then(|| {
                (
                    (from_exit - back).abs(),
                    Spot {
                        x,
                        z,
                        // `path` runs against traffic, so traffic heads the other way.
                        dir: (-dir.0, -dir.1),
                        way,
                    },
                )
            })
        })
        .collect();
    spots.sort_by(|a, b| a.0.total_cmp(&b.0));
    spots.into_iter().map(|(_, s)| s).collect()
}

/// Nodes from the exit back against traffic along the approach, onto the main road that
/// leads into it where the approach way starts, about `reach` blocks, with headings taken
/// over `heading` blocks. Ways in a tunnel on the way go into `dark`.
fn upstream<'a>(
    approach: &Approach<'a>,
    roads: &'a [Road<'a>],
    at_node: &HashMap<u64, Vec<(usize, usize)>>,
    reach: f64,
    heading: f64,
    dark: &mut HashSet<u64>,
) -> Vec<(&'a ProcessedNode, u64)> {
    let mut out: Vec<(&ProcessedNode, u64)> = Vec::new();
    let mut way = approach.road.way;
    let mut index = approach.index;
    // Against traffic: backwards along the node order when traffic runs forwards.
    let mut back = !approach.forward;
    let mut run = 0.0;
    let mut seen = HashSet::new();
    loop {
        if !seen.insert(way.id) {
            break;
        }
        if !way_carries_signs(way) {
            dark.insert(way.id);
        }
        for n in walk(&way.nodes, index, back) {
            if let Some((last, _)) = out.last() {
                run += ((n.x - last.x) as f64).hypot((n.z - last.z) as f64);
                if last.id == n.id {
                    continue;
                }
            }
            out.push((n, way.id));
        }
        if run >= reach {
            break;
        }
        // The way ends: on along the main road that runs straightest into its first node. One
        // that has to turn there, off a ramp or round a U-turn, brings other traffic.
        let Some((end, _)) = out.last() else {
            break;
        };
        let on = heading_along(out.iter().rev().map(|(n, _)| *n), heading).unwrap_or(approach.dir);
        let least = MAX_BEND.to_radians().cos();
        let feeder = at_node
            .get(&end.id)
            .into_iter()
            .flatten()
            .filter_map(|&(r, i)| {
                let road = &roads[r];
                if road.way.id == way.id || !is_main(road.highway) {
                    return None;
                }
                let last = road.way.nodes.len() - 1;
                if !(i == last && road.flow != Flow::Backward
                    || i == 0 && road.flow != Flow::Forward)
                {
                    return None;
                }
                // A way too short to have a heading is passed through, if none is better.
                let straight = heading_along(walk(&road.way.nodes, i, i == 0), heading)
                    .map_or(least, |from| -(on.0 * from.0 + on.1 * from.1));
                (straight >= least).then_some((straight, r, i))
            })
            .max_by(|a, b| a.0.total_cmp(&b.0));
        let Some((_, r, i)) = feeder else {
            break;
        };
        way = roads[r].way;
        index = i;
        // Against traffic: towards the first node when it flows forward into this one.
        back = i == 0;
    }
    out
}

// ---------- building ----------

/// Blocks a gantry and its signs are built from.
const POST: Block = ANDESITE_WALL;
const CHORD: Block = POLISHED_ANDESITE;
const LATTICE: Block = IRON_BARS;
const BOARD: Block = LIGHT_GRAY_CONCRETE;
/// Free headroom over the road under a gantry's lowest panel, in blocks.
const CLEARANCE: i32 = 6;
/// How far past the carriageway's edge a gantry post may stand, over other roadways.
const POST_REACH: i32 = 26;
/// Deepest embankment a gantry post reaches down.
const MAX_POST_DROP: i32 = 12;
/// Height of the posts under a gore sign.
const GORE_POSTS: i32 = 2;

/// Item frame facing toward traffic heading `dir`.
pub(crate) fn facing_against(dir: (f64, f64)) -> i8 {
    WorldEditor::facing_for_normal(
        (-dir.0 * 1000.0).round() as i32,
        (-dir.1 * 1000.0).round() as i32,
    )
}

/// Viewer's right for a frame `facing` the viewer, and the offset from a host to its frame.
pub(crate) fn axes(facing: i8) -> ((i32, i32), (i32, i32)) {
    match facing {
        2 => ((-1, 0), (0, -1)),
        3 => ((1, 0), (0, 1)),
        4 => ((0, 1), (-1, 0)),
        _ => ((0, -1), (1, 0)),
    }
}

/// Whether a road heading `dir` runs nearer to a diagonal than to an axis.
fn is_diagonal(dir: (f64, f64)) -> bool {
    dir.0.abs().min(dir.1.abs()) > dir.0.abs().max(dir.1.abs()) * (PI / 8.0).tan()
}

/// How a gantry lies: along an axis, or corner to corner across a diagonal road, where each
/// block of the panel shows traffic two faces.
struct Lay {
    folded: bool,
    /// Step to the next column on the viewer's right.
    right: (i32, i32),
    /// From a column's cell on the panel's line to the truss behind it.
    back: (i32, i32),
}

impl Lay {
    fn across(dir: (f64, f64), folded: bool) -> Lay {
        if !folded {
            let (right, front) = axes(facing_against(dir));
            return Lay {
                folded,
                right,
                back: (-front.0, -front.1),
            };
        }
        let sign = |v: f64| if v < 0.0 { -1 } else { 1 };
        let (sx, sz) = (sign(dir.0), sign(dir.1));
        Lay {
            folded,
            right: (-sz, sx),
            // Of the two cells behind a block, the one on the viewer's left: the other is
            // behind the next block too.
            back: if sx * sz > 0 { (sx, 0) } else { (0, sz) },
        }
    }

    /// The cells the frames on a block at (x, z) take.
    fn fronts(&self, (x, z): (i32, i32)) -> Vec<(i32, i32)> {
        if self.folded {
            let (dx, dz) = (self.right.1, -self.right.0);
            vec![(x - dx, z), (x, z - dz)]
        } else {
            vec![(x - self.back.0, z - self.back.1)]
        }
    }

    /// Blocks a panel `tiles` wide spans.
    fn blocks(&self, tiles: u32) -> i32 {
        if self.folded {
            tiles.div_ceil(2) as i32
        } else {
            tiles as i32
        }
    }

    fn fits(&self, editor: &WorldEditor, at: (i32, i32, i32), key: &DecalKey) -> bool {
        if self.folded {
            editor.folded_panel_fits(at, self.right, key)
        } else {
            editor.decal_panel_fits(at.0, at.1, at.2, self.facing(), key)
        }
    }

    fn hang(&self, editor: &mut WorldEditor, at: (i32, i32, i32), key: &DecalKey) -> bool {
        if self.folded {
            editor.place_folded_panel(at, self.right, key)
        } else {
            editor.place_decal_panel(at.0, at.1, at.2, self.facing(), key, false, true)
        }
    }

    /// The face a straight gantry's panel is on.
    fn facing(&self) -> i8 {
        WorldEditor::facing_for_normal(-self.back.0, -self.back.1)
    }
}

/// Whether a way's cells at grade or on a deck can carry a gantry: not in a tunnel or
/// under ground.
/// Writes a sign's block into a cell found open, over any grass or flowers there.
pub(crate) fn put(editor: &mut WorldEditor, block: Block, x: i32, y: i32, z: i32) {
    editor.set_block_absolute(block, x, y, z, None, Some(&[]));
}

/// Whether a sign post may stand at (x, z): off footways, cycle paths, rail beds and sunk
/// streets as well as the carriageway.
pub(crate) fn clear_of_ways(editor: &WorldEditor, x: i32, z: i32) -> bool {
    !editor.on_carriageway(x, z)
        && !editor.on_mapped_path(x, z)
        && !editor.on_rail_bed(x, z)
        && !editor.on_sunk_street(x, z)
}

pub(crate) fn way_carries_signs(way: &ProcessedWay) -> bool {
    let tag = |k: &str| way.tags.get(k).map(String::as_str);
    !(tag("tunnel").is_some_and(|t| t != "no")
        || tag("covered").is_some_and(|t| t != "no")
        || tag("location") == Some("underground")
        || tag("layer")
            .and_then(|l| l.parse::<i32>().ok())
            .is_some_and(|l| l < 0))
}

/// Builds the guide signs `way` owns: in one tile only, at their first spot with room.
pub fn place_for_way(
    editor: &mut WorldEditor,
    way: &ProcessedWay,
    footprints: &BuildingFootprintBitmap,
    bridges: &BridgeSurfaceMap,
) {
    let Some(ctx) = editor.signage() else {
        return;
    };
    for site in ctx.guide.sites_for(way.id) {
        match site {
            Site::Gantry {
                spots,
                half,
                side,
                panel,
                tab,
            } => {
                let Some(first) = spots.first() else {
                    continue;
                };
                if !editor.owns(first.x, first.z) {
                    continue;
                }
                for spot in spots {
                    if let Some((x, y, z)) = build_gantry(
                        editor,
                        spot,
                        *half,
                        *side,
                        panel,
                        tab.as_ref(),
                        footprints,
                        bridges,
                    ) {
                        ctx.note("motorway gantries", x, y, z);
                        break;
                    }
                }
            }
            Site::Gore { spots, dir, panel } => {
                let Some(&(x0, z0)) = spots.first() else {
                    continue;
                };
                if !editor.owns(x0, z0) {
                    continue;
                }
                for &(x, z) in spots {
                    if let Some((px, py, pz)) =
                        build_gore(editor, x, z, *dir, panel, footprints, bridges)
                    {
                        ctx.note("exit gore signs", px, py, pz);
                        break;
                    }
                }
            }
        }
    }
}

/// The surface a spot's road is at: a bridge deck there, else the road's own level.
fn road_level(editor: &WorldEditor, bridges: &BridgeSurfaceMap, x: i32, z: i32) -> i32 {
    bridges
        .deck_y_at(x, z)
        .unwrap_or_else(|| editor.get_ground_level(x, z))
}

/// Where a post can stand at (x, z): its footing Y, on the ground or on a bridge's edge.
fn post_footing(
    editor: &WorldEditor,
    footprints: &BuildingFootprintBitmap,
    bridges: &BridgeSurfaceMap,
    x: i32,
    z: i32,
    road_y: i32,
    elevated: bool,
) -> Option<i32> {
    if !clear_of_ways(editor, x, z) || footprints.contains(x, z) {
        return None;
    }
    // On a deck a post stands on it beside the lanes, or on the parapet at its edge.
    if let Some(deck) = bridges.deck_y_at(x, z) {
        return ((deck - road_y).abs() <= 2).then_some(deck);
    }
    if let Some((_, curb)) = bridges.nearest_railing(x, z, 0) {
        return ((curb - road_y).abs() <= 2).then_some(curb);
    }
    if editor.is_lc_water(x, z) {
        return None;
    }
    let ground = editor.get_ground_level(x, z);
    if elevated {
        // Off a viaduct's edge is the valley floor, which no gantry post reaches down to.
        return ((ground - road_y).abs() <= 2).then_some(ground);
    }
    // A post may reach down an embankment or stand at the top of a cutting.
    (road_y - ground <= MAX_POST_DROP && ground - road_y < CLEARANCE).then_some(ground)
}

/// Builds a gantry across the carriageway at `spot`; returns the top-left host of its panel.
#[allow(clippy::too_many_arguments)]
fn build_gantry(
    editor: &mut WorldEditor,
    spot: &Spot,
    half: i32,
    side: Side,
    panel: &DecalKey,
    tab: Option<&DecalKey>,
    footprints: &BuildingFootprintBitmap,
    bridges: &BridgeSurfaceMap,
) -> Option<(i32, i32, i32)> {
    let ctx = editor.signage()?;
    let entry = ctx.registry.get(panel)?;
    let tab_entry = tab.and_then(|t| ctx.registry.get(t));
    let folded = matches!(panel, DecalKey::Guide(p) if p.is_folded());
    let lay = Lay::across(spot.dir, folded);
    let (rx, rz) = lay.right;
    let (cols, rows) = (lay.blocks(entry.cols), entry.rows as i32);
    let road_y = road_level(editor, bridges, spot.x, spot.z);

    // The carriageway across the gantry's line, in columns: half / cos of its skew to the
    // road, and fewer columns where they go corner to corner.
    let perp = (-spot.dir.1, spot.dir.0);
    let cos = (rx as f64 * perp.0 + rz as f64 * perp.1).abs().max(0.5);
    let reach = (half as f64 / cos).ceil() as i32;
    // Posts just past the paving on either side, or further out where the shoulder is taken.
    // Where roadways run side by side the gantry spans them all, as real ones do.
    let elevated = bridges.deck_y_at(spot.x, spot.z).is_some();
    let post = |from: i32, sign: i32| {
        (from..=reach + POST_REACH).find_map(|k| {
            let k = k * sign;
            let (px, pz) = (spot.x + rx * k + lay.back.0, spot.z + rz * k + lay.back.1);
            post_footing(editor, footprints, bridges, px, pz, road_y, elevated)
                .map(|g| (px, pz, g, k))
        })
    };
    // Columns along the viewer's right axis, from the left post's offset to the right's. A
    // panel wider than the road has the posts stand further out.
    let span = |l: &(i32, i32, i32, i32), r: &(i32, i32, i32, i32)| r.3 - l.3 - 1;
    let (mut left, mut right) = (post(reach, -1)?, post(reach, 1)?);
    if cols > span(&left, &right) {
        let from = reach.max((cols + 2) / 2);
        (left, right) = (post(from, -1)?, post(from, 1)?);
    }
    let (lo, hi) = (left.3, right.3);
    if cols > span(&left, &right) {
        return None;
    }
    // Over the lanes on the exit's side, kept between the posts.
    let traffic_right = (-spot.dir.1, spot.dir.0);
    let exit_toward = {
        let along = rx as f64 * traffic_right.0 + rz as f64 * traffic_right.1;
        let toward_right = (along > 0.0) == (side == Side::Right);
        if toward_right {
            1
        } else {
            -1
        }
    };
    let centre = exit_toward * reach / 2;
    let start = (centre - (cols - 1) / 2).clamp(lo + 1, hi - cols);
    let bottom = road_y + CLEARANCE;
    let top = bottom + rows - 1;
    let tab_rows = i32::from(tab_entry.is_some());
    let beam = top + tab_rows + 1;
    if beam - road_y > 24 {
        return None;
    }
    let host = |c: i32| (spot.x + rx * c, spot.z + rz * c);
    let behind = |c: i32| (host(c).0 + lay.back.0, host(c).1 + lay.back.1);

    // Room: free cells for the panel, its frames, the truss behind and the posts.
    let tab_cols = tab_entry.map_or(0, |e| lay.blocks(e.cols));
    let tab_start = if exit_toward > 0 {
        start + cols - tab_cols
    } else {
        start
    };
    if tab_cols > 0 && (tab_start < lo + 1 || tab_start + tab_cols - 1 > hi - 1) {
        return None;
    }
    let mut needed: Vec<(i32, i32, i32)> = Vec::new();
    for c in start..start + cols {
        for (x, z) in std::iter::once(host(c)).chain(lay.fronts(host(c))) {
            needed.extend((bottom..=top).map(|y| (x, y, z)));
        }
    }
    for c in tab_start..tab_start + tab_cols {
        for (x, z) in std::iter::once(host(c)).chain(lay.fronts(host(c))) {
            needed.push((x, top + 1, z));
        }
    }
    if folded {
        // Cells set corner to corner need the ones between them to hold together.
        for (x, z) in (lo..hi).map(host) {
            needed.extend([(x, bottom, z), (x, beam, z)]);
        }
    }
    for c in lo..=hi {
        let (bx, bz) = behind(c);
        needed.push((bx, bottom, bz));
        needed.push((bx, beam, bz));
    }
    // The cell right over a post's footing may hold a bridge's parapet, which the post
    // takes the place of.
    for &(px, pz, footing, _) in &[left, right] {
        for y in footing + 2..=beam {
            needed.push((px, y, pz));
        }
    }
    let road_cells: Vec<(i32, i32)> = (lo..=hi).map(host).chain((lo..=hi).map(behind)).collect();
    // A deck or roof over the gantry's line, built or yet to be, leaves no room.
    if road_cells.iter().any(|&(x, z)| {
        bridges
            .deck_y_at(x, z)
            .is_some_and(|d| d > road_y + 1 && d <= beam + 2)
            || footprints.contains(x, z)
    }) {
        return None;
    }
    if needed
        .iter()
        .any(|&(x, y, z)| !editor.in_bounds(x, z) || !editor.cell_open_at(x, y, z))
    {
        return None;
    }

    // Nothing is built unless the panel will hang on it.
    let (ax, az) = host(start);
    if !lay.fits(editor, (ax, top, az), panel) {
        return None;
    }
    let (tx, tz) = host(tab_start);
    let tab = tab.filter(|t| tab_cols > 0 && lay.fits(editor, (tx, top + 1, tz), t));

    // The truss: posts up to the beam, a chord under and over, iron lattice between.
    for &(px, pz, footing, _) in &[left, right] {
        for y in footing + 1..beam {
            put(editor, POST, px, y, pz);
        }
        put(editor, CHORD, px, beam, pz);
    }
    let between = (lo..hi).filter(|_| folded).map(host);
    for (bx, bz) in (lo + 1..hi).map(behind).chain(between) {
        put(editor, CHORD, bx, beam, bz);
        put(editor, CHORD, bx, bottom, bz);
        for y in bottom + 1..beam {
            if editor.cell_open_at(bx, y, bz) {
                put(editor, LATTICE, bx, y, bz);
            }
        }
    }
    // The panel's backing, then the panel on it facing traffic.
    for c in start..start + cols {
        let (hx, hz) = host(c);
        for y in bottom..=top {
            put(editor, BOARD, hx, y, hz);
        }
    }
    if !lay.hang(editor, (ax, top, az), panel) {
        return None;
    }
    if let Some(tab) = tab {
        for c in tab_start..tab_start + tab_cols {
            let (hx, hz) = host(c);
            put(editor, BOARD, hx, top + 1, hz);
        }
        lay.hang(editor, (tx, top + 1, tz), tab);
    }
    Some((ax, top, az))
}

/// Builds the sign in the gore at (x, z) on posts, facing traffic heading `dir`.
fn build_gore(
    editor: &mut WorldEditor,
    x: i32,
    z: i32,
    dir: (f64, f64),
    panel: &DecalKey,
    footprints: &BuildingFootprintBitmap,
    bridges: &BridgeSurfaceMap,
) -> Option<(i32, i32, i32)> {
    let ctx = editor.signage()?;
    let entry = ctx.registry.get(panel)?;
    let facing = facing_against(dir);
    let ((rx, rz), (fx, fz)) = axes(facing);
    let (cols, rows) = (entry.cols as i32, entry.rows as i32);
    let start = -(cols - 1) / 2;
    let columns: Vec<(i32, i32)> = (start..start + cols)
        .map(|c| (x + rx * c, z + rz * c))
        .collect();
    // The whole sign and the cells in front of it stand off every road, at grade.
    let ground = editor.get_ground_level(x, z);
    for &(cx, cz) in &columns {
        for (px, pz) in [(cx, cz), (cx + fx, cz + fz)] {
            if !editor.in_bounds(px, pz)
                || !clear_of_ways(editor, px, pz)
                || footprints.contains(px, pz)
                || bridges.contains(px, pz)
                || editor.is_lc_water(px, pz)
                || (editor.get_ground_level(px, pz) - ground).abs() > 2
            {
                return None;
            }
        }
    }
    let bottom = ground + GORE_POSTS + 1;
    let top = bottom + rows - 1;
    let posts = [columns[0], columns[columns.len() - 1]];
    for &(cx, cz) in &columns {
        for y in bottom..=top {
            if !editor.cell_open_at(cx, y, cz) || !editor.cell_open_at(cx + fx, y, cz + fz) {
                return None;
            }
        }
    }
    for &(px, pz) in &posts {
        for y in ground + 1..bottom {
            if !editor.cell_open_at(px, y, pz) {
                return None;
            }
        }
    }
    let (ax, az) = columns[0];
    if !editor.decal_panel_fits(ax, top, az, facing, panel) {
        return None;
    }
    for &(px, pz) in &posts {
        for y in ground + 1..bottom {
            put(editor, POST, px, y, pz);
        }
    }
    for &(cx, cz) in &columns {
        for y in bottom..=top {
            put(editor, BOARD, cx, y, cz);
        }
    }
    editor
        .place_decal_panel(ax, top, az, facing, panel, false, true)
        .then_some((ax, top, az))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::coordinate_system::cartesian::XZBBox;
    use crate::element_processing::building_test_support::{tag_map, test_editor};
    use crate::element_processing::signage::SignageContext;
    use std::sync::Arc;

    fn plan(elements: &[ProcessedElement], style: Style, scale: f64) -> GuidePlan {
        super::plan(elements, style, scale, false)
    }

    fn node(id: u64, x: i32, z: i32, tags: &[(&str, &str)]) -> ProcessedNode {
        ProcessedNode {
            id,
            tags: tag_map(tags).into(),
            x,
            z,
        }
    }

    fn way(id: u64, nodes: Vec<ProcessedNode>, tags: &[(&str, &str)]) -> ProcessedElement {
        ProcessedElement::Way(ProcessedWay {
            id,
            nodes,
            tags: tag_map(tags),
        })
    }

    fn us() -> Style {
        Style::for_country(Some("US"), false)
    }

    /// A northbound motorway along x = 100 from z = 600 to 0, exit 14E leaving to the right
    /// (east) at z = 300 onto a ramp with `ramp_tags`; a two-way street at the ramp's end.
    fn interchange(
        motorway_tags: &[(&str, &str)],
        ramp_tags: &[(&str, &str)],
    ) -> Vec<ProcessedElement> {
        let junction = node(
            2,
            100,
            300,
            &[("highway", "motorway_junction"), ("ref", "14E")],
        );
        vec![
            way(
                10,
                vec![
                    node(1, 100, 600, &[]),
                    junction.clone(),
                    node(3, 100, 0, &[]),
                ],
                motorway_tags,
            ),
            way(
                11,
                vec![junction, node(4, 130, 220, &[]), node(5, 170, 140, &[])],
                ramp_tags,
            ),
            way(
                12,
                vec![node(5, 170, 140, &[]), node(6, 300, 140, &[])],
                &[
                    ("highway", "primary"),
                    ("name", "Main Street"),
                    ("ref", "US 41"),
                ],
            ),
        ]
    }

    /// The interchange with two more lanes leaving `gap` blocks apart after its exit, as a
    /// customs plaza fans out; the lanes' tags are `lanes`.
    fn plaza(
        ramp: &[(&str, &str)],
        lanes: [&[(&str, &str)]; 2],
        gap: i32,
    ) -> Vec<ProcessedElement> {
        let mut all = interchange(&[("highway", "motorway"), ("ref", "I 80")], ramp);
        let (a, b) = (300 - gap, 300 - 2 * gap);
        let splits = [node(20, 100, a, &[]), node(21, 100, b, &[])];
        let ProcessedElement::Way(main) = &mut all[0] else {
            unreachable!()
        };
        main.nodes[1].tags = tag_map(&[]).into();
        main.nodes.splice(2..2, splits.clone());
        let ProcessedElement::Way(first) = &mut all[1] else {
            unreachable!()
        };
        first.nodes[0].tags = tag_map(&[]).into();
        for (k, (split, tags)) in splits.into_iter().zip(lanes).enumerate() {
            let (id, z) = (30 + k as u64, split.z);
            all.push(way(
                id,
                vec![
                    split,
                    node(40 + id, 130, z - 80, &[]),
                    node(50 + id, 170, z - 160, &[]),
                ],
                tags,
            ));
        }
        all
    }

    fn overhead(plan: &GuidePlan) -> usize {
        plan.all()
            .filter(|(_, s)| {
                matches!(s, Site::Gantry { panel: DecalKey::Guide(p), .. } if !p.is_advance())
            })
            .count()
    }

    #[test]
    fn lanes_that_say_the_same_are_signed_once() {
        let usa: &[(&str, &str)] = &[
            ("highway", "motorway_link"),
            ("destination", "United States of America"),
        ];
        let canada: &[(&str, &str)] = &[("highway", "motorway_link"), ("destination", "Canada")];
        let once = plan(&plaza(usa, [usa, usa], 15), us(), 1.0);
        assert_eq!(overhead(&once), 1);
        let gores = once.all().filter(|(_, s)| matches!(s, Site::Gore { .. }));
        assert!(gores.count() <= 1);
        // The first lane carries the sign, ahead of every split.
        for (_, site) in once.all() {
            if let Site::Gantry { spots, .. } = site {
                assert!(spots.iter().all(|s| s.z > 300));
            }
        }
        // Another destination keeps its sign, and the lane after it is still a repeat.
        assert_eq!(
            overhead(&plan(&plaza(usa, [canada, usa], 15), us(), 1.0)),
            2
        );
        // Further apart than a plaza is long they are exits of their own, as the two ramps of a
        // cloverleaf; at a smaller scale the same blocks are further.
        assert_eq!(overhead(&plan(&plaza(usa, [usa, usa], 140), us(), 1.0)), 3);
        assert_eq!(overhead(&plan(&plaza(usa, [usa, usa], 90), us(), 0.1)), 3);
    }

    #[test]
    fn only_an_exit_that_is_signed_stands_for_the_ones_after_it() {
        let usa: &[(&str, &str)] = &[
            ("highway", "motorway_link"),
            ("destination", "United States of America"),
        ];
        // The road starts 10 before the first split: too close for a gantry ahead of that one,
        // and of the next at 25, but not of the last at 40.
        let mut all = plaza(usa, [usa, usa], 15);
        let ProcessedElement::Way(main) = &mut all[0] else {
            unreachable!()
        };
        main.nodes[0] = node(1, 100, 310, &[]);
        assert_eq!(overhead(&plan(&all, us(), 1.0)), 1);
    }

    #[test]
    fn exits_to_the_other_side_are_exits_of_their_own() {
        let sides = |gap: i32, tags: &[(&str, &str)]| {
            let mut all = plaza(tags, [tags, tags], gap);
            // The second leaves to the left. The third is left out, and so is the street at the
            // first one's end, which would name it.
            all.pop();
            all.remove(2);
            let ProcessedElement::Way(second) = &mut all[2] else {
                unreachable!()
            };
            for n in &mut second.nodes[1..] {
                n.x = 200 - n.x;
            }
            plan(&all, us(), 1.0)
        };
        let gores = |p: &GuidePlan| {
            let gore = |s: &&(&u64, &Site)| matches!(s.1, Site::Gore { .. });
            p.all().filter(|s| gore(&s)).count()
        };
        let tampa: &[(&str, &str)] = &[("highway", "motorway_link"), ("destination", "Tampa")];
        assert_eq!(overhead(&sides(140, tampa)), 2);
        // Lanes of one plaza fan out to both sides.
        assert_eq!(overhead(&sides(15, tampa)), 1);
        // Untagged, each keeps the sign in its gore.
        assert_eq!(gores(&sides(100, &[("highway", "motorway_link")])), 2);
    }

    #[test]
    fn splits_on_one_block_are_still_a_repeat() {
        let usa: &[(&str, &str)] = &[
            ("highway", "motorway_link"),
            ("destination", "United States of America"),
        ];
        assert_eq!(overhead(&plan(&plaza(usa, [usa, usa], 0), us(), 1.0)), 1);
    }

    #[test]
    fn a_way_too_short_to_have_a_heading_is_passed_through() {
        let mut all = interchange(
            &[("highway", "motorway")],
            &[("highway", "motorway_link"), ("destination", "Tampa")],
        );
        // The road ends 10 before the exit, and a way whose ends share a block joins it on.
        let ProcessedElement::Way(main) = &mut all[0] else {
            unreachable!()
        };
        main.nodes[0] = node(7, 100, 310, &[]);
        let motorway: &[(&str, &str)] = &[("highway", "motorway")];
        let joint = vec![node(8, 100, 310, &[]), node(7, 100, 310, &[])];
        all.push(way(13, joint, motorway));
        let rest = vec![node(1, 100, 900, &[]), node(8, 100, 310, &[])];
        all.push(way(14, rest, motorway));
        assert_eq!(overhead(&plan(&all, us(), 1.0)), 1);
    }

    #[test]
    fn a_gantry_only_stands_where_it_is_near_square_to_the_road() {
        let at = |deg: f64| Spot {
            x: deg as i32,
            z: 0,
            dir: (deg.to_radians().cos(), deg.to_radians().sin()),
            way: 1,
        };
        let kept = |degs: &[f64]| {
            let (spots, folded) = across(degs.iter().map(|d| at(*d)).collect(), false);
            (spots.iter().map(|s| s.x).collect::<Vec<_>>(), folded)
        };
        let (spots, folded) = across(vec![at(45.0)], true);
        assert!(!folded && spots.len() == 1);
        assert_eq!(kept(&[25.0, 45.0, 5.0, 16.0]), (vec![25, 45, 16], true));
        assert_eq!(kept(&[20.0, 0.0, 40.0, 29.0]), (vec![20, 0, 29], false));
    }

    #[test]
    fn a_panel_wider_than_the_road_has_its_posts_further_out() {
        let xzbbox = XZBBox::rect_from_xz_lengths(200.0, 128.0).unwrap();
        let (mut editor, _) = gantry_world(&xzbbox);
        // A lane 5 wide under a panel of 9 blocks.
        let mut lane = crate::floodfill_cache::CoordinateBitmap::new(&xzbbox);
        for z in 0..128 {
            for x in 98..=102 {
                lane.set(x, z);
            }
        }
        editor.set_carriageway(Arc::new(lane));
        let line = Line {
            text: "United States of America".into(),
            tint: None,
        };
        let panel = GuidePanel::new(
            Layout::NorthAmerica,
            Tint::Green,
            Kind::Direction,
            Side::Right,
            None,
            Vec::new(),
            vec![line],
        )
        .unwrap();
        let key = panel_key(&panel, false);
        assert!(key.dims().0 > 7);
        let mut ctx = SignageContext::with_keys(vec![key.clone()]);
        let spot = Spot {
            x: 100,
            z: 64,
            dir: (0.0, -1.0),
            way: 10,
        };
        ctx.guide.sites.insert(
            10,
            vec![Site::Gantry {
                spots: vec![spot],
                half: 2,
                side: Side::Right,
                panel: key.clone(),
                tab: None,
            }],
        );
        editor.set_signage(Arc::new(ctx));
        let empty = crate::floodfill_cache::CoordinateBitmap::new_empty();
        let bridges = BridgeSurfaceMap::empty();
        place_for_way(&mut editor, &motorway_way(), &empty, &bridges);
        let (cols, rows) = key.dims();
        assert_eq!(editor.item_frames().len() as u32, cols * rows);
    }

    #[test]
    fn signs_stand_on_the_road_that_runs_on_into_the_exit_s() {
        // The approach starts 20 before the exit, where a road from the south runs on into
        // it and another from the north turns back into it, as after a border crossing.
        let mut all = interchange(
            &[("highway", "motorway")],
            &[("highway", "motorway_link"), ("destination", "Tampa")],
        );
        let start = node(7, 100, 320, &[]);
        let ProcessedElement::Way(main) = &mut all[0] else {
            unreachable!()
        };
        main.nodes[0] = start.clone();
        let motorway: &[(&str, &str)] = &[("highway", "motorway")];
        // The turning road comes first, and has the lower id.
        let turning = vec![node(8, 90, 0, &[]), node(9, 90, 280, &[]), start.clone()];
        let straight = vec![node(1, 100, 1000, &[]), start.clone()];
        all.insert(0, way(5, turning, motorway));
        all.push(way(13, straight.clone(), motorway));
        let gantries = |all: &[ProcessedElement]| {
            let plan = plan(all, us(), 1.0);
            let ways: Vec<u64> = plan
                .all()
                .filter(|(_, s)| matches!(s, Site::Gantry { .. }))
                .map(|(w, _)| *w)
                .collect();
            ways
        };
        let ways = gantries(&all);
        assert!(
            !ways.is_empty() && ways.iter().all(|w| *w == 13),
            "{ways:?}"
        );
        // A two-way road mapped away from the node brings traffic in just the same.
        all.pop();
        let away = straight.into_iter().rev().collect();
        all.push(way(13, away, &[("highway", "trunk"), ("motorroad", "yes")]));
        let ways = gantries(&all);
        assert!(
            !ways.is_empty() && ways.iter().all(|w| *w == 13),
            "{ways:?}"
        );
        // With only the turning road, its traffic still gets no sign.
        all.pop();
        let ways = gantries(&all);
        assert!(ways.iter().all(|w| *w == 10), "{ways:?}");
    }

    fn panel_text(key: &DecalKey) -> String {
        format!("{key:?}")
    }

    #[test]
    fn cardinal_directions_come_off_route_numbers() {
        assert_eq!(
            split_cardinal("I 95 North"),
            ("I 95", Some("NORTH".to_string()))
        );
        assert_eq!(
            split_cardinal("US-1 S"),
            ("US-1", Some("SOUTH".to_string()))
        );
        assert_eq!(split_cardinal("A 2"), ("A 2", None));
        assert_eq!(split_cardinal("M25"), ("M25", None));
    }

    #[test]
    fn countries_pick_their_colours_and_layouts() {
        let s = |c| Style::for_country(Some(c), false);
        assert_eq!(
            (s("US").layout, s("US").motorway),
            (Layout::NorthAmerica, Tint::Green)
        );
        assert_eq!(
            (s("DE").layout, s("DE").motorway, s("DE").trunk),
            (Layout::Europe, Tint::Blue, Tint::Yellow)
        );
        assert_eq!(s("IT").motorway, Tint::Green);
        assert_eq!(s("CH").motorway, Tint::Green);
        assert_eq!(
            (s("GB").layout, s("GB").motorway, s("GB").trunk),
            (Layout::Britain, Tint::Blue, Tint::Green)
        );
        assert_eq!(s("JP").motorway, Tint::Green);
        assert!(s("GB").drives_on_left && s("JP").drives_on_left && s("AU").drives_on_left);
        assert!(!s("DE").drives_on_left && !s("US").drives_on_left);
        // At sea: plain green, the most common.
        assert_eq!(Style::for_country(None, false).motorway, Tint::Green);
    }

    #[test]
    fn route_numbers_get_their_country_s_marks() {
        let mark = |c, r: &str| Style::for_country(Some(c), false).mark(r).map(|(m, _)| m);
        assert_eq!(mark("US", "I 95"), Some(Mark::Interstate("95".into())));
        assert_eq!(mark("US", "US 1"), Some(Mark::UsRoute("1".into())));
        assert_eq!(mark("US", "SR 528"), Some(Mark::Oval("528".into())));
        let plate = |t: &str, bg, fg| {
            Some(Mark::Plate {
                text: t.into(),
                bg,
                fg,
            })
        };
        assert_eq!(mark("DE", "A 7"), plate("A 7", Tint::Blue, Tint::White));
        assert_eq!(mark("DE", "B 3"), plate("B 3", Tint::Yellow, Tint::Black));
        assert_eq!(mark("DE", "E 45"), plate("E 45", Tint::Green, Tint::White));
        assert_eq!(mark("FR", "A 6"), plate("A 6", Tint::Red, Tint::White));
        assert_eq!(
            mark("NL", "N 271"),
            plate("N 271", Tint::Yellow, Tint::Black)
        );
        assert_eq!(mark("GB", "M25"), plate("M25", Tint::Blue, Tint::White));
        assert_eq!(mark("GB", "A40"), plate("A40", Tint::Green, Tint::Yellow));
        // German state roads are not signed with a number.
        assert_eq!(mark("DE", "L 123"), None);
        assert_eq!(mark("US", "東京"), None);
    }

    #[test]
    fn an_exit_gets_a_gantry_ahead_of_it_and_a_sign_in_its_gore() {
        let elements = interchange(
            &[("highway", "motorway"), ("oneway", "yes"), ("lanes", "3")],
            &[
                ("highway", "motorway_link"),
                ("destination", "Tampa;Port Manatee"),
                ("destination:ref", "US 41 North"),
            ],
        );
        let plan = plan(&elements, us(), 1.0);
        let gantries: Vec<_> = plan
            .all()
            .filter_map(|(w, s)| match s {
                Site::Gantry {
                    spots,
                    side,
                    panel,
                    tab,
                    ..
                } => Some((*w, spots, *side, panel, tab)),
                _ => None,
            })
            .collect();
        assert_eq!(
            gantries.len(),
            1,
            "no advance sign fits 300 blocks: {gantries:?}"
        );
        let (owner, spots, side, panel, tab) = &gantries[0];
        assert_eq!(*owner, 10);
        assert_eq!(*side, Side::Right);
        // The preferred spot stands 45 blocks before the exit, traffic heading north.
        assert_eq!((spots[0].x, spots[0].z), (100, 345));
        assert!(spots[0].dir.1 < -0.99);
        let text = panel_text(panel);
        assert!(
            text.contains("Tampa") && text.contains("Port Manatee"),
            "{text}"
        );
        assert!(
            text.contains("UsRoute(\"41\")") && text.contains("NORTH"),
            "{text}"
        );
        assert!(tab.as_ref().is_some_and(|t| panel_text(t).contains("14E")));
        let gores: Vec<_> = plan
            .all()
            .filter_map(|(w, s)| match s {
                Site::Gore { spots, dir, .. } => Some((*w, spots, *dir)),
                _ => None,
            })
            .collect();
        assert_eq!(gores.len(), 1);
        let (owner, spots, dir) = &gores[0];
        assert_eq!(*owner, 11);
        assert!(dir.1 < -0.99);
        // Between the carriageway and the ramp, east of the motorway and short of the ramp.
        let (x, z) = spots[0];
        assert!(x > 104 && z < 300, "{spots:?}");
    }

    #[test]
    fn an_untagged_exit_names_the_road_it_leads_to() {
        let elements = interchange(&[("highway", "motorway")], &[("highway", "motorway_link")]);
        let plan = plan(&elements, us(), 1.0);
        let panel = plan
            .all()
            .find_map(|(_, s)| match s {
                Site::Gantry { panel, .. } => Some(panel_text(panel)),
                _ => None,
            })
            .expect("a gantry");
        assert!(
            panel.contains("Main Street") && panel.contains("UsRoute(\"41\")"),
            "{panel}"
        );
    }

    #[test]
    fn a_long_approach_gets_an_advance_sign_with_the_distance() {
        let mut elements = interchange(
            &[("highway", "motorway")],
            &[("highway", "motorway_link"), ("destination", "Gennep")],
        );
        // Lengthen the approach to 900 blocks.
        if let ProcessedElement::Way(w) = &mut elements[0] {
            w.nodes[0].z = 1200;
        }
        let nl = Style::for_country(Some("NL"), false);
        let plan = plan(&elements, nl, 1.0);
        let texts: Vec<String> = plan
            .all()
            .filter_map(|(_, s)| match s {
                Site::Gantry { panel, spots, .. } => {
                    Some(format!("{} @{}", panel_text(panel), spots[0].z))
                }
                _ => None,
            })
            .collect();
        assert_eq!(texts.len(), 2, "{texts:?}");
        assert!(
            texts
                .iter()
                .any(|t| t.contains("Advance(\"500 m\")") && t.ends_with("@800")),
            "{texts:?}"
        );
    }

    #[test]
    fn exits_off_two_way_roads_only_leave_to_the_near_side() {
        // A two-way trunk along x; a link leaving to the north-east at x = 100.
        let junction = node(2, 100, 300, &[]);
        let elements = vec![
            way(
                10,
                vec![
                    node(1, 0, 300, &[]),
                    junction.clone(),
                    node(3, 400, 300, &[]),
                ],
                &[("highway", "trunk"), ("motorroad", "yes")],
            ),
            way(
                11,
                vec![junction, node(4, 160, 270, &[]), node(5, 220, 240, &[])],
                &[
                    ("highway", "trunk_link"),
                    ("oneway", "yes"),
                    ("destination", "Leeds"),
                ],
            ),
        ];
        // Driving on the right, eastbound traffic has the north side on its left: no exit.
        let right = plan(&elements, Style::for_country(Some("DE"), false), 1.0);
        assert!(right.all().next().is_none());
        // Driving on the left, it is the near side.
        let left = plan(&elements, Style::for_country(Some("GB"), true), 1.0);
        assert!(left.all().any(|(_, s)| matches!(
            s,
            Site::Gantry {
                side: Side::Left,
                ..
            }
        )));
        // Without the motorroad tag the link is a slip lane at a junction, not an exit.
        let mut at_grade = elements.clone();
        if let ProcessedElement::Way(w) = &mut at_grade[0] {
            w.tags.remove("motorroad");
        }
        let left = plan(&at_grade, Style::for_country(Some("GB"), true), 1.0);
        assert!(left.all().next().is_none());
    }

    #[test]
    fn advance_signs_reach_back_onto_the_way_feeding_the_approach() {
        // The motorway split 300 blocks before the exit, as it is at bridges.
        let split = node(7, 100, 600, &[]);
        let mut elements = interchange(
            &[("highway", "motorway")],
            &[("highway", "motorway_link"), ("destination", "Gennep")],
        );
        if let ProcessedElement::Way(w) = &mut elements[0] {
            w.nodes[0] = split.clone();
        }
        elements.push(way(
            13,
            vec![node(8, 100, 1300, &[]), split],
            &[("highway", "motorway")],
        ));
        let nl = Style::for_country(Some("NL"), false);
        let advance: Vec<(u64, i32)> = plan(&elements, nl, 1.0)
            .all()
            .filter_map(|(w, s)| match s {
                Site::Gantry {
                    panel: DecalKey::Guide(p),
                    spots,
                    ..
                } if p.is_advance() => Some((*w, spots[0].z)),
                _ => None,
            })
            .collect();
        assert_eq!(advance.len(), 1, "{advance:?}");
        let (owner, z) = advance[0];
        assert_eq!(owner, 13, "on the feeding way, which builds it");
        assert!((1295..=1300).contains(&z), "1000 m back: {z}");
    }

    #[test]
    fn the_country_decides_the_driving_side_where_it_is_known() {
        // Busan lies in the coarse box drawn for Japan, but Korea drives on the right.
        assert!(!Style::at(35.1, 129.04).drives_on_left);
        assert!(Style::at(35.68, 139.76).drives_on_left);
        // Hong Kong and Macau are too small for the borders, and drive on the left.
        assert!(Style::at(22.32, 114.17).drives_on_left);
        assert!(Style::at(22.19, 113.55).drives_on_left);
        assert!(!Style::at(23.13, 113.26).drives_on_left);
        // Next door in Zhuhai and Shenzhen they drive on the right.
        assert!(!Style::at(22.27, 113.57).drives_on_left);
        assert!(!Style::at(22.54, 114.05).drives_on_left);
        assert!(Style::for_country(Some("SZ"), false).drives_on_left);
    }

    #[test]
    fn small_territories_keep_left_without_changing_mainland_traffic() {
        for (lat, lon, code) in [
            (22.2802, 114.1537, "HK"), // Caine Road
            (22.308, 113.919, "HK"),   // Chek Lap Kok airport
            (22.514, 114.065, "HK"),   // Lok Ma Chau
            (22.144, 113.562, "MO"),   // Cotai
            (22.214, 113.549, "MO"),   // Border Gate
            (35.899, 14.515, "MT"),    // Valletta
            (36.045, 14.238, "MT"),    // Gozo
            (22.486, 113.911, "CN"),   // Shekou, Shenzhen
            (22.520, 114.070, "CN"),   // Futian, Shenzhen
            (22.219, 113.530, "CN"),   // Gongbei, Zhuhai
            (22.140, 113.530, "CN"),   // Hengqin, Zhuhai
        ] {
            let style = Style::at(lat, lon);
            assert_eq!(style.country(), Some(code), "{lat}, {lon}");
            assert_eq!(style.drives_on_left(), code != "CN", "{lat}, {lon}");
        }
    }

    #[test]
    fn no_gantry_stands_in_a_tunnel() {
        let elements = interchange(
            &[("highway", "motorway"), ("tunnel", "yes")],
            &[("highway", "motorway_link"), ("destination", "Tampa")],
        );
        let plan = plan(&elements, us(), 1.0);
        assert!(!plan.all().any(|(_, s)| matches!(s, Site::Gantry { .. })));
    }

    /// A 3-lane carriageway along z at x = 92..=108, ground 0, and a gantry site over it.
    fn gantry_world(xzbbox: &XZBBox) -> (WorldEditor<'_>, Site) {
        let mut editor = test_editor(xzbbox);
        let mut carriageway = crate::floodfill_cache::CoordinateBitmap::new(xzbbox);
        for z in 0..128 {
            for x in 92..=108 {
                carriageway.set(x, z);
            }
        }
        editor.set_carriageway(Arc::new(carriageway));
        let panel = DecalKey::Guide(Box::new(
            GuidePanel::new(
                Layout::NorthAmerica,
                Tint::Green,
                Kind::Direction,
                Side::Right,
                None,
                Vec::new(),
                vec![Line {
                    text: "Tampa".into(),
                    tint: None,
                }],
            )
            .unwrap(),
        ));
        let site = Site::Gantry {
            spots: vec![Spot {
                x: 100,
                z: 64,
                dir: (0.0, -1.0),
                way: 10,
            }],
            half: 8,
            side: Side::Right,
            panel: panel.clone(),
            tab: None,
        };
        let mut ctx = SignageContext::with_keys(vec![panel]);
        ctx.guide.sites.insert(10, vec![site.clone()]);
        editor.set_map_decals(true);
        editor.set_signage(Arc::new(ctx));
        (editor, site)
    }

    fn motorway_way() -> ProcessedWay {
        ProcessedWay {
            id: 10,
            nodes: vec![node(1, 100, 127, &[]), node(3, 100, 0, &[])],
            tags: tag_map(&[("highway", "motorway")]),
        }
    }

    #[test]
    fn a_gantry_spans_the_carriageway_and_its_panel_faces_traffic() {
        let xzbbox = XZBBox::rect_from_xz_lengths(200.0, 128.0).unwrap();
        let (mut editor, _) = gantry_world(&xzbbox);
        let empty = crate::floodfill_cache::CoordinateBitmap::new_empty();
        place_for_way(
            &mut editor,
            &motorway_way(),
            &empty,
            &BridgeSurfaceMap::empty(),
        );
        let frames = editor.item_frames();
        assert!(!frames.is_empty());
        // Northbound traffic reads it from the south: frames on the south face, z = 65, and
        // CLEARANCE over the road, over the eastern (exit) half of the carriageway.
        for f in &frames {
            assert_eq!(f.z, 65, "{f:?}");
            assert!(f.y >= CLEARANCE, "{f:?}");
            assert!((92..=108).contains(&f.x), "{f:?}");
        }
        let mean_x = frames.iter().map(|f| f.x).sum::<i32>() as f64 / frames.len() as f64;
        assert!(mean_x > 100.0, "over the exit's side: {mean_x}");
        // Posts stand off the paving, one each side, behind the panel.
        let post_at = |x: i32| editor.get_block_absolute(x, 2, 63) == Some(POST);
        assert!((80..92).any(post_at) && (109..120).any(post_at));
        assert!(!(92..=108).any(post_at));
    }

    #[test]
    fn a_gantry_over_a_diagonal_road_runs_across_it() {
        // A carriageway 17 wide heading each way along both diagonals through (100, 100).
        for (dx, dz) in [(1, 1), (1, -1), (-1, 1), (-1, -1)] {
            let xzbbox = XZBBox::rect_from_xz_lengths(200.0, 200.0).unwrap();
            let (mut editor, site) = gantry_world(&xzbbox);
            let Site::Gantry { panel, half, .. } = site else {
                unreachable!()
            };
            let mut carriageway = crate::floodfill_cache::CoordinateBitmap::new(&xzbbox);
            // Blocks off the centreline, to traffic's right.
            let off = |x: i32, z: i32| {
                f64::from(-(x - 100) * dz + (z - 100) * dx) * std::f64::consts::FRAC_1_SQRT_2
            };
            for x in 0..200 {
                for z in 0..200 {
                    if off(x, z).abs() <= 8.5 {
                        carriageway.set(x, z);
                    }
                }
            }
            editor.set_carriageway(Arc::new(carriageway));
            let DecalKey::Guide(flat) = &panel else {
                unreachable!()
            };
            let d = std::f64::consts::FRAC_1_SQRT_2;
            let spot = Spot {
                x: 100,
                z: 100,
                dir: (f64::from(dx) * d, f64::from(dz) * d),
                way: 10,
            };
            let (_, folded) = across(vec![spot.clone()], false);
            let key = panel_key(flat, folded);
            let mut ctx = SignageContext::with_keys(vec![key.clone()]);
            ctx.guide.sites.insert(
                10,
                vec![Site::Gantry {
                    spots: vec![spot],
                    half,
                    side: Side::Right,
                    panel: key.clone(),
                    tab: None,
                }],
            );
            editor.set_signage(Arc::new(ctx));
            let empty = crate::floodfill_cache::CoordinateBitmap::new_empty();
            let bridges = BridgeSurfaceMap::empty();
            place_for_way(&mut editor, &motorway_way(), &empty, &bridges);

            let (cols, rows) = key.dims();
            let first = editor
                .signage()
                .unwrap()
                .registry
                .get(&key)
                .unwrap()
                .base_id;
            let frames = editor.item_frames();
            assert_eq!(frames.len() as u32, cols * rows, "heading {dx} {dz}");
            // Every tile stands further to traffic's right than the one before it, all on
            // one line across the road, and the panel is over the exit's side.
            let mut top: Vec<_> = frames
                .iter()
                .filter(|f| f.map_id < first + cols as i32)
                .collect();
            top.sort_by_key(|f| f.map_id);
            let along = |f: &crate::world_editor::PlacedFrame| (f.x - 100) * dx + (f.z - 100) * dz;
            assert!(top.iter().all(|f| along(f) == -1), "heading {dx} {dz}");
            assert!(top
                .windows(2)
                .all(|w| off(w[0].x, w[0].z) <= off(w[1].x, w[1].z)));
            assert!(off(top[0].x, top[0].z) < off(top[top.len() - 1].x, top[top.len() - 1].z));
            let mean = top.iter().map(|f| off(f.x, f.z)).sum::<f64>() / top.len() as f64;
            assert!(mean > 0.0, "over the exit's side: {mean}");
            // Posts off the paving on both sides, no wider apart than the road needs.
            let posts: Vec<f64> = (0..200)
                .flat_map(|x| (0..200).map(move |z| (x, z)))
                .filter(|&(x, z)| editor.get_block_absolute(x, 2, z) == Some(POST))
                .map(|(x, z)| off(x, z))
                .collect();
            assert_eq!(posts.len(), 2, "heading {dx} {dz}");
            assert!(
                posts.iter().all(|p| p.abs() > 8.5 && p.abs() < 12.0),
                "{posts:?}"
            );
        }
    }

    #[test]
    fn only_diagonal_roads_get_folded_panels() {
        let at = |deg: f64| (deg.to_radians().cos(), deg.to_radians().sin());
        for deg in [0.0, 20.0, 70.0, 90.0, 110.0, 180.0, 250.0, 340.0] {
            assert!(!is_diagonal(at(deg)), "{deg}");
        }
        for deg in [25.0, 45.0, 65.0, 135.0, 210.0, 315.0] {
            assert!(is_diagonal(at(deg)), "{deg}");
        }
    }

    #[test]
    fn a_gantry_on_a_viaduct_stands_on_the_deck_not_the_valley_floor() {
        let xzbbox = XZBBox::rect_from_xz_lengths(200.0, 128.0).unwrap();
        let (mut editor, _) = gantry_world(&xzbbox);
        let empty = crate::floodfill_cache::CoordinateBitmap::new_empty();
        // A deck at Y 20 over the carriageway only: nothing beside it to stand on.
        let mut bridges = BridgeSurfaceMap::empty();
        for z in 0..128 {
            for x in 92..=108 {
                bridges.insert_deck(x, z, 20);
            }
        }
        place_for_way(&mut editor, &motorway_way(), &empty, &bridges);
        assert!(
            editor.item_frames().is_empty(),
            "no posts down to the ground 20 below"
        );
        // With two blocks of deck past each kerb the posts stand on it.
        for z in 0..128 {
            for x in [89, 90, 91, 109, 110, 111] {
                bridges.insert_deck(x, z, 20);
            }
        }
        let (mut editor, _) = gantry_world(&xzbbox);
        place_for_way(&mut editor, &motorway_way(), &empty, &bridges);
        let frames = editor.item_frames();
        assert!(!frames.is_empty());
        assert!(frames.iter().all(|f| f.y >= 20 + CLEARANCE), "{frames:?}");
    }

    #[test]
    fn a_gantry_is_built_once_by_the_tile_that_owns_its_spot() {
        let xzbbox = XZBBox::rect_from_xz_lengths(200.0, 128.0).unwrap();
        let (mut editor, _) = gantry_world(&xzbbox);
        editor.set_strict_bounds(0, 0, 99, 127);
        let empty = crate::floodfill_cache::CoordinateBitmap::new_empty();
        place_for_way(
            &mut editor,
            &motorway_way(),
            &empty,
            &BridgeSurfaceMap::empty(),
        );
        assert!(
            editor.item_frames().is_empty(),
            "spot at x = 100 is the next tile's"
        );
    }
}
