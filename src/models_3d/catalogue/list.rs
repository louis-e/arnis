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
/// How long a list is used before the API is asked again, and how long after a failed try.
const FRESH_SECS: u64 = 24 * 3600;
const RETRY_SECS: u64 = 6 * 3600;
/// The whole of a refresh, every page of it, connecting included.
const DEADLINE: Duration = Duration::from_secs(5);
/// Most pages a list may come in, and the most one may hold.
const MAX_PAGES: u32 = 64;
const MAX_PAGE_BYTES: u64 = 16 * 1024 * 1024;
/// Most models a list may hold and most bytes it may take: forty times today's.
const MAX_RECORDS: usize = 65_536;
const MAX_LIST_BYTES: usize = 64 * 1024 * 1024;
/// How long a full list is updated by its changes before it is read whole again, and how long
/// after a whole list that failed or came too short one is asked for again.
const FULL_AGAIN_SECS: u64 = 30 * 24 * 3600;
const FULL_RETRY_SECS: u64 = 7 * 24 * 3600;
/// Failures in a row after which a full list broken off starts again at its first page.
const CURSOR_TRIES: u32 = 2;
/// Names the list a job's coordinator took, for its pieces to read in place of their own.
pub const HELD_LIST_ENV: &str = "ARNIS_CATALOGUE_LIST";

/// The models of one run whose record holds, by the OSM elements they replace.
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
    /// Reads a seed in whatever state: a bad entry is left out and noted, a bad seed is empty.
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
    /// When the list was last read whole, and how often its stored cursor has failed in a row.
    full_at: u64,
    cursor_failures: u32,
    /// When a whole list last came too short or, read again, failed.
    full_failed_at: u64,
    /// A whole list being read again beside the one in use, as far as it has come.
    #[serde(skip_serializing_if = "Option::is_none")]
    again: Option<Box<State>>,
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
        serde_json::to_vec(self)
            .is_ok_and(|raw| raw.len() <= MAX_LIST_BYTES && write_atomic(path, &raw))
    }

    fn usable(&self) -> usize {
        let usable = self.models.values().filter(|r| r.fault().is_none());
        usable.count()
    }

    /// Whether it holds half as many usable models as `known`: a list, not remains.
    fn holds(&self, known: usize) -> bool {
        self.usable() * 2 >= known
    }

    fn start_over(&mut self) {
        (self.next, self.pages, self.cursor_failures) = (None, 0, 0);
        self.models.clear();
    }

    /// Whether this is a whole list no older than the built-in one (the API's times order as text).
    fn newer_than(&self, seed: &Seed) -> bool {
        self.complete && self.as_of >= seed.as_of
    }

    /// How long after the last try the API is asked again.
    fn wait(&self) -> u64 {
        let short = !self.complete && self.full_failed_at == self.tried_at && self.tried_at != 0;
        match self.failed {
            true if short => FULL_RETRY_SECS,
            true => RETRY_SECS,
            false => FRESH_SECS,
        }
    }

    /// Whether the API is due a request: never asked, a day after a list, some hours after
    /// a failure, or when the clock has gone back behind the last try.
    fn due(&self, now: u64) -> bool {
        self.version != STATE_VERSION || now < self.tried_at || now - self.tried_at >= self.wait()
    }

    /// Whether the list in use is due to be read whole again.
    fn reread_due(&self, now: u64) -> bool {
        let past = |then: u64, wait: u64| now < then || now - then >= wait;
        past(self.full_at, FULL_AGAIN_SECS)
            && (self.full_failed_at == 0 || past(self.full_failed_at, FULL_RETRY_SECS))
    }
}

/// Where the list is asked for and under what limits.
struct Api {
    url: String,
    allowed: fn(&str) -> bool,
    deadline: Duration,
    gap: Duration,
    /// Models the built-in list knows, passed or refused.
    known: usize,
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
        known: SEED_LIST.verdicts.len(),
    }
}

