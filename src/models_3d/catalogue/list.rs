//! The catalogue's list of models: baked in as a seed, refreshed from the catalogue's API at
//! most once a day into the cache folder, and read once a run.

use super::client;
use super::index::{static_kind, Facts, Record};
use super::rules::{Verdict, RULES};
use crate::elevation::cache::write_atomic;
use once_cell::sync::Lazy;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

const SEED: &str = include_str!("../../../assets/model_catalogue.json");
/// The seed format this build reads.
const SEED_VERSION: u64 = 3;
const LIST_URL: &str = "https://immersivemap.dev/api/models";
const FILE: &str = "list.json";
const STATE_VERSION: u32 = 1;
/// How long a list is used before the API is asked what changed, and how long after a try
/// that failed.
const FRESH_SECS: u64 = 24 * 3600;
const RETRY_SECS: u64 = 6 * 3600;
/// The whole of a refresh, every page of it, connecting included.
const DEADLINE: Duration = Duration::from_secs(5);
/// Most pages a list may come in, and the most one may hold.
const MAX_PAGES: u32 = 64;
const MAX_PAGE_BYTES: u64 = 16 * 1024 * 1024;
/// Names the list a job's coordinator took, for its pieces to read in place of their own.
pub const HELD_LIST_ENV: &str = "ARNIS_CATALOGUE_LIST";

/// The models of one run, by the OSM elements they replace. Only those whose record holds:
/// the licence is decided here, before anything is downloaded.
#[derive(Default)]
pub struct List {
    pub records: Vec<Record>,
    by_element: HashMap<(&'static str, u64), Vec<usize>>,
}

impl List {
    pub fn of(records: impl IntoIterator<Item = Record>) -> List {
        let mut records: Vec<Record> = records
            .into_iter()
            .filter(|r| r.fault().is_none())
            .collect();
        records.sort_by(|a, b| a.id.cmp(&b.id));
        let mut by_element: HashMap<(&'static str, u64), Vec<usize>> = HashMap::new();
        for (i, r) in records.iter().enumerate() {
            for (kind, id) in &r.replaced {
                if let Some(kind) = static_kind(kind) {
                    by_element.entry((kind, *id)).or_default().push(i);
                }
            }
        }
        List {
            records,
            by_element,
        }
    }

    /// Models that replace this element.
    pub fn models_for(&self, kind: &str, id: u64) -> &[usize] {
        static_kind(kind)
            .and_then(|k| self.by_element.get(&(k, id)))
            .map_or(&[], Vec::as_slice)
    }
}

/// The list baked into this build with the bake's verdicts on its files.
pub struct Seed {
    /// The API's time of the list the bake read.
    pub as_of: String,
    pub records: Vec<Record>,
    /// By [`Record::verdict_key`].
    pub verdicts: HashMap<String, Verdict>,
    /// What was left out in reading it.
    pub notes: Vec<String>,
}

impl Seed {
    /// Reads a seed in whatever state it is: an entry that does not hold is left out and
    /// noted, a seed of another version or none at all reads as empty.
    pub fn read(raw: &str) -> Seed {
        let (mut records, mut verdicts, mut notes) = (Vec::new(), HashMap::new(), Vec::new());
        let mut as_of = String::new();
        match serde_json::from_str::<serde_json::Value>(raw) {
            Err(e) => notes.push(format!("it is not a list ({e})")),
            Ok(seed) if seed["version"].as_u64() != Some(SEED_VERSION) => notes.push(format!(
                "it is version {}, and this build reads {SEED_VERSION}",
                seed["version"]
            )),
            Ok(mut seed) => {
                as_of = seed["as_of"].as_str().unwrap_or_default().to_string();
                let judged = seed["rules"].as_u64() == Some(u64::from(RULES));
                if !judged {
                    notes.push("its verdicts were reached under other rules".to_string());
                }
                let items = seed["models"].as_array_mut().map(std::mem::take);
                for item in items.unwrap_or_default() {
                    let id = item["id"].as_str().unwrap_or("an entry").to_string();
                    let read = serde_json::from_value::<Record>(item.clone())
                        .map_err(|e| e.to_string())
                        .and_then(|r| r.fault().map_or(Ok(r), |f| Err(f.to_string())))
                        .and_then(|r| {
                            let facts = serde_json::from_value::<Facts>(item);
                            Ok((r, facts.map_err(|e| e.to_string())?))
                        });
                    match read {
                        Ok((r, facts)) => {
                            if judged {
                                verdicts.insert(r.verdict_key(), Verdict::Pass(facts));
                            }
                            records.push(r);
                        }
                        Err(why) => notes.push(format!("{id}: {why}")),
                    }
                }
                let refused = seed["refused"].as_object_mut().map(std::mem::take);
                for (key, why) in refused.unwrap_or_default().into_iter().filter(|_| judged) {
                    let why = why.as_str().unwrap_or_default().to_string();
                    verdicts.entry(key).or_insert(Verdict::Refused(why));
                }
            }
        }
        Seed {
            as_of,
            records,
            verdicts,
            notes,
        }
    }

