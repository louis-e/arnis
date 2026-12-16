//! What the catalogue's list says of a model, what measuring it adds, and the two together.

use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// Licence links a model may carry to be used: CC0 1.0 and CC BY 4.0.
const LICENSES: [&str; 2] = [
    "https://creativecommons.org/publicdomain/zero/1.0/",
    "https://creativecommons.org/licenses/by/4.0/",
];
/// Largest model file taken.
pub const MAX_BYTES: u64 = 32 * 1024 * 1024;
/// What a list entry may claim: elements replaced, outline rings and corners, a corner's reach past the bounds and a model's length in metres.
const MAX_REPLACED: usize = 64;
const MAX_RINGS: usize = 32;
const MAX_CORNERS: usize = 2_000;
const OUTLINE_REACH: f64 = 16.0;
const MAX_SPAN: f64 = 1_024.0;
const FILES: &str = "https://immersivemap.dev/api/models/files/";
const PAGES: &str = "https://immersivemap.dev/models/";

/// What a model stands for; only an ordinary building must keep its windows.
#[derive(Debug, Clone, Copy, Default, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    #[default]
    Building,
    Monument,
    Worship,
    Tower,
}

/// One model as the catalogue's list describes it.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
pub struct Record {
    pub id: String,
    pub title: String,
    pub lat: f64,
    pub lon: f64,
    /// OSM elements the model stands in for, as `[kind, id]`.
    pub replaced: Vec<(String, u64)>,
    pub license: String,
    pub license_url: String,
    pub credit: String,
    pub page: String,
    /// The file's permanent address; a changed model gets another.
    pub url: String,
    pub sha256: String,
    pub bytes: u64,
    #[serde(default)]
    pub updated: String,
}

impl Record {
    /// A model of the API's list (`/api/models`), in its full detail.
    pub fn from_api(m: &serde_json::Value) -> Option<Record> {
        let text = |v: &serde_json::Value| v.as_str().map(str::to_string);
        let file = &m["files"]["high"];
        // As the built-in list keeps places, so that one model has one place and one key.
        let place = |v: &serde_json::Value| Some((v.as_f64()? * 1e8).round() / 1e8);
        let replaced = m["osm"]
            .as_array()?
            .iter()
            .map(|e| Some((text(&e["type"])?, e["id"].as_u64()?)))
            .collect::<Option<_>>()?;
        Some(Record {
            id: text(&m["id"])?,
            title: text(&m["nameEn"]).or_else(|| text(&m["name"]))?,
            lat: place(&m["lat"])?,
            lon: place(&m["lon"])?,
            replaced,
            license: text(&m["license"])?,
            license_url: text(&m["licenseUrl"])?,
            credit: text(&m["credit"])?,
            page: text(&m["page"])?,
            url: text(&file["url"]).unwrap_or_default(),
            sha256: text(&file["sha256"]).unwrap_or_default(),
            bytes: file["bytes"].as_u64().unwrap_or(0),
            updated: text(&m["updated"]).unwrap_or_default(),
        })
    }

    /// Why the model may not be used whatever its file holds, if it may not: its licence first.
    pub fn fault(&self) -> Option<&'static str> {
        let hex = |b: u8| b.is_ascii_digit() || (b'a'..=b'f').contains(&b);
        if !LICENSES.contains(&self.license_url.as_str()) {
            Some("its licence is neither CC0 1.0 nor CC BY 4.0")
        } else if self.sha256.len() != 64 || !self.sha256.bytes().all(hex) {
            Some("its checksum is malformed")
        } else if self.bytes == 0 {
            Some("it has no size")
        } else if self.bytes > MAX_BYTES {
            Some("its file is too large")
        } else if self.url != format!("{FILES}{}.glb", self.sha256)
            || !self.page.starts_with(PAGES)
            || !super::client::on_catalogue_host(&self.url)
        {
            Some("its file is not at the catalogue's address")
        } else if !(self.lat.abs() <= 90.0 && self.lon.abs() <= 180.0) {
            Some("it has no place")
        } else if self.replaced.iter().any(|(k, _)| static_kind(k).is_none()) {
            Some("it lists an element of no known kind")
        } else if self.replaced.len() > MAX_REPLACED {
            Some("it lists more elements than a building has")
        } else {
            None
        }
    }

    /// What a verdict was reached on: the file, the elements in any order, the place to 0.1 m.
    pub fn verdict_key(&self) -> String {
        use sha2::{Digest, Sha256};
        let mut listed: Vec<String> = self
            .replaced
            .iter()
            .map(|(k, i)| format!("{k}/{i}"))
            .collect();
        listed.sort();
        listed.push(format!("{:.6},{:.6}", self.lat, self.lon));
        let sum = Sha256::digest(listed.join(",").as_bytes());
        let short: String = sum.iter().take(8).map(|b| format!("{b:02x}")).collect();
        format!("{}.{short}", self.sha256)
    }
}

