//! Catalogue GLB download with an on-disk cache keyed by model id and bake.

use crate::models_3d::catalogue::index::Entry;
use crate::models_3d::{ok_status, read_capped, unless_absent, FetchError};
use std::fs;
use std::path::{Path, PathBuf};

const CACHE_SUBDIR: &str = "arnis/model_catalogue";
const MAX_GLB_BYTES: u64 = 64 * 1024 * 1024;

pub(crate) fn cache_root() -> PathBuf {
    crate::elevation::cache::user_cache_dir()
        .map(|d| d.join(CACHE_SUBDIR))
        .unwrap_or_else(|| PathBuf::from("./.arnis_model_catalogue_cache"))
}

/// The model's file name in the cache: a later bake fetches it afresh.
fn cache_key(id: &str, stamp: &str) -> String {
    format!("{id}@{stamp}")
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '@') {
                c
            } else {
                '_'
            }
        })
        .collect()
}

pub fn fetch_glb(entry: &Entry, stamp: &str) -> Result<Vec<u8>, FetchError> {
    fetch_glb_in(&cache_root(), entry, stamp)
}

pub(super) fn fetch_glb_in(dir: &Path, entry: &Entry, stamp: &str) -> Result<Vec<u8>, FetchError> {
    let key = cache_key(&entry.id, stamp);
    let path = dir.join(format!("{key}.glb"));
    if let Ok(bytes) = fs::read(&path) {
        if !bytes.is_empty() {
            return Ok(bytes);
        }
    }
    let what = format!("catalogue model {}", entry.id);
    unless_absent(&dir.join(format!("{key}.missing")), &what, || {
        crate::net::ensure_online("3D models (ImmersiveMap)")?;
        let client = crate::models_3d::three_dmr::client::client()?;
        let _permit = crate::net::request_permit();
        let resp = client.get(&entry.glb).send().map_err(|e| e.to_string())?;
        let bytes = read_capped(ok_status(resp, &what)?, MAX_GLB_BYTES)?;
        crate::elevation::cache::write_atomic(&path, &bytes);
        Ok(bytes)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry() -> Entry {
        Entry {
            id: "1-2-some-church".into(),
            title: "Some church".into(),
            lat: 0.0,
            lon: 0.0,
            replaced: vec![("way".into(), 1)],
            bounds: [0.0, 0.0, 0.0, 1.0, 1.0, 1.0],
            outline: vec![],
            license: "CC0".into(),
            license_url: "u".into(),
            credit: "c".into(),
            page: "https://example.invalid/p".into(),
            glb: "https://example.invalid/m.glb".into(),
            kind: Default::default(),
        }
    }

    #[test]
    fn offline_a_cached_model_is_read_and_a_missing_one_is_named_not_fetched() {
        let _floor = crate::world_editor::FLOOR_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let tmp = tempfile::tempdir().unwrap();
        let cached = Entry {
            id: "3-4-cached".into(),
            ..entry()
        };
        fs::write(
            tmp.path()
                .join(format!("{}.glb", cache_key(&cached.id, "s1"))),
            b"glb",
        )
        .unwrap();
        crate::net::set_offline(true);
        let hit = fetch_glb_in(tmp.path(), &cached, "s1");
        let miss = fetch_glb_in(tmp.path(), &entry(), "s1");
        let stale = fetch_glb_in(tmp.path(), &cached, "s2");
        let misses = crate::net::offline_misses();
        crate::net::set_offline(false);
        assert_eq!(hit.unwrap(), b"glb");
        assert!(matches!(miss, Err(FetchError::Failed(_))));
        assert!(
            stale.is_err(),
            "a model from another bake is fetched afresh"
        );
        assert!(misses.iter().any(|(w, _)| w == "3D models (ImmersiveMap)"));
        // A refused download may succeed online, so it leaves no marker.
        assert!(!tmp
            .path()
            .join(format!("{}.missing", cache_key("1-2-some-church", "s1")))
            .exists());
    }

    #[test]
    fn cache_keys_are_file_names() {
        assert_eq!(cache_key("1-2-a/b", "20261212T1"), "1-2-a_b@20261212T1");
    }
}
