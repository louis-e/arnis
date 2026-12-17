//! A list the project publishes as one file: kept in the cache folder, looked for anew at most
//! once a day inside a few seconds, and never in a run's way.

use super::catalogue::client::{self, Got};
use super::catalogue::index::shown;
use crate::elevation::cache::write_atomic;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime};

pub(super) const NOTE_VERSION: u32 = 2;
/// How long a list is used before it is looked for again, and how long after a failed try.
pub(super) const FRESH_SECS: u64 = 24 * 3600;
pub(super) const RETRY_SECS: u64 = 6 * 3600;
/// How far ahead of this machine's clock a list's time may lie.
const AHEAD_SECS: u64 = 24 * 3600;
/// The whole of a refresh, the wait for another process that is asking included.
pub(super) const DEADLINE: Duration = Duration::from_secs(5);

/// One published list: its names in a run's output and in the cache folder, and how it reads.
pub(super) struct Kind {
    /// As a run names it.
    pub name: &'static str,
    /// What it lists, in the plural.
    pub holds: &'static str,
    /// The list, the note about asking for it and the lock of asking, in the cache folder.
    pub file: &'static str,
    pub note: &'static str,
    pub lock: &'static str,
    pub max_bytes: u64,
    /// Whether a list that holds nothing is a list.
    pub may_be_empty: bool,
    pub read: fn(&str) -> Summary,
}

/// What reading a list's text found.
pub(super) struct Summary {
    pub as_of: String,
    pub count: usize,
    /// Why nothing of it is read, if nothing is.
    pub fault: Option<String>,
}

impl Kind {
    fn holds(&self, list: &Summary) -> bool {
        list.fault.is_none() && (self.may_be_empty || list.count > 0)
    }

    /// The list `dir` holds, if it reads as one.
    pub(super) fn on_disk(&self, dir: &Path) -> Option<(Summary, String)> {
        let text = String::from_utf8(std::fs::read(dir.join(self.file)).ok()?).ok()?;
        let list = (self.read)(&text);
        self.holds(&list).then_some((list, text))
    }
}

/// Why a list of the time `as_of` is not taken at `now`, if it is not: no time, or one yet to come.
pub(super) fn untimely(as_of: &str, now: u64) -> Option<&'static str> {
    match time_of(as_of) {
        None => Some("its time is no time"),
        Some(t) if t > now.saturating_add(AHEAD_SECS) => Some("its time is yet to come"),
        Some(_) => None,
    }
}

/// Seconds since 1970 of a list's time, when it is one in the form a run reads ("2026-12-15T09:19:45.749Z").
pub(super) fn time_of(as_of: &str) -> Option<u64> {
    let t = as_of.strip_suffix('Z')?.as_bytes();
    let digits = |from: usize, to: usize| -> Option<u64> {
        let part = std::str::from_utf8(t.get(from..to)?).ok()?;
        let whole = part.bytes().all(|b| b.is_ascii_digit());
        whole.then(|| part.parse().ok())?
    };
    let marks = [(4, b'-'), (7, b'-'), (10, b'T'), (13, b':'), (16, b':')];
    let fraction = t.get(19..).is_some_and(|f| {
        f.is_empty() || (f[0] == b'.' && f.len() > 1 && f[1..].iter().all(u8::is_ascii_digit))
    });
    if !fraction || !marks.iter().all(|&(at, mark)| t.get(at) == Some(&mark)) {
        return None;
    }
    let (y, m, d) = (digits(0, 4)?, digits(5, 7)?, digits(8, 10)?);
    let (h, min, s) = (digits(11, 13)?, digits(14, 16)?, digits(17, 19)?);
    let date = y >= 1970 && (1..=12).contains(&m) && (1..=31).contains(&d);
    if !date || h > 23 || min > 59 || s > 60 {
        return None;
    }
    // Days since 1970 of a date, by the months counted from March.
    let (y, m) = if m <= 2 { (y - 1, m + 9) } else { (y, m - 3) };
    let days = 365 * y + y / 4 - y / 100 + y / 400 + (153 * m + 2) / 5 + d - 1 - 719_468;
    Some(days * 86_400 + h * 3600 + min * 60 + s)
}