/// What measuring a model against the buildings it replaces adds to its record.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
pub struct Facts {
    /// Metres from the anchor: min east, min north, min up, max east, max north, max up.
    pub bounds: [f64; 6],
    /// Outer rings of the replaced outlines, metres east and north of the anchor.
    #[serde(default)]
    pub outline: Vec<Vec<[f64; 2]>>,
    #[serde(default)]
    pub kind: Kind,
}

impl Facts {
    /// Why the measures cannot be a model's, if they cannot: a list is not believed unread.
    pub fn fault(&self) -> Option<&'static str> {
        let b = &self.bounds;
        let spans = [b[3] - b[0], b[4] - b[1], b[5] - b[2].min(0.0), b[5] - b[2]];
        let corners = || self.outline.iter().flatten();
        let reach = OUTLINE_REACH;
        let near = |p: &[f64; 2]| {
            (b[0] - reach..=b[3] + reach).contains(&p[0])
                && (b[1] - reach..=b[4] + reach).contains(&p[1])
        };
        // Written so that a number that is none fails too.
        if !spans.iter().all(|s| (0.0..=MAX_SPAN).contains(s)) {
            Some("its bounds are not a model's")
        } else if self.outline.len() > MAX_RINGS || corners().count() > MAX_CORNERS {
            Some("its outline has too many corners")
        } else if !corners().all(near) {
            Some("its outline lies outside the model")
        } else {
            None
        }
    }
}

/// A model that passed every rule: its record and its measures.
#[derive(Debug, Clone, Deserialize)]
pub struct Entry {
    pub id: String,
    pub title: String,
    pub lat: f64,
    pub lon: f64,
    pub replaced: Vec<(String, u64)>,
    pub bounds: [f64; 6],
    #[serde(default)]
    pub outline: Vec<Vec<[f64; 2]>>,
    pub license_url: String,
    pub credit: String,
    pub page: String,
    pub url: String,
    /// Of the file the model was judged on; any other is not used.
    pub sha256: String,
    pub bytes: u64,
    #[serde(default)]
    pub kind: Kind,
}

impl Entry {
    pub fn new(r: &Record, f: &Facts) -> Entry {
        Entry {
            id: r.id.clone(),
            title: r.title.clone(),
            lat: r.lat,
            lon: r.lon,
            replaced: r.replaced.clone(),
            bounds: f.bounds,
            outline: f.outline.clone(),
            license_url: r.license_url.clone(),
            credit: r.credit.clone(),
            page: r.page.clone(),
            url: r.url.clone(),
            sha256: r.sha256.clone(),
            bytes: r.bytes,
            kind: f.kind,
        }
    }

    /// Whether the licence asks for the credit to be named.
    pub fn asks_credit(&self) -> bool {
        self.license_url != LICENSES[0]
    }
}

/// Text from the list as a run prints it: on one line, without control characters or marks
/// that turn the text round, cut short.
pub(in crate::models_3d) fn shown(text: &str) -> String {
    shown_to(text, 120)
}

/// A credit as a run prints it: clean as `shown`, and whole unless it is no credit's length.
pub(in crate::models_3d) fn shown_credit(text: &str) -> String {
    shown_to(text, 300)
}

fn shown_to(text: &str, most: usize) -> String {
    let turns = |c: &char| matches!(c, '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}');
    let spaced = text.chars().map(|c| if c == '\n' { ' ' } else { c });
    let mut clean = spaced.filter(|c| !c.is_control() && !turns(c));
    let mut out: String = clean.by_ref().take(most).collect();
    if clean.next().is_some() {
        out.push('…');
    }
    out
}

/// The licence's name as Arnis knows it, whatever the list calls it.
pub(super) fn license_name(url: &str) -> &'static str {
    match LICENSES.iter().position(|l| *l == url) {
        Some(0) => "CC0 1.0",
        Some(_) => "CC BY 4.0",
        None => "unknown licence",
    }
}