struct Page {
    as_of: String,
    models: Vec<Record>,
    removed: Vec<String>,
    next: Option<String>,
    bytes: usize,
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
    // An entry this build cannot read is left out, and with it what the list held under its id.
    let unread = models.iter().filter(|m| Record::from_api(m).is_none());
    let unread = unread.filter_map(|m| m["id"].as_str().map(str::to_string));
    Ok(Page {
        as_of: as_of.to_string(),
        models: models.iter().filter_map(Record::from_api).collect(),
        removed: removed
            .unwrap_or_default()
            .iter()
            .filter_map(gone)
            .chain(unread)
            .collect(),
        next,
        bytes: text.len(),
    })
}

/// What a refresh brought.
#[derive(Debug, Default, PartialEq)]
struct Change {
    full: bool,
    changed: usize,
    removed: usize,
    /// Why the list was not read whole again when that was due.
    reread: Option<String>,
}

/// Reads a full list on from where `state` stands to its last page.
fn read_on(state: &mut State, api: &Api, deadline: Instant) -> Result<usize, String> {
    let (mut read, mut bytes) = (0, 0);
    loop {
        if state.pages >= MAX_PAGES {
            return Err("its pages do not end".into());
        }
        let url = state.next.clone().unwrap_or_else(|| api.url.clone());
        let p = page(&url, api, deadline)?;
        if state.pages == 0 {
            state.as_of = p.as_of;
        }
        (state.pages, state.cursor_failures) = (state.pages + 1, 0);
        read += p.models.len();
        bytes += p.bytes;
        state
            .models
            .extend(p.models.into_iter().map(|m| (m.id.clone(), m)));
        if state.models.len() > MAX_RECORDS || bytes > MAX_LIST_BYTES {
            return Err("it is too long".into());
        }
        state.next = p.next;
        if state.next.is_none() {
            return Ok(read);
        }
    }
}

/// Asks the API once: for the whole list while there is none, afterwards for what changed and,
/// when that is due, for the whole list again. A failure leaves a whole list as it was.
fn refresh(state: &mut State, api: &Api, now: u64, deadline: Instant) -> Result<Change, String> {
    state.version = STATE_VERSION;
    state.tried_at = now;
    state.failed = true;
    if !state.complete {
        return first_list(state, api, now, deadline);
    }
    let mut change = changes_since(state, api, deadline)?;
    state.failed = false;
    if state.reread_due(now) {
        // In what is left of the refresh's time; the changes are in whatever comes of it.
        match read_again(state, api, now, deadline) {
            Ok(read) => (change.full, change.changed) = (true, read),
            Err(why) => (state.full_failed_at, change.reread) = (now, Some(why)),
        }
    }
    Ok(change)
}

/// The first whole list, which must hold half as many models as the built-in list knows.
fn first_list(state: &mut State, api: &Api, now: u64, deadline: Instant) -> Result<Change, String> {
    if state.next.is_none() || state.pages >= MAX_PAGES {
        state.start_over();
    }
    match read_on(state, api, deadline) {
        Ok(_) if !state.holds(api.known) => {
            state.start_over();
            state.full_failed_at = now;
            Err("it holds too few models".into())
        }
        Ok(read) => {
            (state.complete, state.failed, state.pages) = (true, false, 0);
            state.full_at = now;
            Ok(Change {
                full: true,
                changed: read,
                ..Change::default()
            })
        }
        Err(why) => {
            state.cursor_failures += 1;
            if state.cursor_failures >= CURSOR_TRIES || state.models.len() > MAX_RECORDS {
                state.start_over();
            }
            Err(why)
        }
    }
}

