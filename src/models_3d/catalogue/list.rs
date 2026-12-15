//! The list of catalogue models a run may place: judged by the project's scheduled bake,
//! published as one file, baked in as a seed, and looked for anew at most once a day.

use super::client::{self, Got};
use super::index::{shown, Entry, Facts, Index, Record};
use super::rules::Verdict;
use crate::elevation::cache::write_atomic;
use once_cell::sync::Lazy;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

const SEED: &str = include_str!("../../../assets/model_catalogue.json");
/// The list format this build reads and its bake writes.
pub const LIST_VERSION: u64 = 3;
/// Where the bake's list is published: a branch of the repository, until the project hosts it.
const LIST_URL: &str =
    "https://raw.githubusercontent.com/louis-e/arnis/model-catalogue-data/model_catalogue.json";
const FILE: &str = "list.json";
const NOTE: &str = "list.asked.json";
const NOTE_VERSION: u32 = 2;
/// How long a list is used before it is looked for again, and how long after a failed try.
const FRESH_SECS: u64 = 24 * 3600;
const RETRY_SECS: u64 = 6 * 3600;
/// How far ahead of this machine's clock a list's time may lie.
const AHEAD_SECS: u64 = 24 * 3600;
/// The whole of a refresh, the wait for another process that is asking included.
const DEADLINE: Duration = Duration::from_secs(5);
/// Most bytes a list may take: fifty times today's.
const MAX_LIST_BYTES: u64 = 8 * 1024 * 1024;
/// Names the list a job's coordinator took, for its pieces to read in place of their own.
pub const HELD_LIST_ENV: &str = "ARNIS_CATALOGUE_LIST";

/// A judged list as read: the models that passed, and the bake's verdict on every other file.
#[derive(Default)]
pub struct Judged {
    /// The catalogue's time of the list the bake read.
    pub as_of: String,
    /// The rule version the verdicts were reached under.
    pub rules: u64,
    pub models: Vec<(Record, Facts)>,
    /// Why a file is not used, by [`Record::verdict_key`].
    pub refused: BTreeMap<String, String>,
    /// What was left out in reading it.
    pub notes: Vec<String>,
}

impl Judged {
    /// Reads a list in whatever state: a bad entry is left out and noted, a bad list is empty.
    pub fn read(raw: &str) -> Judged {
        let mut list = Judged::default();
        match serde_json::from_str::<serde_json::Value>(raw) {
            Err(e) => list.notes.push(format!("it is not a list ({e})")),
            Ok(doc) if doc["version"].as_u64() != Some(LIST_VERSION) => list.notes.push(format!(
                "it is version {}, and this build reads {LIST_VERSION}",
                doc["version"]
            )),
            Ok(mut doc) => {
                list.as_of = doc["as_of"].as_str().unwrap_or_default().to_string();
                list.rules = doc["rules"].as_u64().unwrap_or(0);
                let items = doc["models"].as_array_mut().map(std::mem::take);
                for item in items.unwrap_or_default() {
                    let id = shown(item["id"].as_str().unwrap_or("an entry"));
                    let read = serde_json::from_value::<Record>(item.clone())
                        .map_err(|e| e.to_string())
                        .and_then(|r| r.fault().map_or(Ok(r), |f| Err(f.to_string())))
                        .and_then(|r| {
                            let facts = serde_json::from_value::<Facts>(item);
                            let facts = facts.map_err(|e| e.to_string())?;
                            facts.fault().map_or(Ok((r, facts)), |f| Err(f.to_string()))
                        });
                    match read {
                        Ok(model) => list.models.push(model),
                        Err(why) => list.notes.push(format!("{id}: {why}")),
                    }
                }
                let refused = doc["refused"].as_object_mut().map(std::mem::take);
                for (key, why) in refused.unwrap_or_default() {
                    let why = why.as_str().unwrap_or_default().to_string();
                    list.refused.insert(key, why);
                }
            }
        }
        list
    }

    fn time(&self) -> Option<u64> {
        time_of(&self.as_of)
    }