/// What the cache folder keeps about asking for a list.
#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct Asked {
    pub version: u32,
    /// The published file's tag, sent back so that an unchanged list is not sent again.
    pub etag: String,
    /// Seconds since 1970 of the last try, and whether it failed.
    pub tried_at: u64,
    pub failed: bool,
}

impl Asked {
    fn load(dir: &Path, kind: &Kind) -> Asked {
        std::fs::read(dir.join(kind.note))
            .ok()
            .and_then(|raw| serde_json::from_slice::<Asked>(&raw).ok())
            .filter(|a| a.version == NOTE_VERSION)
            .unwrap_or_default()
    }

    fn save(&self, dir: &Path, kind: &Kind) -> bool {
        serde_json::to_vec(self).is_ok_and(|raw| write_atomic(&dir.join(kind.note), &raw))
    }

    /// Whether the list is due a request: never asked, a day after an answer, hours after a failure, or the clock went back.
    pub(super) fn due(&self, now: u64) -> bool {
        let wait = if self.failed { RETRY_SECS } else { FRESH_SECS };
        self.version != NOTE_VERSION || now < self.tried_at || now - self.tried_at >= wait
    }
}

/// Where a list is asked for and under what limits.
pub(super) struct Api {
    pub url: String,
    pub deadline: Duration,
    /// What the built-in list holds.
    pub known: usize,
    pub kind: &'static Kind,
}

/// Held while one process asks for the list, so that several started together ask once.
fn asking(dir: &Path, kind: &Kind, until: Instant) -> Option<std::fs::File> {
    std::fs::create_dir_all(dir).ok()?;
    locked(&dir.join(kind.lock), until).ok()
}

/// Why a lock file was not taken.
pub(super) enum LockFault {
    /// It cannot be opened: the folder cannot be written.
    NoFile,
    /// Another process held it past the deadline.
    Busy,
}

/// The lock file at `path`, taken before `until`; on a disk without locks, held without one.
pub(super) fn locked(path: &Path, until: Instant) -> Result<std::fs::File, LockFault> {
    use fs2::FileExt;
    let lock = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(path)
        .map_err(|_| LockFault::NoFile)?;
    loop {
        match lock.try_lock_exclusive() {
            Ok(()) => return Ok(lock),
            Err(e) if !contended(&e) => return Ok(lock),
            Err(_) if Instant::now() >= until => return Err(LockFault::Busy),
            Err(_) => std::thread::sleep(Duration::from_millis(50)),
        }
    }
}

/// Whether a lock error is another holder's, the only one worth waiting for; on any other, go on without.
pub(super) fn contended(e: &std::io::Error) -> bool {
    e.raw_os_error() == fs2::lock_contended_error().raw_os_error()
}

/// One conditional request for the list: what it brought, kept in `dir` when it is a list.
fn refresh(
    dir: &Path,
    asked: &mut Asked,
    api: &Api,
    now: u64,
    deadline: Instant,
) -> Result<String, String> {
    let kind = api.kind;
    let held = kind.on_disk(dir).map(|(list, _)| list);
    // Without the list on disk its tag would only hide the list.
    let etag = held.as_ref().map_or("", |_| asked.etag.as_str());
    let (text, etag) = match client::get_list(&api.url, etag, deadline, kind.max_bytes)? {
        Got::Same => {
            let as_of = held.map_or(String::new(), |l| shown(&l.as_of));
            return Ok(format!("{} unchanged since {as_of}", kind.name));
        }
        Got::New { text, etag } => (text, etag),
    };
    let new = (kind.read)(&text);
    if let Some(why) = &new.fault {
        return Err(why.clone());
    }
    if let Some(why) = untimely(&new.as_of, now) {
        return Err(why.into());
    }
    // Against an empty or broken list, not against one that shrinks.
    if !kind.holds(&new) || new.count * 4 < api.known {
        return Err(format!("it holds too few {}", kind.holds));
    }
    if !write_atomic(&dir.join(kind.file), text.as_bytes()) {
        return Err("it could not be kept".into());
    }
    asked.etag = etag;
    Ok(format!(
        "{} read: {} {} as of {}",
        kind.name,
        new.count,
        kind.holds,
        shown(&new.as_of)
    ))
}

