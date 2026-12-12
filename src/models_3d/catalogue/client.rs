//! Catalogue GLB download with an on-disk cache keyed by model id and bake, checked against the
//! file the index was baked from.

use crate::elevation::cache::{missing_marker_holds, write_atomic};
use crate::models_3d::catalogue::index::Entry;
use crate::models_3d::{ok_status, read_capped, unless_absent, FetchError};
use reqwest::blocking::{Client, ClientBuilder};
use sha2::{Digest, Sha256};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::Duration;

const CACHE_SUBDIR: &str = "arnis/model_catalogue";
const MAX_GLB_BYTES: u64 = 64 * 1024 * 1024;
const REQUEST_TIMEOUT_SECS: u64 = 60;
const MAX_REDIRECTS: usize = 5;

/// Why no model came back.
#[derive(Debug)]
pub enum Miss {
    /// Offline and not in the cache: the buildings are built as mapped and nothing is missed.
    Offline,
    /// The file is not the one the index was baked from.
    Changed,
    Fetch(FetchError),
}

impl From<FetchError> for Miss {
    fn from(e: FetchError) -> Self {
        Miss::Fetch(e)
    }
}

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

/// A binary glTF 2.0 file whose header length is its own.
fn is_glb(bytes: &[u8]) -> bool {
    bytes.len() >= 12
        && bytes[..4] == *b"glTF"
        && bytes[4..8] == 2u32.to_le_bytes()
        && u32::from_le_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]) as usize == bytes.len()
}

fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// A redirect may stay on the host it started from, a few times.
fn may_follow(previous: &[reqwest::Url], next: &reqwest::Url) -> bool {
    previous.len() < MAX_REDIRECTS
        && previous
            .first()
            .is_some_and(|start| start.host_str() == next.host_str())
}

fn client() -> Result<&'static Client, String> {
    static CLIENT: OnceLock<Result<Client, String>> = OnceLock::new();
    CLIENT
        .get_or_init(|| {
            ClientBuilder::new()
                .timeout(Duration::from_secs(REQUEST_TIMEOUT_SECS))
                .user_agent(concat!(
                    "Arnis/",
                    env!("CARGO_PKG_VERSION"),
                    " (+https://github.com/louis-e/arnis)"
                ))
                .redirect(reqwest::redirect::Policy::custom(|a| {
                    if may_follow(a.previous(), a.url()) {
                        a.follow()
                    } else {
                        a.stop()
                    }
                }))
                .build()
                .map_err(|e| e.to_string())
        })
        .as_ref()
        .map_err(Clone::clone)
}

