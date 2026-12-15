//! Verdicts on model files, kept in the cache folder: a file is measured once, and every area
//! and every piece of a One World reads the same answer.

use super::index::Record;
use super::list::SEED_LIST;
use super::rules::{Verdict, RULES};
use crate::elevation::cache::write_atomic;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// Longest a judging lasts under the work budget, with room for a slow machine, in seconds.
const JUDGING_SECS: u64 = 600;
/// What a file is refused with when a second run died judging it.
pub const UNFINISHED: &str = "judging did not finish";
/// Tries at judging a file: a run stopped by its user leaves a marker like one that crashed.
const TRIES: u32 = 2;

#[derive(Serialize, Deserialize)]
struct Kept {
    rules: u32,
    id: String,
    #[serde(flatten)]
    verdict: Verdict,
}

/// Left beside the verdicts while a file is judged: who judges it, since when, and which try it is.
#[derive(Serialize, Deserialize)]
struct Marker {
    pid: u32,
    at: u64,
    #[serde(default = "first")]
    tries: u32,
}

fn first() -> u32 {
    1
}

fn path(dir: &Path, record: &Record) -> PathBuf {
    dir.join("verdicts")
        .join(format!("{}.r{RULES}.json", record.verdict_key()))
}

fn marker_path(dir: &Path, record: &Record) -> PathBuf {
    path(dir, record).with_extension("started")
}

/// The verdict on the record's file, if the bake or an earlier run reached one under these rules.
pub fn known(dir: &Path, record: &Record) -> Option<Verdict> {
    if let Some(v) = SEED_LIST.verdicts.get(&record.verdict_key()) {
        return Some(v.clone());
    }
    let kept: Kept = serde_json::from_slice(&std::fs::read(path(dir, record)).ok()?).ok()?;
    (kept.rules == RULES).then_some(kept.verdict)
}

pub fn keep(dir: &Path, record: &Record, verdict: &Verdict) {
    let kept = Kept {
        rules: RULES,
        id: record.id.clone(),
        verdict: verdict.clone(),
    };
    if let Ok(raw) = serde_json::to_vec(&kept) {
        write_atomic(&path(dir, record), &raw);
    }
}

/// A judging under way: its marker stands, locked, until the verdict is kept.
pub struct Judging {
    marker: Option<(PathBuf, std::fs::File)>,
}

impl Judging {
    pub fn keep(self, dir: &Path, record: &Record, verdict: &Verdict) {
        keep(dir, record, verdict);
        if let Some((path, file)) = self.marker {
            drop(file);
            let _ = std::fs::remove_file(path);
        }
    }
}

/// Marks the record's file as being judged by this run. `Err` when it is not to be judged now:
/// with the verdict when two runs died judging it, with none while another run is at it.
pub fn begin(dir: &Path, record: &Record) -> Result<Judging, Option<Verdict>> {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
    begin_at(dir, record, now.map_or(0, |d| d.as_secs()))
}

fn begin_at(dir: &Path, record: &Record, now: u64) -> Result<Judging, Option<Verdict>> {
    use fs2::FileExt;
    use std::io::{Read, Seek, Write};
    let path = marker_path(dir, record);
    let made = path.parent().map(std::fs::create_dir_all);
    let mut open = std::fs::OpenOptions::new();
    open.create(true).truncate(false).read(true).write(true);
    let (Some(Ok(())), Ok(mut file)) = (made, open.open(&path)) else {
        // A cache that cannot be written keeps no verdict either.
        return Ok(Judging { marker: None });
    };
    // The lock lasts as long as its owner lives; where there are no locks the marker's age does.
    if let Err(e) = file.try_lock_exclusive() {
        if e.kind() == fs2::lock_contended_error().kind() {
            return Err(None);
        }
    }
    let mut text = String::new();
    let _ = file.read_to_string(&mut text);
    let left = serde_json::from_str::<Marker>(&text).ok();
    let done = known(dir, record);
    if let (Some(left), None) = (&left, &done) {
        if left.at <= now && now - left.at < JUDGING_SECS {
            return Err(None);
        }
    }
    // A marker nobody holds: its run died or was stopped, which a file is forgiven once.
    let tries = left.map_or(0, |left| left.tries);
    if done.is_some() || tries >= TRIES {
        let verdict = done.unwrap_or_else(|| {
            let unfinished = Verdict::Refused(UNFINISHED.into());
            keep(dir, record, &unfinished);
            unfinished
        });
        drop(file);
        let _ = std::fs::remove_file(&path);
        return Err(Some(verdict));
    }
    let marker = Marker {
        pid: std::process::id(),
        at: now,
        tries: tries + 1,
    };
    let raw = serde_json::to_vec(&marker).unwrap_or_default();
    let _ = file
        .set_len(0)
        .and_then(|_| file.rewind())
        .and_then(|_| file.write_all(&raw))
        .and_then(|_| file.sync_all());
    Ok(Judging {
        marker: Some((path, file)),
    })
}