/// The `ProcessedElement::kind` spelling of a listed kind.
pub(in crate::models_3d) fn static_kind(kind: &str) -> Option<&'static str> {
    match kind {
        "node" => Some("node"),
        "way" => Some("way"),
        "relation" => Some("relation"),
        _ => None,
    }
}

/// The models of one run that passed, by the OSM elements they replace.
#[derive(Default)]
pub struct Index {
    pub models: Vec<Entry>,
    by_element: HashMap<(&'static str, u64), Vec<usize>>,
}

impl Index {
    pub fn of(models: Vec<Entry>) -> Index {
        let mut by_element: HashMap<(&'static str, u64), Vec<usize>> = HashMap::new();
        for (i, e) in models.iter().enumerate() {
            for (kind, id) in &e.replaced {
                if let Some(kind) = static_kind(kind) {
                    by_element.entry((kind, *id)).or_default().push(i);
                }
            }
        }
        Index { models, by_element }
    }

    /// The fixtures of the tests: `{"models": [entry, ...]}`.
    #[cfg(test)]
    pub fn parse(raw: &str) -> Result<Index, String> {
        let mut list: serde_json::Value = serde_json::from_str(raw).map_err(|e| e.to_string())?;
        let models = serde_json::from_value(list["models"].take()).map_err(|e| e.to_string())?;
        Ok(Index::of(models))
    }

    /// Models that replace this element.
    pub fn models_for(&self, kind: &str, id: u64) -> &[usize] {
        static_kind(kind)
            .and_then(|k| self.by_element.get(&(k, id)))
            .map_or(&[], Vec::as_slice)
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    pub const SUM: &str = "00000000000000000000000000000000000000000000000000000000000000aa";

    /// A record that holds, with `extra` fields.
    pub fn one(extra: &str) -> String {
        format!(
            r#"{{"id": "15/1/2/a", "title": "A", "lat": 1.0, "lon": 2.0,
            "license": "CC0 1.0", "license_url": "https://creativecommons.org/publicdomain/zero/1.0/",
            "credit": "c", "page": "https://immersivemap.dev/models/1/2/a/",
            "url": "https://immersivemap.dev/api/models/files/{SUM}.glb",
            "sha256": "{SUM}", "bytes": 12{extra}}}"#
        )
    }