/// The list in `dir` after at most one try, and the line a run says about a try.
pub(super) fn current(
    dir: &Path,
    api: &Api,
    now: u64,
    online: bool,
) -> (Option<String>, Option<String>) {
    let kind = api.kind;
    let text = |dir: &Path| kind.on_disk(dir).map(|(_, text)| text);
    if !online || !Asked::load(dir, kind).due(now) {
        return (text(dir), None);
    }
    // Another process may be asking: its answer is waited for, within the same deadline.
    let deadline = Instant::now() + api.deadline;
    let Some(mut lock) = asking(dir, kind, deadline) else {
        return (text(dir), None);
    };
    let mut asked = Asked::load(dir, kind);
    let noted = dir.join(kind.lock);
    if !asked.due(now) || unsaved_try(&noted, &mut lock, None).is_some_and(|t| !due_after(t, now)) {
        return (text(dir), None);
    }
    asked.version = NOTE_VERSION;
    asked.tried_at = now;
    let line = match refresh(dir, &mut asked, api, now, deadline) {
        Ok(line) => {
            asked.failed = false;
            line
        }
        Err(why) => {
            asked.failed = true;
            let hours = RETRY_SECS / 3600;
            format!(
                "{} not refreshed ({why}): using the list at hand; asked again in {hours} hours",
                kind.name
            )
        }
    };
    if !asked.save(dir, kind) {
        unsaved_try(&noted, &mut lock, Some(now));
    }
    (text(dir), Some(line))
}

fn due_after(tried_at: u64, now: u64) -> bool {
    now < tried_at || now - tried_at >= RETRY_SECS
}

/// When a try could not be noted in the folder, by the lock file and this process; `note` sets it.
fn unsaved_try(path: &Path, lock: &mut std::fs::File, note: Option<u64>) -> Option<u64> {
    use std::io::{Read, Seek, Write};
    static NOTED: Mutex<Vec<(PathBuf, u64)>> = Mutex::new(Vec::new());
    let mut noted = NOTED.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(now) = note {
        noted.retain(|(p, _)| p != path);
        noted.push((path.to_path_buf(), now));
        let _ = lock.set_len(0);
        let _ = lock
            .rewind()
            .and_then(|_| lock.write_all(now.to_string().as_bytes()));
        return note;
    }
    let here = noted.iter().find(|(p, _)| p == path).map(|(_, t)| *t);
    let mut text = String::new();
    let _ = lock.rewind().and_then(|_| lock.read_to_string(&mut text));
    here.max(text.trim().parse().ok())
}

pub(super) fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_lock_is_waited_for_only_while_another_holds_it() {
        use fs2::FileExt;
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("asking.lock");
        let other = std::fs::File::create(&path).unwrap();
        other.lock_exclusive().unwrap();
        let started = Instant::now();
        let soon = started + Duration::from_millis(150);
        assert!(matches!(locked(&path, soon), Err(LockFault::Busy)));
        assert!(started.elapsed() >= Duration::from_millis(150));
        drop(other);
        assert!(locked(&path, soon).is_ok());
        let nowhere = tmp.path().join("gone").join("asking.lock");
        assert!(matches!(locked(&nowhere, soon), Err(LockFault::NoFile)));
        // A disk without locks answers otherwise: that is gone on without a lock.
        assert!(contended(&fs2::lock_contended_error()));
        let unsupported = std::io::Error::from(std::io::ErrorKind::Unsupported);
        assert!(!contended(&unsupported));
        assert!(!contended(&std::io::Error::from_raw_os_error(45)));
    }
}
