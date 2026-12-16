//! The list of catalogue models a run may place: judged by the project's scheduled bake,
//! published as one file, baked in as a seed, and looked for anew at most once a day.

use super::client;
use super::index::{shown, Entry, Facts, Index, Record};
use super::rules::Verdict;
use crate::elevation::cache::write_atomic;
use crate::models_3d::published::DEADLINE;
use crate::models_3d::published::{current, now_secs, time_of, untimely, Api, Kind, Summary};
use once_cell::sync::Lazy;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

const SEED: &str = include_str!("../../../assets/model_catalogue.json");
/// The list format this build reads and its bake writes.
pub const LIST_VERSION: u64 = 3;
/// Where the bake's list is published: a branch of the repository, until the project hosts it.
const LIST_URL: &str =
    "https://raw.githubusercontent.com/louis-e/arnis/model-catalogue-data/model_catalogue.json";
const FILE: &str = "list.json";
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

    fn untimely(&self, now: u64) -> Option<&'static str> {
        untimely(&self.as_of, now)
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

fn summary(raw: &str) -> Summary {
    let list = Judged::read(raw);
    Summary {
        fault: list
            .notes
            .first()
            .filter(|_| list.models.is_empty())
            .cloned(),
        count: list.models.len(),
        as_of: list.as_of,
    }
}

/// The catalogue's list among the published lists.
static CATALOGUE: Kind = Kind {
    name: "Catalogue list",
    holds: "models",
    file: FILE,
    note: "list.asked.json",
    lock: "list.lock",
    max_bytes: MAX_LIST_BYTES,
    may_be_empty: false,
    read: summary,
};

fn the_api() -> Api {
    Api {
        url: LIST_URL.to_string(),
        deadline: DEADLINE,
        known: SEED_LIST.models.len(),
        kind: &CATALOGUE,
    }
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