#[cfg(test)]
pub(super) fn numbers() -> String {
    format!("{:?}", (JUDGING_SECS, TRIES))
}

/// A marker as a run killed `ago` seconds back leaves it at its `tries`th try.
#[cfg(test)]
pub(super) fn left_by_a_dead_run(dir: &Path, record: &Record, ago: u64, tries: u32) {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
    let at = now.unwrap().as_secs() - ago;
    let path = marker_path(dir, record);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let left = Marker { pid: 1, at, tries };
    std::fs::write(path, serde_json::to_vec(&left).unwrap()).unwrap();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record() -> Record {
        let raw = super::super::index::tests::one(&super::super::index::tests::way(1));
        serde_json::from_str(&raw).unwrap()
    }

    fn leave_marker(dir: &Path, record: &Record, at: u64, tries: u32) {
        let path = marker_path(dir, record);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let left = Marker { pid: 1, at, tries };
        std::fs::write(path, serde_json::to_vec(&left).unwrap()).unwrap();
    }

    #[test]
    fn a_file_being_judged_is_marked_until_its_verdict_is_kept() {
        let (tmp, r) = (tempfile::tempdir().unwrap(), record());
        let judging = begin_at(tmp.path(), &r, 1000).ok().unwrap();
        assert!(marker_path(tmp.path(), &r).exists());
        // Another run meanwhile leaves the file alone and keeps no verdict.
        assert!(matches!(begin_at(tmp.path(), &r, 1001), Err(None)));
        assert!(matches!(begin_at(tmp.path(), &r, 99_999), Err(None)));
        assert_eq!(known(tmp.path(), &r), None);
        let pass = Verdict::Refused("R6 plain box".into());
        judging.keep(tmp.path(), &r, &pass);
        assert!(!marker_path(tmp.path(), &r).exists());
        assert_eq!(known(tmp.path(), &r), Some(pass));
    }

    #[test]
    fn a_file_one_run_died_judging_is_tried_once_more_and_refused_after_the_second() {
        let (tmp, r) = (tempfile::tempdir().unwrap(), record());
        let marker = |dir: &Path| -> Marker {
            serde_json::from_slice(&std::fs::read(marker_path(dir, &r)).unwrap()).unwrap()
        };
        // Left a moment ago: its owner may live where locks do not hold.
        leave_marker(tmp.path(), &r, 1000, 1);
        assert!(matches!(begin_at(tmp.path(), &r, 1000 + 5), Err(None)));
        assert_eq!((marker(tmp.path()).tries, known(tmp.path(), &r)), (1, None));
        // Older than any judging lasts and held by nobody: a run stopped or died. Once more.
        let later = 1000 + JUDGING_SECS;
        let again = begin_at(tmp.path(), &r, later).ok().unwrap();
        assert_eq!(
            (marker(tmp.path()).tries, marker(tmp.path()).at),
            (2, later)
        );
        let kept = Verdict::Refused("R6 plain box".into());
        again.keep(tmp.path(), &r, &kept);
        assert_eq!(known(tmp.path(), &r), Some(kept));
        assert!(!marker_path(tmp.path(), &r).exists());
        // The second try dies too: the file is refused for good.
        let (tmp, r) = (tempfile::tempdir().unwrap(), record());
        leave_marker(tmp.path(), &r, 1000, 1);
        drop(begin_at(tmp.path(), &r, later).ok().unwrap());
        assert_eq!((marker(tmp.path()).tries, known(tmp.path(), &r)), (2, None));
        let last = begin_at(tmp.path(), &r, later + JUDGING_SECS);
        let unfinished = Verdict::Refused(UNFINISHED.into());
        assert_eq!(last.err(), Some(Some(unfinished.clone())));
        assert_eq!(known(tmp.path(), &r), Some(unfinished));
        assert!(!marker_path(tmp.path(), &r).exists());
        // A marker of an earlier build names no try: it was the first.
        let (tmp, r) = (tempfile::tempdir().unwrap(), record());
        leave_marker(tmp.path(), &r, 1000, 1);
        std::fs::write(marker_path(tmp.path(), &r), br#"{"pid": 1, "at": 5000}"#).unwrap();
        // From a clock that has since gone back it is not young either.
        assert!(begin_at(tmp.path(), &r, 1000).is_ok());
        // A verdict kept beside a marker left behind is the verdict.
        let (tmp, r) = (tempfile::tempdir().unwrap(), record());
        let kept = Verdict::Refused("R6 plain box".into());
        keep(tmp.path(), &r, &kept);
        leave_marker(tmp.path(), &r, 1000, 1);
        assert_eq!(begin_at(tmp.path(), &r, 1001).err(), Some(Some(kept)));
        assert!(!marker_path(tmp.path(), &r).exists());
    }
}