    /// Why the list is not taken at `now`, if it is not: no time of its own, or one yet to come.
    fn untimely(&self, now: u64) -> Option<&'static str> {
        match self.time() {
            None => Some("its time is no time"),
            Some(t) if t > now.saturating_add(AHEAD_SECS) => Some("its time is yet to come"),
            Some(_) => None,
        }
    }

    /// The verdicts it holds, by [`Record::verdict_key`].
    pub fn verdicts(&self) -> impl Iterator<Item = (String, Verdict)> + '_ {
        let passed = self.models.iter();
        let passed = passed.map(|(r, f)| (r.verdict_key(), Verdict::Pass(f.clone())));
        let refused = self.refused.iter();
        passed.chain(refused.map(|(k, why)| (k.clone(), Verdict::Refused(why.clone()))))
    }

    fn entries(&self) -> Vec<Entry> {
        let mut entries: Vec<Entry> = self.models.iter().map(|(r, f)| Entry::new(r, f)).collect();
        entries.sort_by(|a, b| a.id.cmp(&b.id));
        entries
    }

    /// The one line a run says about what `read` left out, if anything.
    fn said(&self, name: &str) -> Option<String> {
        let first = self.notes.first()?;
        Some(if self.models.is_empty() {
            format!("{name} not used: {first}")
        } else {
            let n = self.notes.len();
            format!("{name}: {n} left out, the first {first}")
        })
    }
}

/// Seconds since 1970 of a list's time, when it is one in the form a run reads ("2026-12-15T09:19:45.749Z").
fn time_of(as_of: &str) -> Option<u64> {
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

/// A catalogue time in the form a run reads: as it is, or brought to UTC from one with an offset ("...+03:00").
pub fn in_the_form_read(as_of: &str) -> Option<String> {
    if time_of(as_of).is_some() {
        return Some(as_of.to_string());
    }
    let at = as_of.len().checked_sub(6)?;
    let (local, offset) = (as_of.get(..at)?, as_of.get(at..)?.as_bytes());
    let two = |from: usize| {
        std::str::from_utf8(&offset[from..from + 2])
            .ok()?
            .parse::<u64>()
            .ok()
    };
    let ahead = match (offset[0], offset[3]) {
        (b'+', b':') => true,
        (b'-', b':') => false,
        _ => return None,
    };
    let (shift, local) = (
        two(1)? * 3600 + two(4)? * 60,
        time_of(&format!("{local}Z"))?,
    );
    let utc = if ahead {
        local.checked_sub(shift)?
    } else {
        local + shift
    };
    // The date of a day count, by the months counted from March.
    let (days, secs) = (utc / 86_400 + 719_468, utc % 86_400);
    let (era, day) = (days / 146_097, days % 146_097);
    let year = (day - day / 1_460 + day / 36_524 - day / 146_096) / 365;
    let of_year = day - (365 * year + year / 4 - year / 100);
    let month = (5 * of_year + 2) / 153;
    let (d, m) = (of_year - (153 * month + 2) / 5 + 1, (month + 2) % 12 + 1);
    let y = year + era * 400 + u64::from(m <= 2);
    let (h, min, s) = (secs / 3600, secs % 3600 / 60, secs % 60);
    Some(format!("{y:04}-{m:02}-{d:02}T{h:02}:{min:02}:{s:02}Z"))
}

/// The list baked into this build.
pub static SEED_LIST: Lazy<Judged> = Lazy::new(|| {
    let seed = Judged::read(SEED);
    if let Some(line) = seed.said("Built-in catalogue list") {
        println!("    {line}");
    }
    seed
});

/// The models of one run, and the list they were read from as text.
#[derive(Default)]
pub struct List {
    pub index: Index,
    text: Option<String>,
}

/// What the cache folder keeps about asking for the list.
#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct Asked {
    version: u32,
    /// The published file's tag, sent back so that an unchanged list is not sent again.
    etag: String,
    /// Seconds since 1970 of the last try, and whether it failed.
    tried_at: u64,
    failed: bool,
}

impl Asked {
    fn load(dir: &Path) -> Asked {
        std::fs::read(dir.join(NOTE))
            .ok()
            .and_then(|raw| serde_json::from_slice::<Asked>(&raw).ok())
            .filter(|a| a.version == NOTE_VERSION)
            .unwrap_or_default()
    }