    /// The one line a run says about what `read` left out, if anything.
    fn said(&self) -> Option<String> {
        let first = self.notes.first()?;
        Some(if self.records.is_empty() {
            format!("Built-in catalogue list not used: {first}")
        } else {
            let n = self.notes.len();
            format!("Built-in catalogue list: {n} left out, the first {first}")
        })
    }
}

pub static SEED_LIST: Lazy<Seed> = Lazy::new(|| {
    let seed = Seed::read(SEED);
    if let Some(line) = seed.said() {
        println!("    {line}");
    }
    seed
});

/// The list as last read from the API, as the cache folder keeps it.
#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct State {
    version: u32,
    /// The API's time of the list: what `since` is asked with.
    as_of: String,
    /// Whether every page of the full list has been read.
    complete: bool,
    /// Where a full list broken off goes on, and how many pages of it are in.
    next: Option<String>,
    pages: u32,
    /// Seconds since 1970 of the last try, and whether it failed.
    tried_at: u64,
    failed: bool,
    models: BTreeMap<String, Record>,
}

impl State {
    fn load(dir: &Path) -> State {
        std::fs::read(dir.join(FILE))
            .ok()
            .and_then(|raw| serde_json::from_slice::<State>(&raw).ok())
            .filter(|s| s.version == STATE_VERSION)
            .unwrap_or_default()
    }

    fn save(&self, path: &Path) -> bool {
        serde_json::to_vec(self).is_ok_and(|raw| write_atomic(path, &raw))
    }

    /// Whether this is a whole list no older than the built-in one. The API's times are UTC
    /// in one form, so they order as text.
    fn newer_than(&self, seed: &Seed) -> bool {
        self.complete && self.as_of >= seed.as_of
    }