    pub fn way(id: u64) -> String {
        format!(r#", "replaced": [["way", {id}]]"#)
    }

    fn record(raw: &str) -> Result<Record, String> {
        serde_json::from_str::<Record>(raw).map_err(|e| e.to_string())
    }

    #[test]
    fn models_are_found_by_the_elements_they_replace() {
        let entry = |extra: &str| one(&format!(r#", "bounds": [0, 0, 0, 1, 1, 1]{extra}"#));
        let idx = Index::parse(&format!(
            r#"{{"models": [{}, {}]}}"#,
            entry(r#", "replaced": [["way", 7], ["relation", 7]]"#),
            entry(&way(7))
        ))
        .unwrap();
        assert_eq!(idx.models_for("way", 7), &[0, 1]);
        assert_eq!(idx.models_for("relation", 7), &[0]);
        assert!(idx.models_for("node", 7).is_empty());
        assert!(idx.models_for("way", 8).is_empty());
    }

    #[test]
    fn a_record_that_does_not_hold_names_its_fault() {
        let sum = format!(r#""sha256": "{SUM}""#);
        let good = record(&one(&way(1))).unwrap();
        assert_eq!(good.fault(), None);
        for (raw, why) in [
            (
                one(&way(2)).replace(r#", "bytes": 12"#, r#", "bytes": 0"#),
                "size",
            ),
            (one(&way(3)).replace(&sum, r#""sha256": "abc""#), "checksum"),
            (
                one(&way(4)).replace(&sum, &sum.to_uppercase().replace("SHA256", "sha256")),
                "checksum",
            ),
            (
                one(&way(5)).replace(
                    "https://immersivemap.dev/api",
                    "http://immersivemap.dev/api",
                ),
                "address",
            ),
            (
                one(&way(6)).replace("https://immersivemap.dev/api", "https://example.org/api"),
                "address",
            ),
            (
                one(&way(7)).replace("/api/models/files/", "/api/other/"),
                "address",
            ),
            (
                one(&way(8)).replace("https://immersivemap.dev/models/", "https://example.org/"),
                "address",
            ),
            (
                one(&way(9)).replace(r#""bytes": 12"#, r#""bytes": 33554433"#),
                "large",
            ),
            (
                one(&way(10)).replace(r#""lat": 1.0"#, r#""lat": 91.0"#),
                "place",
            ),
        ] {
            let fault = record(&raw).unwrap().fault().unwrap_or("none");
            assert!(fault.contains(why), "{raw}: {fault}");
        }
        assert!(record(&one(&way(7)).replace(r#""lat": 1.0"#, r#""lat": "north""#)).is_err());
        assert!(record(r#"{"id": "15/1/2/odd"}"#).is_err());
    }

    #[test]
    fn only_cc0_and_cc_by_models_are_kept() {
        let under = |name: &str, link: &str| {
            record(
                &one(&way(1))
                    .replace("CC0 1.0", name)
                    .replace("https://creativecommons.org/publicdomain/zero/1.0/", link),
            )
            .unwrap()
        };
        let by = "https://creativecommons.org/licenses/by/4.0/";
        let cc0 = "https://creativecommons.org/publicdomain/zero/1.0/";
        for (name, link, ok) in [
            (
                "CC BY-SA 4.0",
                "https://creativecommons.org/licenses/by-sa/4.0/",
                false,
            ),
            ("CC BY 4.0", by, true),
            ("CC0 1.0", cc0, true),
            (
                "CC BY-NC 4.0",
                "https://creativecommons.org/licenses/by-nc/4.0/",
                false,
            ),
            ("CC0 1.0", "", false),
            (
                "CC BY 4.0",
                "https://creativecommons.org/licenses/by/3.0/",
                false,
            ),
        ] {
            let fault = under(name, link).fault();
            assert_eq!(fault.is_none(), ok, "{name} {link}");
            assert!(fault.is_none_or(|f| f.contains("licence")), "{name}");
        }
        let facts = Facts {
            bounds: [0.0; 6],
            outline: vec![],
            kind: Kind::Building,
        };
        assert!(Entry::new(&under("CC BY 4.0", by), &facts).asks_credit());
        assert!(!Entry::new(&under("CC0 1.0", cc0), &facts).asks_credit());
    }

    #[test]
    fn a_record_is_read_from_the_apis_own_fields() {
        let api = serde_json::json!({
            "id": "15/1/2/a", "name": "А", "nameEn": "A", "lat": 1.5, "lon": 2.5,
            "osm": [{"type": "way", "id": 7}, {"type": "relation", "id": 8}],
            "updated": "2026-11-26T09:15:40.563Z", "license": "CC0 1.0",
            "licenseUrl": "https://creativecommons.org/publicdomain/zero/1.0/",
            "credit": "ImmersiveMap contributors", "photos": [{"author": "x"}],
            "page": "https://immersivemap.dev/models/1/2/a/",
            "files": {"high": {"url": format!("https://immersivemap.dev/api/models/files/{SUM}.glb"),
                "sha256": SUM, "bytes": 12}, "low": {"url": "u", "sha256": "s", "bytes": 1}}
        });
        let r = Record::from_api(&api).unwrap();
        assert_eq!(r.fault(), None);
        assert_eq!((r.title.as_str(), r.bytes, r.replaced.len()), ("A", 12, 2));
        assert_eq!(r.replaced[1], ("relation".to_string(), 8));
        // Its own language's name when it has no English one; no file is a fault, not an error.
        let mut plain = api.clone();
        plain["nameEn"] = serde_json::Value::Null;
        plain["files"] = serde_json::json!({});
        let r = Record::from_api(&plain).unwrap();
        assert_eq!(r.title, "А");
        assert!(r.fault().is_some());
        let mut odd = api;
        odd["osm"] = serde_json::json!([{"type": "way"}]);
        assert!(Record::from_api(&odd).is_none());
    }

    #[test]
    fn text_from_the_list_is_printed_on_one_line_and_cut_short() {
        assert_eq!(shown("Храм\n\u{1b}[2J Климента\r"), "Храм [2J Климента");
        // Marks that turn the text round would let a name rewrite the line it is printed on.
        assert_eq!(
            shown("a\u{202e}b\u{2066}c\u{200f}d\u{2069}e\u{202c}"),
            "abcde"
        );
        let long = shown(&"x".repeat(500));
        assert_eq!(long.chars().count(), 121);
        // A credit is not cut at a title's length.
        let credit = format!("{}\n{}", "x".repeat(150), "y".repeat(100));
        assert_eq!(shown_credit(&credit), credit.replace('\n', " "));
        assert_eq!(shown_credit(&"x".repeat(500)).chars().count(), 301);
        assert_eq!(license_name(LICENSES[0]), "CC0 1.0");
        assert_eq!(license_name(LICENSES[1]), "CC BY 4.0");
    }

    #[test]
    fn measures_that_cannot_be_a_models_are_a_fault() {
        let facts = |bounds: [f64; 6], outline: Vec<Vec<[f64; 2]>>| Facts {
            bounds,
            outline,
            kind: Kind::Building,
        };
        let model = [-10.0, -10.0, 0.0, 10.0, 10.0, 30.0];
        let square = |r: f64| vec![[-r, -r], [r, -r], [r, r], [-r, r], [-r, -r]];
        assert_eq!(facts(model, vec![square(10.0), square(26.0)]).fault(), None);
        assert_eq!(facts(model, vec![]).fault(), None, "a statue on a node");
        // A ring that takes in the town round the model would hide the town.
        let town = facts(model, vec![square(26.5)]).fault().unwrap();
        assert!(town.contains("outside the model"), "{town}");
        let far = facts(model, vec![vec![[0.0, 0.0], [f64::NAN, 0.0], [1.0, 1.0]]]);
        assert!(far.fault().is_some());
        let many = facts(model, vec![square(1.0); MAX_RINGS + 1])
            .fault()
            .unwrap();
        assert!(many.contains("too many corners"), "{many}");
        let long = vec![vec![[0.0, 0.0]; MAX_CORNERS + 1]];
        assert!(facts(model, long).fault().is_some());
        for bounds in [
            [-600.0, 0.0, 0.0, 600.0, 10.0, 10.0],
            [0.0, 0.0, 0.0, 10.0, 10.0, 1025.0],
            [0.0, 0.0, -1000.0, 10.0, 10.0, 100.0],
            [10.0, 0.0, 0.0, 0.0, 10.0, 10.0],
            [0.0, 0.0, 0.0, f64::INFINITY, 10.0, 10.0],
            [0.0, f64::NAN, 0.0, 10.0, 10.0, 10.0],
        ] {
            let why = facts(bounds, vec![]).fault();
            assert_eq!(why, Some("its bounds are not a model's"), "{bounds:?}");
        }
        // A record may list a building's parts, not a town's buildings.
        let listing = |n: u64| {
            let ways: Vec<String> = (1..=n).map(|i| format!(r#"["way", {i}]"#)).collect();
            record(&one(&format!(r#", "replaced": [{}]"#, ways.join(",")))).unwrap()
        };
        assert_eq!(listing(MAX_REPLACED as u64).fault(), None);
        let town = listing(MAX_REPLACED as u64 + 1).fault().unwrap();
        assert!(town.contains("more elements"), "{town}");
    }

    #[test]
    fn a_verdict_is_keyed_by_the_file_the_elements_and_the_place() {
        let a = record(&one(&way(1))).unwrap();
        let b = record(&one(&way(2))).unwrap();
        let key = a.verdict_key();
        assert!(key.starts_with(SUM) && key.len() == SUM.len() + 17, "{key}");
        assert_ne!(key, b.verdict_key());
        assert_eq!(key, record(&one(&way(1))).unwrap().verdict_key());
        // The bake script writes the same key for this record.
        assert!(key.ends_with(".8563e86118604a0b"), "{key}");
        // Moved by a metre it is another question; by a centimetre, or listed in another order, not.
        let at = |lat: f64, replaced: &[(&str, u64)]| Record {
            lat,
            replaced: replaced.iter().map(|(k, i)| (k.to_string(), *i)).collect(),
            ..a.clone()
        };
        assert_ne!(at(1.00001, &[("way", 1)]).verdict_key(), key);
        assert_eq!(at(1.0000001, &[("way", 1)]).verdict_key(), key);
        let two = [("way", 7), ("relation", 3)];
        assert_eq!(
            at(1.0, &two).verdict_key(),
            at(1.0, &[two[1], two[0]]).verdict_key()
        );
        let odd = at(1.0, &[("area", 1)]);
        assert!(odd.fault().is_some_and(|f| f.contains("kind")));
    }
}
