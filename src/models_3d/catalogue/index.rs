//! The baked catalogue index: models by the OSM elements they replace.

use once_cell::sync::Lazy;
use serde::de::Error as _;
use serde::Deserialize;
use std::collections::HashMap;

const RAW: &str = include_str!("../../../assets/model_catalogue.json");
/// The index format this build reads.
const VERSION: u32 = 2;
/// Licence links a model may carry to be used: CC0 1.0 and CC BY 4.0.
const LICENSES: [&str; 2] = [
    "https://creativecommons.org/publicdomain/zero/1.0/",
    "https://creativecommons.org/licenses/by/4.0/",
];

/// What a model stands for; only an ordinary building must keep its windows.
#[derive(Debug, Clone, Copy, Default, PartialEq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    #[default]
    Building,
    Monument,
    Worship,
    Tower,
}

/// One model as the catalogue's list describes it, with what the bake measured.
#[derive(Debug, Clone, Deserialize)]
pub struct Entry {
    pub id: String,
    pub title: String,
    pub lat: f64,
    pub lon: f64,
    /// OSM elements the model stands in for, as `[kind, id]`.
    pub replaced: Vec<(String, u64)>,
    /// Metres from the anchor: min east, min north, min up, max east, max north, max up.
    pub bounds: [f64; 6],
    /// Outer rings of the replaced outlines, metres east and north of the anchor.
    #[serde(default)]
    pub outline: Vec<Vec<[f64; 2]>>,
    pub license: String,
    pub license_url: String,
    pub credit: String,
    pub page: String,
    /// The file's permanent address; a changed model gets another.
    pub url: String,
    /// Of the file the index was baked from; any other is not used.
    pub sha256: String,
    pub bytes: u64,
    #[serde(default)]
    pub kind: Kind,
}

impl Entry {
    /// Whether the licence asks for the credit to be named.
    pub fn asks_credit(&self) -> bool {
        self.license_url != LICENSES[0]
    }
}

#[derive(Deserialize)]
struct RawIndex {
    version: u32,
    models: Vec<Entry>,
}

pub struct Index {
    pub models: Vec<Entry>,
    by_element: HashMap<(&'static str, u64), Vec<usize>>,
}

/// The `ProcessedElement::kind` spelling of an index kind.
fn static_kind(kind: &str) -> Option<&'static str> {
    match kind {
        "node" => Some("node"),
        "way" => Some("way"),
        "relation" => Some("relation"),
        _ => None,
    }
}

impl Index {
    /// Models under another licence than the two are left out, whatever the bake let through.
    pub fn parse(raw: &str) -> Result<Index, serde_json::Error> {
        let raw: RawIndex = serde_json::from_str(raw)?;
        if raw.version != VERSION {
            return Err(serde_json::Error::custom(format!(
                "index version {}, not {VERSION}",
                raw.version
            )));
        }
        let models: Vec<Entry> = raw
            .models
            .into_iter()
            .filter(|e| LICENSES.contains(&e.license_url.as_str()))
            .collect();
        let mut by_element: HashMap<(&'static str, u64), Vec<usize>> = HashMap::new();
        for (i, e) in models.iter().enumerate() {
            for (kind, id) in &e.replaced {
                if let Some(kind) = static_kind(kind) {
                    by_element.entry((kind, *id)).or_default().push(i);
                }
            }
        }
        Ok(Index { models, by_element })
    }

    /// Models that replace this element.
    pub fn models_for(&self, kind: &str, id: u64) -> &[usize] {
        static_kind(kind)
            .and_then(|k| self.by_element.get(&(k, id)))
            .map_or(&[], Vec::as_slice)
    }
}

pub static INDEX: Lazy<Index> =
    Lazy::new(|| Index::parse(RAW).expect("model_catalogue.json malformed"));

#[cfg(test)]
mod tests {
    use super::*;

