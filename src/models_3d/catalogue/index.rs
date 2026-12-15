//! The baked catalogue index: models by the OSM elements they replace.

use once_cell::sync::Lazy;
use serde::Deserialize;
use std::collections::HashMap;

const RAW: &str = include_str!("../../../assets/model_catalogue.json");
/// The index format this build reads.
const VERSION: u64 = 2;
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

    /// Why the entry may not be used, if it may not.
    fn fault(&self) -> Option<&'static str> {
        let hex = |b: u8| b.is_ascii_digit() || (b'a'..=b'f').contains(&b);
        if !LICENSES.contains(&self.license_url.as_str()) {
            Some("its licence is neither CC0 1.0 nor CC BY 4.0")
        } else if !super::client::on_catalogue_host(&self.url) {
            Some("its file is not at the catalogue's address")
        } else if self.sha256.len() != 64 || !self.sha256.bytes().all(hex) {
            Some("its checksum is malformed")
        } else if self.bytes == 0 {
            Some("it has no size")
        } else {
            None
        }
    }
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
    /// Reads a list in whatever state it is, baked in or fetched: an entry that does not hold
    /// is left out and noted, a list of another version or none at all reads as empty.
    pub fn read(raw: &str) -> (Index, Vec<String>) {
        let (mut models, mut notes) = (Vec::new(), Vec::new());
        match serde_json::from_str::<serde_json::Value>(raw) {
            Err(e) => notes.push(format!("it is not a list ({e})")),
            Ok(list) if list["version"].as_u64() != Some(VERSION) => notes.push(format!(
                "it is version {}, and this build reads {VERSION}",
                list["version"]
            )),
            Ok(mut list) => {
                let items = list["models"].as_array_mut().map(std::mem::take);
                for item in items.unwrap_or_default() {
                    let id = item["id"].as_str().unwrap_or("an entry").to_string();
                    let entry = serde_json::from_value::<Entry>(item)
                        .map_err(|e| e.to_string())
                        .and_then(|e| e.fault().map_or(Ok(e), |f| Err(f.to_string())));
                    match entry {
                        Ok(e) => models.push(e),
                        Err(why) => notes.push(format!("{id}: {why}")),
                    }
                }
            }
        }
        let mut by_element: HashMap<(&'static str, u64), Vec<usize>> = HashMap::new();
        for (i, e) in models.iter().enumerate() {
            for (kind, id) in &e.replaced {
                if let Some(kind) = static_kind(kind) {
                    by_element.entry((kind, *id)).or_default().push(i);
                }
            }
        }
        (Index { models, by_element }, notes)
    }

    /// A list that must be whole: the fixtures of the tests.
    #[cfg(test)]
    pub fn parse(raw: &str) -> Result<Index, String> {
        let (index, notes) = Index::read(raw);
        notes.first().map_or(Ok(index), |n| Err(n.clone()))
    }

    /// Models that replace this element.
    pub fn models_for(&self, kind: &str, id: u64) -> &[usize] {
        static_kind(kind)
            .and_then(|k| self.by_element.get(&(k, id)))
            .map_or(&[], Vec::as_slice)
    }
}

/// The one line a run says about what `read` left out, if anything.
fn said(index: &Index, notes: &[String]) -> Option<String> {
    let first = notes.first()?;
    Some(if index.models.is_empty() {
        format!("Catalogue index not used: {first}")
    } else {
        let n = notes.len();
        format!("Catalogue index: {n} left out, the first {first}")
    })
}

pub static INDEX: Lazy<Index> = Lazy::new(|| {
    let (index, notes) = Index::read(RAW);
    if let Some(line) = said(&index, &notes) {
        println!("    {line}");
    }
    index
});

#[cfg(test)]
mod tests {
    use super::*;

    const SUM: &str = "00000000000000000000000000000000000000000000000000000000000000aa";