pub(super) fn fetch_glb_in(dir: &Path, entry: &Entry, stamp: &str) -> Result<Vec<u8>, Miss> {
    let key = cache_key(&entry.id, stamp);
    let path = dir.join(format!("{key}.glb"));
    if let Ok(bytes) = fs::read(&path) {
        if is_glb(&bytes) && sha256_hex(&bytes) == entry.sha256 {
            return Ok(bytes);
        }
    }
    if crate::net::offline() {
        return Err(Miss::Offline);
    }
    let changed = dir.join(format!("{key}.changed"));
    if missing_marker_holds(&changed) {
        return Err(Miss::Changed);
    }
    let what = format!("catalogue model {}", entry.id);
    let bytes = unless_absent(&dir.join(format!("{key}.missing")), &what, || {
        let client = client()?;
        let _permit = crate::net::request_permit();
        let resp = client.get(&entry.glb).send().map_err(|e| e.to_string())?;
        let bytes = read_capped(ok_status(resp, &what)?, MAX_GLB_BYTES)?;
        if !is_glb(&bytes) {
            return Err(FetchError::Failed(format!("{what}: not a GLB file")));
        }
        Ok(bytes)
    })?;
    if sha256_hex(&bytes) != entry.sha256 {
        write_atomic(&changed, b"");
        return Err(Miss::Changed);
    }
    write_atomic(&path, &bytes);
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;

    fn glb_bytes(fill: u8) -> Vec<u8> {
        let mut b = b"glTF".to_vec();
        b.extend(2u32.to_le_bytes());
        b.extend(20u32.to_le_bytes());
        b.extend([fill; 8]);
        b
    }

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
            sha256: sha256_hex(&glb_bytes(0)),
            kind: Default::default(),
        }
    }

    /// Answers each request on a local port from the routes (path, raw response) made for its
    /// base URL; the base URL.
    fn serve(routes: impl FnOnce(&str) -> Vec<(&'static str, Vec<u8>)>) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port());
        let routes = routes(&base);
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut s) = stream else { continue };
                let mut buf = [0u8; 4096];
                let n = s.read(&mut buf).unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                let path = req.split_whitespace().nth(1).unwrap_or("").to_string();
                let reply = routes
                    .iter()
                    .find(|(p, _)| *p == path)
                    .map(|(_, r)| r.clone())
                    .unwrap_or_else(|| {
                        b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n".to_vec()
                    });
                let _ = s.write_all(&reply);
            }
        });
        base
    }

    fn ok_body(body: &[u8]) -> Vec<u8> {
        let mut r = format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        )
        .into_bytes();
        r.extend(body);
        r
    }

    fn redirect(to: &str) -> Vec<u8> {
        format!(
            "HTTP/1.1 302 Found\r\nLocation: {to}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        )
        .into_bytes()
    }

    fn cached(dir: &Path, e: &Entry, stamp: &str) -> PathBuf {
        dir.join(format!("{}.glb", cache_key(&e.id, stamp)))
    }

    #[test]
    fn offline_a_cached_model_is_read_and_a_missing_one_is_skipped_without_a_miss() {
        let _floor = crate::world_editor::FLOOR_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let tmp = tempfile::tempdir().unwrap();
        let held = Entry {
            id: "3-4-cached".into(),
            ..entry()
        };
        fs::write(cached(tmp.path(), &held, "s1"), glb_bytes(0)).unwrap();
        crate::net::set_offline(true);
        let before = crate::net::offline_misses();
        let hit = fetch_glb_in(tmp.path(), &held, "s1");
        let miss = fetch_glb_in(tmp.path(), &entry(), "s1");
        let stale = fetch_glb_in(tmp.path(), &held, "s2");
        let after = crate::net::offline_misses();
        crate::net::set_offline(false);
        assert_eq!(hit.unwrap(), glb_bytes(0));
        assert!(matches!(miss, Err(Miss::Offline)));
        assert!(
            matches!(stale, Err(Miss::Offline)),
            "another bake's file is not used"
        );
        assert_eq!(before, after, "nothing is recorded as missing");
        assert_eq!(fs::read_dir(tmp.path()).unwrap().count(), 1, "no marker");
    }

    #[test]
    fn a_body_that_is_not_a_glb_is_not_cached() {
        let _floor = crate::world_editor::FLOOR_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let base = serve(|_| {
            vec![
                ("/page.glb", ok_body(b"<html>maintenance</html>")),
                ("/short.glb", ok_body(&glb_bytes(0)[..16])),
            ]
        });
        let tmp = tempfile::tempdir().unwrap();
        for path in ["/page.glb", "/short.glb"] {
            let e = Entry {
                glb: format!("{base}{path}"),
                ..entry()
            };
            let got = fetch_glb_in(tmp.path(), &e, "s");
            assert!(
                matches!(got, Err(Miss::Fetch(FetchError::Failed(_)))),
                "{path}"
            );
            assert!(!cached(tmp.path(), &e, "s").exists(), "{path}");
        }
        // A cached file that is not a GLB is not used either.
        fs::write(cached(tmp.path(), &entry(), "s"), b"<html>").unwrap();
        crate::net::set_offline(true);
        let got = fetch_glb_in(tmp.path(), &entry(), "s");
        crate::net::set_offline(false);
        assert!(matches!(got, Err(Miss::Offline)));
    }

    #[test]
    fn a_model_changed_upstream_is_left_out_and_not_fetched_again() {
        let _floor = crate::world_editor::FLOOR_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let base = serve(|_| {
            vec![
                ("/same.glb", ok_body(&glb_bytes(0))),
                ("/other.glb", ok_body(&glb_bytes(7))),
            ]
        });
        let tmp = tempfile::tempdir().unwrap();
        let same = Entry {
            glb: format!("{base}/same.glb"),
            ..entry()
        };
        assert_eq!(fetch_glb_in(tmp.path(), &same, "s").unwrap(), glb_bytes(0));
        assert!(cached(tmp.path(), &same, "s").exists());
        let changed = Entry {
            id: "5-6-changed".into(),
            glb: format!("{base}/other.glb"),
            ..entry()
        };
        assert!(matches!(
            fetch_glb_in(tmp.path(), &changed, "s"),
            Err(Miss::Changed)
        ));
        assert!(!cached(tmp.path(), &changed, "s").exists());
        let again = Entry {
            glb: format!("{base}/same.glb"),
            ..changed
        };
        assert!(
            matches!(fetch_glb_in(tmp.path(), &again, "s"), Err(Miss::Changed)),
            "the marker holds"
        );
    }

    #[test]
    fn a_redirect_to_another_host_is_not_followed() {
        let _floor = crate::world_editor::FLOOR_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        // The same server under another host name, which a followed redirect would reach.
        let base = serve(|base| {
            vec![
                ("/model.glb", ok_body(&glb_bytes(0))),
                ("/here.glb", redirect("/model.glb")),
                (
                    "/away.glb",
                    redirect(&format!(
                        "{}/model.glb",
                        base.replace("127.0.0.1", "localhost")
                    )),
                ),
            ]
        });
        let tmp = tempfile::tempdir().unwrap();
        let here = Entry {
            glb: format!("{base}/here.glb"),
            ..entry()
        };
        assert!(fetch_glb_in(tmp.path(), &here, "s").is_ok());
        let away = Entry {
            id: "7-8-away".into(),
            glb: format!("{base}/away.glb"),
            ..entry()
        };
        assert!(matches!(
            fetch_glb_in(tmp.path(), &away, "s"),
            Err(Miss::Fetch(FetchError::Failed(_)))
        ));
    }

    #[test]
    fn cache_keys_are_file_names() {
        assert_eq!(cache_key("1-2-a/b", "20261212T1"), "1-2-a_b@20261212T1");
    }
}
