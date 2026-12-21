//! A second way to the project's tile host. api.arnismc.com/tiles/ passes requests on to
//! tiles.arnisproject.com, which sits behind Cloudflare, and Cloudflare is out of reach in some
//! places: throttled in Russia, blocked in Spain while LaLiga plays, refused to some cloud
//! machines. Without the mirror such a run reads OSM data from Overpass, or nothing.
//!
//! Once the host gives no answer or refuses, this and later requests go to the mirror for a
//! day, and runs on this machine start there for the rest of that day. A mirror that then fails
//! sends a run that only started there back to the host.

use colored::Colorize;
use std::borrow::Cow;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Once;
use std::time::{SystemTime, UNIX_EPOCH};

const HOST: &str = "https://tiles.arnisproject.com/";
const MIRROR: &str = "https://api.arnismc.com/tiles/";
/// How long requests keep to the mirror after the host failed, in seconds.
const REMEMBERED_SECS: u64 = 24 * 3600;

static ON_MIRROR: AtomicBool = AtomicBool::new(false);
/// On the mirror only because an earlier run left the note, not because the host failed now.
static FROM_NOTE: AtomicBool = AtomicBool::new(false);
/// When the host failed, in Unix seconds.
static SINCE: AtomicU64 = AtomicU64::new(0);
static NOTE_READ: Once = Once::new();

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// The note: when the host failed, in Unix seconds. Its file time is not relied on, since
/// rewriting an empty file may leave it unchanged.
fn note() -> Option<PathBuf> {
    crate::elevation::cache::user_cache_dir().map(|d| d.join("arnis").join("tile-mirror"))
}

fn on_mirror() -> bool {
    NOTE_READ.call_once(|| {
        let failed_at = note()
            .and_then(|p| std::fs::read_to_string(p).ok())
            .and_then(|t| t.trim().parse::<u64>().ok())
            .filter(|at| now_secs().saturating_sub(*at) < REMEMBERED_SECS);
        if let Some(at) = failed_at.filter(|_| !cfg!(test)) {
            SINCE.store(at, Ordering::Relaxed);
            FROM_NOTE.store(true, Ordering::Relaxed);
            ON_MIRROR.store(true, Ordering::Relaxed);
        }
    });
    // A long session (the app) tries the host again a day later.
    if ON_MIRROR.load(Ordering::Relaxed)
        && now_secs().saturating_sub(SINCE.load(Ordering::Relaxed)) >= REMEMBERED_SECS
    {
        ON_MIRROR.store(false, Ordering::Relaxed);
        FROM_NOTE.store(false, Ordering::Relaxed);
    }
    ON_MIRROR.load(Ordering::Relaxed)
}

/// The mirror's address for `url`, if `url` is on the tile host.
fn mirrored(url: &str) -> Option<String> {
    url.strip_prefix(HOST).map(|rest| format!("{MIRROR}{rest}"))
}

/// Where a request for `url` goes: the mirror once the tile host has failed.
pub fn route(url: &str) -> Cow<'_, str> {
    match mirrored(url) {
        Some(m) if on_mirror() => Cow::Owned(m),
        _ => Cow::Borrowed(url),
    }
}

/// Whether the host's failure is one the mirror gets past: no answer at all (`None`), or a
/// refusal of this network. A 429 or 5xx is retried at the host as before, since the mirror
/// reads through the same Cloudflare and bucket; a 404 or 416 is the bucket's own answer.
fn host_out_of_reach(status: Option<u16>) -> bool {
    status.is_none_or(|s| s == 403)
}

/// Whether the mirror failed in a way the host may not: anything but the bucket's own answer.
fn mirror_failed(status: Option<u16>) -> bool {
    status.is_none_or(|s| s == 403 || s == 429 || s >= 500)
}

/// Notes that a request to `target` failed (`status` is `None` when no answer came) and
/// whether it is worth asking again, now at the other address: true when `target` was the
/// tile host out of reach, or the mirror a run only started at.
pub fn failed(target: &str, status: Option<u16>, why: &str) -> bool {
    if mirrored(target).is_some() {
        if !host_out_of_reach(status) {
            return false;
        }
        if !ON_MIRROR.swap(true, Ordering::Relaxed) {
            let now = now_secs();
            SINCE.store(now, Ordering::Relaxed);
            eprintln!(
                "{} tiles.arnisproject.com failed ({why}); reading through api.arnismc.com instead.",
                "Note:".yellow().bold()
            );
            if let Some(path) = note().filter(|_| !cfg!(test)) {
                if let Some(dir) = path.parent() {
                    let _ = std::fs::create_dir_all(dir);
                }
                let _ = std::fs::write(path, now.to_string());
            }
        }
        FROM_NOTE.store(false, Ordering::Relaxed);
        return true;
    }
    if target.starts_with(MIRROR)
        && mirror_failed(status)
        && FROM_NOTE.swap(false, Ordering::Relaxed)
    {
        ON_MIRROR.store(false, Ordering::Relaxed);
        if let Some(path) = note().filter(|_| !cfg!(test)) {
            let _ = std::fs::remove_file(path);
        }
        return true;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_tile_host_has_a_mirror() {
        assert_eq!(
            mirrored("https://tiles.arnisproject.com/v1/archives.json").as_deref(),
            Some("https://api.arnismc.com/tiles/v1/archives.json")
        );
        assert_eq!(
            mirrored("https://tiles.arnisproject.com/entries/v1/squares/9/1/2.json").as_deref(),
            Some("https://api.arnismc.com/tiles/entries/v1/squares/9/1/2.json")
        );
        for other in [
            "https://api.arnismc.com/tiles/v1/archives.json",
            "https://tiles.arnisproject.com.evil.example/v1",
            "http://tiles.arnisproject.com/v1/archives.json",
            "https://stac.overturemaps.org/catalog.json",
            "tiles/out",
        ] {
            assert_eq!(mirrored(other), None, "{other}");
        }
    }

    #[test]
    fn only_no_answer_or_a_refusal_sends_a_run_to_the_mirror() {
        assert!(host_out_of_reach(None));
        assert!(host_out_of_reach(Some(403)));
        for status in [200, 206, 304, 400, 404, 416, 429, 500, 502, 522] {
            assert!(!host_out_of_reach(Some(status)), "{status}");
        }
        for status in [None, Some(403), Some(429), Some(500), Some(502)] {
            assert!(mirror_failed(status), "{status:?}");
        }
        for status in [200, 206, 304, 400, 404, 416] {
            assert!(!mirror_failed(Some(status)), "{status}");
        }
    }

    #[test]
    fn other_hosts_and_answers_are_left_alone() {
        let url = "https://stac.overturemaps.org/catalog.json";
        assert_eq!(route(url), url);
        assert!(!failed(url, None, "timeout"));
        let tile = "https://tiles.arnisproject.com/v1/x.pmtiles";
        for status in [404, 429, 503] {
            assert!(!failed(tile, Some(status), "HTTP"), "{status}");
        }
        assert_eq!(route(tile), tile);
    }
}