    fn one(extra: &str) -> String {
        format!(
            r#"{{"id": "15/1/2/a", "title": "A", "lat": 1.0, "lon": 2.0, "bounds": [0, 0, 0, 1, 1, 1],
            "license": "CC0 1.0", "license_url": "https://creativecommons.org/publicdomain/zero/1.0/",
            "credit": "c", "page": "p", "url": "https://immersivemap.dev/api/models/files/{SUM}.glb",
            "sha256": "{SUM}", "bytes": 12{extra}}}"#
        )
    }

    fn index_of(models: &[String]) -> String {
        format!(r#"{{"version": 2, "models": [{}]}}"#, models.join(","))
    }

    fn way(id: u64) -> String {
        format!(r#", "replaced": [["way", {id}]]"#)
    }

    #[test]
    fn bundled_index_loads_and_every_entry_is_complete() {
        let (index, notes) = Index::read(RAW);
        assert_eq!(notes, Vec::<String>::new(), "no entry is left out");
        let raw: serde_json::Value = serde_json::from_str(RAW).unwrap();
        assert!(raw["as_of"].as_str().is_some_and(|s| !s.is_empty()));
        assert_eq!(raw["models"].as_array().unwrap().len(), index.models.len());
        assert!(!index.models.is_empty());
        for e in &index.models {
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
            one(&way(7)),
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
        assert_eq!(e.sha256, SUM);
        assert_eq!(e.outline[0].len(), 3);
        assert!(!e.asks_credit());
    }

    #[test]
    fn an_entry_that_does_not_hold_is_left_out_and_the_rest_is_read() {
        let sum = format!(r#""sha256": "{SUM}""#);
        let bad = [
            one(&way(1)).replace(r#", "bytes": 12"#, ""),
            one(&way(2)).replace(r#", "bytes": 12"#, r#", "bytes": 0"#),
            one(&way(3)).replace(&sum, r#""sha256": "abc""#),
            one(&way(4)).replace(&sum, &sum.to_uppercase().replace("SHA256", "sha256")),
            one(&way(5)).replace(
                "https://immersivemap.dev/api",
                "http://immersivemap.dev/api",
            ),
            one(&way(6)).replace("https://immersivemap.dev/api", "https://example.org/api"),
            one(&way(7)).replace(r#""lat": 1.0"#, r#""lat": "north""#),
            one(&way(8)).replace(r#""page": "p", "#, ""),
            r#"{"id": "15/1/2/odd"}"#.to_string(),
            "7".to_string(),
        ];
        let mut models = bad.to_vec();
        models.insert(3, one(&way(20)));
        models.push(one(&way(21)));
        let (idx, notes) = Index::read(&index_of(&models));
        assert_eq!(idx.models.len(), 2);
        assert_eq!(idx.models_for("way", 20), &[0]);
        assert_eq!(idx.models_for("way", 21), &[1]);
        for id in 1..=8 {
            assert!(idx.models_for("way", id).is_empty(), "{id}");
        }
        assert_eq!(notes.len(), bad.len(), "{notes:?}");
        assert!(notes[2].contains("checksum") && notes[3].contains("checksum"));
        assert!(notes[4].contains("address") && notes[5].contains("address"));
        let line = said(&idx, &notes).unwrap();
        assert!(
            line.contains("10 left out") && !line.contains('\n'),
            "{line}"
        );
        assert!(Index::parse(&index_of(&models)).is_err());
    }

    #[test]
    fn a_list_of_another_version_or_no_list_reads_as_empty_and_says_so() {
        let v3 = index_of(&[one(&way(1))]).replace(r#""version": 2"#, r#""version": 3"#);
        let unversioned = index_of(&[one(&way(1))]).replace(r#""version": 2, "#, "");
        for raw in [
            v3.as_str(),
            unversioned.as_str(),
            "",
            "<html>",
            "[]",
            "null",
            "{}",
        ] {
            let (idx, notes) = Index::read(raw);
            assert!(idx.models.is_empty(), "{raw}");
            assert!(idx.models_for("way", 1).is_empty(), "{raw}");
            let line = said(&idx, &notes).unwrap_or_default();
            assert!(
                line.starts_with("Catalogue index not used"),
                "{raw}: {line}"
            );
        }
        assert!(said(&Index::read(&v3).0, &Index::read(&v3).1)
            .unwrap()
            .contains("version 3"));
        // A list that is whole says nothing.
        let (idx, notes) = Index::read(&index_of(&[one(&way(1))]));
        assert_eq!((idx.models.len(), said(&idx, &notes)), (1, None));
    }

    #[test]
    fn only_cc0_and_cc_by_models_are_kept() {
        let under = |name: &str, link: &str, id: u64| {
            one(&way(id))
                .replace("CC0 1.0", name)
                .replace("https://creativecommons.org/publicdomain/zero/1.0/", link)
        };
        let (idx, notes) = Index::read(&index_of(&[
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
        ]));
        assert_eq!(idx.models.len(), 2);
        assert_eq!(notes.len(), 3);
        assert!(notes.iter().all(|n| n.contains("licence")), "{notes:?}");
        assert!(idx.models_for("way", 1).is_empty());
        assert!(idx.models_for("way", 4).is_empty());
        assert!(idx.models_for("way", 5).is_empty());
        assert!(idx.models[idx.models_for("way", 2)[0]].asks_credit());
        assert!(!idx.models[idx.models_for("way", 3)[0]].asks_credit());
    }
}
