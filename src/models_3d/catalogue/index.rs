//! The baked catalogue index: models by the OSM elements they replace.

use once_cell::sync::Lazy;
use serde::Deserialize;
use std::collections::HashMap;

const RAW: &str = include_str!("../../../assets/model_catalogue.json");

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
    pub glb: String,
    /// Of the file the index was baked from; any other is not used.
    pub sha256: String,
    #[serde(default)]
    pub kind: Kind,
}

#[derive(Deserialize)]
struct RawIndex {
    archive_stamp: String,
    models: Vec<Entry>,
}

pub struct Index {
    /// Bake the models were read from; part of every cache key.
    pub stamp: String,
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
    pub fn parse(raw: &str) -> Result<Index, serde_json::Error> {
        let raw: RawIndex = serde_json::from_str(raw)?;
        let mut by_element: HashMap<(&'static str, u64), Vec<usize>> = HashMap::new();
        for (i, e) in raw.models.iter().enumerate() {
            for (kind, id) in &e.replaced {
                if let Some(kind) = static_kind(kind) {
                    by_element.entry((kind, *id)).or_default().push(i);
                }
            }
        }
        Ok(Index {
            stamp: raw.archive_stamp,
            models: raw.models,
            by_element,
        })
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

    #[test]
    fn bundled_index_loads_and_every_entry_is_complete() {
        assert!(!INDEX.stamp.is_empty());
        assert!(!INDEX.models.is_empty());
        for e in &INDEX.models {
            assert!(e.glb.starts_with("https://"), "{}", e.id);
            assert!(e.page.starts_with("https://"), "{}", e.id);
            assert!(
                matches!(e.license.as_str(), "CC0" | "CC BY 4.0"),
                "{}",
                e.id
            );
            assert!(!e.replaced.is_empty(), "{}", e.id);
            assert!(
                e.sha256.len() == 64 && e.sha256.bytes().all(|b| b.is_ascii_hexdigit()),
                "{}",
                e.id
            );
        }
    }

    #[test]
    fn models_are_found_by_the_elements_they_replace() {
        let idx = Index::parse(
            r#"{"archive_stamp": "s", "models": [
            {"id": "a", "title": "A", "lat": 1.0, "lon": 2.0, "replaced": [["way", 7], ["relation", 7]],
             "bounds": [0, 0, 0, 1, 1, 1], "license": "CC0", "license_url": "u", "credit": "c",
             "page": "p", "glb": "g", "sha256": "h"},
            {"id": "b", "title": "B", "lat": 1.0, "lon": 2.0, "replaced": [["way", 7]],
             "bounds": [0, 0, 0, 1, 1, 1], "license": "CC0", "license_url": "u", "credit": "c",
             "page": "p", "glb": "g", "sha256": "h"}]}"#,
        )
        .unwrap();
        assert_eq!(idx.models_for("way", 7), &[0, 1]);
        assert_eq!(idx.models_for("relation", 7), &[0]);
        assert!(idx.models_for("node", 7).is_empty());
        assert!(idx.models_for("way", 8).is_empty());
    }
}