/// What changed and was removed since the list's time, taken into it once every page is read.
fn changes_since(state: &mut State, api: &Api, deadline: Instant) -> Result<Change, String> {
    let since = reqwest::Url::parse_with_params(&api.url, [("since", &state.as_of)]);
    let mut url = since.map_err(|e| e.to_string())?.to_string();
    let (mut as_of, mut models, mut removed, mut bytes) = (None, Vec::new(), Vec::new(), 0);
    for _ in 0..MAX_PAGES {
        let p = page(&url, api, deadline)?;
        as_of.get_or_insert(p.as_of);
        models.extend(p.models);
        removed.extend(p.removed);
        bytes += p.bytes;
        if state.models.len() + models.len() > MAX_RECORDS || bytes > MAX_LIST_BYTES {
            return Err("it is too long".into());
        }
        let Some(next) = p.next else {
            let mut change = Change::default();
            for id in removed {
                change.removed += usize::from(state.models.remove(&id).is_some());
            }
            for m in models {
                change.changed += usize::from(state.models.get(&m.id) != Some(&m));
                state.models.insert(m.id.clone(), m);
            }
            state.as_of = as_of.unwrap_or_default();
            return Ok(change);
        };
        url = next;
    }
    Err("its pages do not end".into())
}

/// Reads the whole list again beside the one in use, on from where an earlier try broke off.
/// The list in use stays unless the new one holds half as many models as it does.
fn read_again(state: &mut State, api: &Api, now: u64, deadline: Instant) -> Result<usize, String> {
    let mut again = state.again.take().map_or_else(State::default, |a| *a);
    if again.next.is_none() || again.pages >= MAX_PAGES {
        again = State::default();
    }
    match read_on(&mut again, api, deadline) {
        Ok(_) if !again.holds(state.usable()) => Err("it holds too few models".into()),
        Ok(read) => {
            (state.as_of, state.models) = (again.as_of, again.models);
            state.full_at = now;
            Ok(read)
        }
        Err(why) => {
            again.cursor_failures += 1;
            if again.cursor_failures < CURSOR_TRIES && again.models.len() <= MAX_RECORDS {
                state.again = Some(Box::new(again));
            }
            Err(why)
        }
    }
}

/// Held while one process asks the API, so that several started together ask once.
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

fn hours(secs: u64) -> String {
    match secs / 3600 {
        1 => "1 hour".to_string(),
        h if h >= 48 => format!("{} days", h / 24),
        h => format!("{h} hours"),
    }
}

/// The list in `dir` after at most one try, and the line a run says about a try.
fn current(dir: &Path, api: &Api, now: u64, online: bool) -> (State, Option<String>) {
    let state = State::load(dir);
    if !online || !state.due(now) {
        return (state, None);
    }
    // Another process may be asking: its answer is waited for, within the same deadline.
    let deadline = Instant::now() + api.deadline;
    let Some(mut asking) = asking(dir, deadline) else {
        return (State::load(dir), None);
    };
    let mut state = State::load(dir);
    if !state.due(now) || unsaved_try(dir, &mut asking, None).is_some_and(|t| !due_after(t, now)) {
        return (state, None);
    }
    let line = match refresh(&mut state, api, now, deadline) {
        Ok(change) if change.full => format!(
            "Catalogue list read: {} models as of {}",
            state.models.len(),
            state.as_of
        ),
        Ok(change) => format!(
            "Catalogue list as of {}: {} changed, {} removed{}",
            state.as_of,
            change.changed,
            change.removed,
            change.reread.map_or(String::new(), |why| format!(
                "; not read whole again ({why}), tried again in {}",
                hours(FULL_RETRY_SECS)
            ))
        ),
        Err(why) => format!(
            "Catalogue list not refreshed ({why}): using {}; asked again in {}",
            if state.newer_than(&SEED_LIST) {
                format!("the list of {}", state.as_of)
            } else {
                "the built-in list".to_string()
            },
            hours(state.wait())
        ),
    };
    if !state.save(&dir.join(FILE)) {
        unsaved_try(dir, &mut asking, Some(now));
    }
    (state, Some(line))
}

fn due_after(tried_at: u64, now: u64) -> bool {
    now < tried_at || now - tried_at >= RETRY_SECS
}

/// When a try's list could not be saved, by the lock file and this process; `note` sets it.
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