    fn one(extra: &str) -> String {
        format!(
            r#"{{"id": "15/1/2/a", "title": "A", "lat": 1.0, "lon": 2.0, "bounds": [0, 0, 0, 1, 1, 1],
            "license": "CC0 1.0", "license_url": "https://creativecommons.org/publicdomain/zero/1.0/",
            "credit": "c", "page": "p", "url": "u", "sha256": "h", "bytes": 12{extra}}}"#
        )
    }

    fn index_of(models: &[String]) -> String {
        format!(r#"{{"version": 2, "models": [{}]}}"#, models.join(","))
    }

    #[test]
    fn bundled_index_loads_and_every_entry_is_complete() {
        let raw: serde_json::Value = serde_json::from_str(RAW).unwrap();
        assert!(raw["as_of"].as_str().is_some_and(|s| !s.is_empty()));
        assert_eq!(
            raw["models"].as_array().unwrap().len(),
            INDEX.models.len(),
            "no entry is under another licence"
        );
        assert!(!INDEX.models.is_empty());
        for e in &INDEX.models {
            assert_eq!(
                e.url,
                format!("https://immersivemap.dev/api/models/files/{}.glb", e.sha256),
                "{}",
                e.id
            );
            assert!(
                e.page.starts_with("https://immersivemap.dev/models/"),
                "{}",
                e.id
            );
            assert!(!e.replaced.is_empty() && !e.credit.is_empty(), "{}", e.id);
            assert!(e.bytes > 0, "{}", e.id);
            assert!(
                e.sha256.len() == 64 && e.sha256.bytes().all(|b| b.is_ascii_hexdigit()),
                "{}",
                e.id
            );
        }
    }

    #[test]
    fn the_credits_page_names_every_licence_and_credit_of_the_index() {
        let page = include_str!("../../gui/js/license.js");
        let start = page.find("ImmersiveMap Building Models").unwrap();
        let entry = &page[start..start + page[start..].find("</div>").unwrap()];
        for e in &INDEX.models {
            assert!(entry.contains(&e.license_url), "{}", e.license_url);
            assert!(entry.contains(&e.license), "{}", e.license);
            assert!(entry.contains(&e.credit), "{}", e.credit);
        }
    }

    #[test]
    fn models_are_found_by_the_elements_they_replace() {
        let idx = Index::parse(&index_of(&[
            one(r#", "replaced": [["way", 7], ["relation", 7]]"#),
            one(r#", "replaced": [["way", 7]]"#),
        ]))
        .unwrap();
        assert_eq!(idx.models_for("way", 7), &[0, 1]);
        assert_eq!(idx.models_for("relation", 7), &[0]);
        assert!(idx.models_for("node", 7).is_empty());
        assert!(idx.models_for("way", 8).is_empty());
    }

    #[test]
    fn the_new_format_reads_with_fields_it_does_not_know() {
        let raw = format!(
            r#"{{"version": 2, "source": "s", "as_of": "2026-12-15T08:39:22.085Z", "later": [1],
            "models": [{}]}}"#,
            one(
                r#", "replaced": [["way", 7]], "kind": "worship", "outline": [[[0, 0], [1, 0], [1, 1]]],
                "updated": "2026-11-26T09:15:40.563Z", "photos": [], "levels": {"low": 1}"#
            )
        );
        let idx = Index::parse(&raw).unwrap();
        let e = &idx.models[0];
        assert_eq!(
            (e.id.as_str(), e.bytes, e.kind),
            ("15/1/2/a", 12, Kind::Worship)
        );
        assert_eq!((e.url.as_str(), e.sha256.as_str()), ("u", "h"));
        assert_eq!(e.outline[0].len(), 3);
        assert!(!e.asks_credit());
    }

    #[test]
    fn another_version_or_a_missing_checksum_is_refused() {
        let v1 =
            index_of(&[one(r#", "replaced": []"#)]).replace(r#""version": 2"#, r#""version": 1"#);
        assert!(Index::parse(&v1).is_err());
        let no_size = index_of(&[one(r#", "replaced": []"#).replace(r#", "bytes": 12"#, "")]);
        assert!(Index::parse(&no_size).is_err());
        let no_sum = index_of(&[one(r#", "replaced": []"#).replace(r#""sha256": "h", "#, "")]);
        assert!(Index::parse(&no_sum).is_err());
    }

    #[test]
    fn only_cc0_and_cc_by_models_are_kept() {
        let under = |name: &str, link: &str, id: u64| {
            one(&format!(r#", "replaced": [["way", {id}]]"#))
                .replace("CC0 1.0", name)
                .replace("https://creativecommons.org/publicdomain/zero/1.0/", link)
        };
        let idx = Index::parse(&index_of(&[
            under(
                "CC BY-SA 4.0",
                "https://creativecommons.org/licenses/by-sa/4.0/",
                1,
            ),
            under(
                "CC BY 4.0",
                "https://creativecommons.org/licenses/by/4.0/",
                2,
            ),
            under(
                "CC0 1.0",
                "https://creativecommons.org/publicdomain/zero/1.0/",
                3,
            ),
            under(
                "CC BY-NC 4.0",
                "https://creativecommons.org/licenses/by-nc/4.0/",
                4,
            ),
            under("CC0 1.0", "", 5),
        ]))
        .unwrap();
        assert_eq!(idx.models.len(), 2);
        assert!(idx.models_for("way", 1).is_empty());
        assert!(idx.models_for("way", 4).is_empty());
        assert!(idx.models_for("way", 5).is_empty());
        assert!(idx.models[idx.models_for("way", 2)[0]].asks_credit());
        assert!(!idx.models[idx.models_for("way", 3)[0]].asks_credit());
    }
}