    fn save(&self, dir: &Path) -> bool {
        serde_json::to_vec(self).is_ok_and(|raw| write_atomic(&dir.join(NOTE), &raw))
    }

    /// Whether the list is due a request: never asked, a day after an answer, hours after a failure, or the clock went back.
    fn due(&self, now: u64) -> bool {
        let wait = if self.failed { RETRY_SECS } else { FRESH_SECS };
        self.version != NOTE_VERSION || now < self.tried_at || now - self.tried_at >= wait
    }
}

/// Where the list is asked for and under what limits.
struct Api {
    url: String,
    deadline: Duration,
    /// Models the built-in list holds.
    known: usize,
}

fn the_api() -> Api {
    Api {
        url: LIST_URL.to_string(),
        deadline: DEADLINE,
        known: SEED_LIST.models.len(),
    }
}

/// The list the cache folder holds, if it reads as one.
fn on_disk(dir: &Path) -> Option<(Judged, String)> {
    let text = String::from_utf8(std::fs::read(dir.join(FILE)).ok()?).ok()?;
    let list = Judged::read(&text);
    (!list.models.is_empty()).then_some((list, text))
}

/// Held while one process asks for the list, so that several started together ask once.
fn asking(dir: &Path, until: Instant) -> Option<std::fs::File> {
    use fs2::FileExt;
    std::fs::create_dir_all(dir).ok()?;
    let lock = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(dir.join("list.lock"))
        .ok()?;
    loop {
        if lock.try_lock_exclusive().is_ok() {
            return Some(lock);
        }
        if Instant::now() >= until {
            return None;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// One conditional request for the list: what it brought, kept in `dir` when it is a list.
fn refresh(
    dir: &Path,
    asked: &mut Asked,
    api: &Api,
    now: u64,
    deadline: Instant,
) -> Result<String, String> {
    let held = on_disk(dir).map(|(list, _)| list);
    // Without the list on disk its tag would only hide the list.
    let etag = held.as_ref().map_or("", |_| asked.etag.as_str());
    let (text, etag) = match client::get_list(&api.url, etag, deadline, MAX_LIST_BYTES)? {
        Got::Same => {
            let as_of = held.map_or(String::new(), |l| shown(&l.as_of));
            return Ok(format!("Catalogue list unchanged since {as_of}"));
        }
        Got::New { text, etag } => (text, etag),
    };
    let new = Judged::read(&text);
    if let Some(why) = new.notes.first().filter(|_| new.models.is_empty()) {
        return Err(why.clone());
    }
    if let Some(why) = new.untimely(now) {
        return Err(why.into());
    }
    // Against an empty or broken list, not against a catalogue that shrinks.
    if new.models.is_empty() || new.models.len() * 4 < api.known {
        return Err("it holds too few models".into());
    }
    if !write_atomic(&dir.join(FILE), text.as_bytes()) {
        return Err("it could not be kept".into());
    }
    asked.etag = etag;
    Ok(format!(
        "Catalogue list read: {} models as of {}",
        new.models.len(),
        shown(&new.as_of)
    ))
}

/// The list in `dir` after at most one try, and the line a run says about a try.
fn current(dir: &Path, api: &Api, now: u64, online: bool) -> (Option<String>, Option<String>) {
    let text = |dir: &Path| on_disk(dir).map(|(_, text)| text);
    if !online || !Asked::load(dir).due(now) {
        return (text(dir), None);
    }
    // Another process may be asking: its answer is waited for, within the same deadline.
    let deadline = Instant::now() + api.deadline;
    let Some(mut lock) = asking(dir, deadline) else {
        return (text(dir), None);
    };
    let mut asked = Asked::load(dir);
    if !asked.due(now) || unsaved_try(dir, &mut lock, None).is_some_and(|t| !due_after(t, now)) {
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
            format!("Catalogue list not refreshed ({why}): using the list at hand; asked again in {hours} hours")
        }
    };
    if !asked.save(dir) {
        unsaved_try(dir, &mut lock, Some(now));
    }
    (text(dir), Some(line))
}

fn due_after(tried_at: u64, now: u64) -> bool {
    now < tried_at || now - tried_at >= RETRY_SECS
}

/// When a try could not be noted in the folder, by the lock file and this process; `note` sets it.
fn unsaved_try(dir: &Path, lock: &mut std::fs::File, note: Option<u64>) -> Option<u64> {
    use std::io::{Read, Seek, Write};
    static NOTED: Mutex<Vec<(PathBuf, u64)>> = Mutex::new(Vec::new());
    let mut noted = NOTED.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(now) = note {
        noted.retain(|(d, _)| d != dir);
        noted.push((dir.to_path_buf(), now));
        let _ = lock.set_len(0);
        let _ = lock
            .rewind()
            .and_then(|_| lock.write_all(now.to_string().as_bytes()));
        return note;
    }
    let here = noted.iter().find(|(d, _)| d == dir).map(|(_, t)| *t);
    let mut text = String::new();
    let _ = lock.rewind().and_then(|_| lock.read_to_string(&mut text));
    here.max(text.trim().parse().ok())
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// The newer of the list on disk and the built-in one, which a later release brings.
fn newest(disk: Option<String>, seed: &Judged, now: u64) -> List {
    let read = disk.map(|text| (Judged::read(&text), text));
    let timely = |list: &Judged| {
        !list.models.is_empty() && list.untimely(now).is_none() && list.time() >= seed.time()
    };
    match read {
        Some((list, text)) if timely(&list) => {
            if let Some(line) = list.said("Catalogue list") {
                println!("    {line}");
            }
            List {
                index: Index::of(list.entries()),
                text: Some(text),
            }
        }
        _ => List {
            index: Index::of(seed.entries()),
            text: None,
        },
    }
}

/// The list a job's coordinator took, when this is one of its pieces.
fn held() -> Option<PathBuf> {
    std::env::var_os(HELD_LIST_ENV)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

fn read_held(path: &Path) -> List {
    let text = std::fs::read(path)
        .ok()
        .and_then(|raw| String::from_utf8(raw).ok());
    // The coordinator chose between its list and the built-in one; a piece takes what it holds.
    match text.map(|text| (Judged::read(&text), text)) {
        Some((list, text)) if !list.models.is_empty() => List {
            index: Index::of(list.entries()),
            text: Some(text),
        },
        _ => {
            println!("    The job's catalogue list could not be read: using the built-in list");
            newest(None, &SEED_LIST, 0)
        }
    }
}

/// The list of this run: read once, at the first call, and the same to the run's end.
pub fn snapshot() -> Arc<List> {
    static TAKEN: Mutex<Option<(u64, Arc<List>)>> = Mutex::new(None);
    let mut taken = TAKEN.lock().unwrap_or_else(|e| e.into_inner());
    let run = crate::net::run_number();
    if let Some((_, list)) = taken.as_ref().filter(|(of, _)| *of == run) {
        return list.clone();
    }
    let list = Arc::new(match held() {
        Some(path) => read_held(&path),
        // No test asks for the list or reads this machine's cache.
        None if cfg!(test) => newest(None, &SEED_LIST, 0),
        None => {
            let (online, now) = (!crate::net::offline_mode(), now_secs());
            let (disk, line) = current(&client::cache_root(), &the_api(), now, online);
            if let Some(line) = line {
                println!("    {line}");
            }
            newest(disk, &SEED_LIST, now)
        }
    });
    *taken = Some((run, list.clone()));
    list
}

/// Takes this run's list on a thread of its own, while the map data downloads.
pub fn read_list_meanwhile() {
    std::thread::spawn(snapshot);
}

/// Writes this run's list into `job_dir` once for the job's pieces; the variable to hand them.
pub fn hold_for_pieces(job_dir: &Path) -> Option<(&'static str, String)> {
    let path = job_dir.join("catalogue_list.json");
    if !path.exists() && !hold(&snapshot(), &path) {
        return None;
    }
    Some((HELD_LIST_ENV, path.to_string_lossy().into_owned()))
}

fn hold(list: &List, path: &Path) -> bool {
    write_atomic(path, list.text.as_deref().unwrap_or(SEED).as_bytes())
}

#[cfg(test)]
mod tests;