    /// Whether the API is due a request: never asked, a day after a list, some hours after
    /// a failure, or when the clock has gone back behind the last try.
    fn due(&self, now: u64) -> bool {
        let wait = if self.failed { RETRY_SECS } else { FRESH_SECS };
        self.version != STATE_VERSION || now < self.tried_at || now - self.tried_at >= wait
    }
}

/// Where the list is asked for and under what limits.
struct Api {
    url: String,
    allowed: fn(&str) -> bool,
    deadline: Duration,
    gap: Duration,
}

fn on_the_list(url: &str) -> bool {
    client::on_catalogue_host(url)
        && reqwest::Url::parse(url).is_ok_and(|u| u.path() == "/api/models")
}

fn the_api() -> Api {
    Api {
        url: LIST_URL.to_string(),
        allowed: on_the_list,
        deadline: DEADLINE,
        gap: Duration::from_millis(500),
    }
}

struct Page {
    as_of: String,
    models: Vec<Record>,
    removed: Vec<String>,
    next: Option<String>,
}

fn page(url: &str, api: &Api, deadline: Instant) -> Result<Page, String> {
    if !(api.allowed)(url) {
        return Err("a page is not at the catalogue's address".into());
    }
    let text = client::get_text(url, deadline, MAX_PAGE_BYTES, api.gap)?;
    let v: serde_json::Value = serde_json::from_str(&text).map_err(|_| "not a list")?;
    let (Some(as_of), Some(models)) = (v["asOf"].as_str(), v["models"].as_array()) else {
        return Err("not a list".into());
    };
    let removed = v["removed"].as_array().map(|r| r.as_slice());
    let gone = |r: &serde_json::Value| r.as_str().or(r["id"].as_str()).map(str::to_string);
    let next = match &v["next"] {
        serde_json::Value::Null => None,
        serde_json::Value::String(next) => Some(next.clone()),
        _ => return Err("not a list".into()),
    };
    Ok(Page {
        as_of: as_of.to_string(),
        // An entry this build cannot read is left out; the rest of the page stands.
        models: models.iter().filter_map(Record::from_api).collect(),
        removed: removed
            .unwrap_or_default()
            .iter()
            .filter_map(gone)
            .collect(),
        next,
    })
}

/// What a refresh brought.
#[derive(Debug, Default, PartialEq)]
struct Change {
    full: bool,
    changed: usize,
    removed: usize,
}

/// Asks the API once: for the whole list while there is none, going on where an earlier try
/// broke off, and afterwards for what changed since. A failure leaves a whole list as it was.
fn refresh(state: &mut State, api: &Api, now: u64) -> Result<Change, String> {
    let deadline = Instant::now() + api.deadline;
    state.version = STATE_VERSION;
    state.tried_at = now;
    state.failed = true;
    let mut change = Change {
        full: !state.complete,
        ..Change::default()
    };
    if state.complete {
        let since = reqwest::Url::parse_with_params(&api.url, [("since", &state.as_of)]);
        let mut url = since.map_err(|e| e.to_string())?.to_string();
        let (mut as_of, mut models, mut removed) = (None, Vec::new(), Vec::new());
        for _ in 0..MAX_PAGES {
            let p = page(&url, api, deadline)?;
            as_of.get_or_insert(p.as_of);
            models.extend(p.models);
            removed.extend(p.removed);
            match p.next {
                Some(next) => url = next,
                None => {
                    for m in models {
                        change.changed += usize::from(state.models.get(&m.id) != Some(&m));
                        state.models.insert(m.id.clone(), m);
                    }
                    for id in removed {
                        change.removed += usize::from(state.models.remove(&id).is_some());
                    }
                    state.as_of = as_of.unwrap_or_default();
                    state.failed = false;
                    return Ok(change);
                }
            }
        }
        return Err("its pages do not end".into());
    }
    if state.next.is_none() || state.pages >= MAX_PAGES {
        (state.next, state.pages) = (None, 0);
        state.models.clear();
    }
    loop {
        if state.pages >= MAX_PAGES {
            return Err("its pages do not end".into());
        }
        let url = state.next.clone().unwrap_or_else(|| api.url.clone());
        let p = page(&url, api, deadline)?;
        if state.pages == 0 {
            state.as_of = p.as_of;
        }
        state.pages += 1;
        change.changed += p.models.len();
        state
            .models
            .extend(p.models.into_iter().map(|m| (m.id.clone(), m)));
        state.next = p.next;
        if state.next.is_none() {
            (state.complete, state.failed, state.pages) = (true, false, 0);
            return Ok(change);
        }
    }
}

/// Held while one process asks the API, so that several started together ask once.
fn asking(dir: &Path, wait: Duration) -> Option<std::fs::File> {
    use fs2::FileExt;
    std::fs::create_dir_all(dir).ok()?;
    let lock = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(dir.join("list.lock"))
        .ok()?;
    let until = Instant::now() + wait;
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

fn hours(secs: u64) -> String {
    match secs / 3600 {
        1 => "1 hour".to_string(),
        h => format!("{h} hours"),
    }
}

/// The state of the list in `dir` after at most one request to the API, and the line a run
/// says about it: none when nothing was asked.
fn current(dir: &Path, api: &Api, now: u64, online: bool) -> (State, Option<String>) {
    let state = State::load(dir);
    if !online || !state.due(now) {
        return (state, None);
    }
    // Another process may be asking: its answer is waited for and read.
    let Some(_asking) = asking(dir, api.deadline + Duration::from_secs(1)) else {
        return (State::load(dir), None);
    };
    let mut state = State::load(dir);
    if !state.due(now) {
        return (state, None);
    }
    let line = match refresh(&mut state, api, now) {
        Ok(change) if change.full => format!(
            "Catalogue list read: {} models as of {}",
            state.models.len(),
            state.as_of
        ),
        Ok(change) => format!(
            "Catalogue list as of {}: {} changed, {} removed",
            state.as_of, change.changed, change.removed
        ),
        Err(why) => format!(
            "Catalogue list not refreshed ({why}): using {}; asked again in {}",
            if state.newer_than(&SEED_LIST) {
                format!("the list of {}", state.as_of)
            } else {
                "the built-in list".to_string()
            },
            hours(RETRY_SECS)
        ),
    };
    state.save(&dir.join(FILE));
    (state, Some(line))
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// The newer of the list on disk and the built-in one, which a later release brings.
fn newest(state: State, seed: &Seed) -> List {
    if state.newer_than(seed) {
        List::of(state.models.into_values())
    } else {
        List::of(seed.records.iter().cloned())
    }
}

fn list_of(state: State) -> List {
    newest(state, &SEED_LIST)
}

/// The list a job's coordinator took, when this is one of its pieces.
fn held() -> Option<PathBuf> {
    std::env::var_os(HELD_LIST_ENV)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

fn read_held(path: &Path) -> List {
    let state = std::fs::read(path)
        .ok()
        .and_then(|raw| serde_json::from_slice::<State>(&raw).ok());
    // The coordinator chose between its list and the built-in one; a piece takes what it holds.
    match state {
        Some(state) => List::of(state.models.into_values()),
        None => {
            println!("    The job's catalogue list could not be read: using the built-in list");
            List::of(SEED_LIST.records.iter().cloned())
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
        // No test asks the catalogue or reads this machine's cache.
        None if cfg!(test) => list_of(State::default()),
        None => {
            let online = !crate::net::offline_mode();
            let (state, line) = current(&client::cache_root(), &the_api(), now_secs(), online);
            if let Some(line) = line {
                println!("    {line}");
            }
            list_of(state)
        }
    });
    *taken = Some((run, list.clone()));
    list
}

/// Takes this run's list on a thread of its own, so that asking the API falls into the time the
/// map data downloads; whoever needs the list first waits for it.
pub fn read_list_meanwhile() {
    std::thread::spawn(snapshot);
}

/// Writes this run's list into `job_dir` for the pieces of its job, unless an earlier run of
/// the job did: a job resumed builds on with the list it began with. The variable to hand them.
pub fn hold_for_pieces(job_dir: &Path) -> Option<(&'static str, String)> {
    let path = job_dir.join("catalogue_list.json");
    if !path.exists() && !hold(&snapshot(), &path) {
        return None;
    }
    Some((HELD_LIST_ENV, path.to_string_lossy().into_owned()))
}

fn hold(list: &List, path: &Path) -> bool {
    let state = State {
        version: STATE_VERSION,
        complete: true,
        models: list
            .records
            .iter()
            .map(|r| (r.id.clone(), r.clone()))
            .collect(),
        ..State::default()
    };
    state.save(path)
}

#[cfg(test)]
mod tests;
