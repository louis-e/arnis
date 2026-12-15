//! The bake, run by the project's scheduled job: judges each new catalogue file in a child process and writes the list runs place models from.

use super::client;
use super::index::{Entry, Facts, Record};
use super::list::{in_the_form_read, Judged, LIST_VERSION};
use super::rules::{self, Seen, Verdict, RULES};
use crate::elevation::cache::write_atomic;
use crate::osm_parser::OsmData;
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant, SystemTime};

const LIST_API: &str = "https://immersivemap.dev/api/models";
/// The bake's folder: the catalogue as last read, the map elements, the model files, the list.
const CATALOGUE: &str = "catalogue.json";
const ELEMENTS: &str = "elements.json";
const FILES: &str = "files";
const LIST: &str = "model_catalogue.json";
/// Most pages the catalogue's list may come in, the most one may hold, and the time for all.
const MAX_PAGES: usize = 64;
const MAX_PAGE_BYTES: u64 = 16 * 1024 * 1024;
const LIST_TIME: Duration = Duration::from_secs(300);
/// Listed elements asked of Overpass in one request, whose address must stay short.
const BATCH: usize = 300;
/// Side in degrees of the squares models are asked for by, and the margin round one: under the 500 km² the project's instance serves.
const SQUARE: f64 = 0.1;
const MARGIN: f64 = 0.02;
/// The pause between two requests to Overpass, and the most requests in one bake.
const PACE: Duration = Duration::from_secs(10);
const MAX_REQUESTS: usize = 12;
/// Bakes in which a square's request may fail before the models waiting on it are refused, and with what.
const SQUARE_TRIES: u32 = 5;
const UNREAD: &str = "its map elements could not be read in five tries";
/// How long a bake starts new downloads and children; what is left waits for the next.
const BAKE_TIME: Duration = Duration::from_secs(40 * 60);
/// How long an element the map lacked is not asked for again, in seconds.
const ABSENT_SECS: u64 = 7 * 24 * 3600;
/// The longest a child may take over one file, and the most memory of its own it may have.
const JUDGE_TIME: Duration = Duration::from_secs(120);
const JUDGE_MEMORY: u64 = 2 << 30;
/// Bakes in which a file whose judging came to no verdict is judged, before that stands.
const TRIES: u32 = 3;
/// Downloads that may fail one after the other before a bake stops downloading.
const FAILED_DOWNLOADS: usize = 3;
/// Most characters of a title or a credit in the list, and most bytes of the list.
const TEXT: usize = 300;
const MAX_LIST_BYTES: usize = 4 * 1024 * 1024;

/// A map element as a model lists it, a square of the globe, and what answers a request.
type Element = (String, u64);
type Square = (i32, i32);
type Ask<'a> = Box<dyn Fn(&str) -> Result<String, String> + 'a>;

/// The catalogue as the API last gave it, by model id.
#[derive(Debug, Default, PartialEq, Serialize, Deserialize)]
struct Catalogue {
    /// The API's time of the list: what `since` is asked with.
    #[serde(rename = "asOf")]
    as_of: String,
    models: BTreeMap<String, serde_json::Value>,
}

struct Page {
    as_of: String,
    models: Vec<serde_json::Value>,
    removed: Vec<String>,
    next: Option<String>,
}

fn page(text: &str) -> Result<Page, String> {
    let v: serde_json::Value = serde_json::from_str(text).map_err(|_| "not a list")?;
    let (Some(as_of), Some(models)) = (v["asOf"].as_str(), v["models"].as_array()) else {
        return Err("not a list".into());
    };
    let gone = |r: &serde_json::Value| r.as_str().or(r["id"].as_str()).map(str::to_string);
    let removed = v["removed"].as_array().map(|r| r.as_slice());
    let next = match &v["next"] {
        serde_json::Value::Null => None,
        serde_json::Value::String(next) => Some(next.clone()),
        _ => return Err("not a list".into()),
    };
    Ok(Page {
        as_of: as_of.to_string(),
        models: models.clone(),
        removed: removed
            .unwrap_or_default()
            .iter()
            .filter_map(gone)
            .collect(),
        next,
    })
}

/// An address of the catalogue's list on its own host.
fn on_the_list(url: &str) -> bool {
    client::on_catalogue_host(url)
        && reqwest::Url::parse(url).is_ok_and(|u| u.path() == "/api/models")
}

/// Every page from `url` on: the first page's time, the models, the ids removed.
fn pages(
    url: String,
    get: &dyn Fn(&str) -> Result<String, String>,
) -> Result<(String, Vec<serde_json::Value>, Vec<String>), String> {
    let (mut as_of, mut models, mut removed) = (None, Vec::new(), Vec::new());
    let (mut next, mut read) = (Some(url), 0);
    while let Some(url) = next {
        if read == MAX_PAGES {
            return Err("its pages do not end".into());
        }
        read += 1;
        let p = page(&get(&url)?)?;
        as_of.get_or_insert(p.as_of);
        models.extend(p.models);
        removed.extend(p.removed);
        next = p.next;
    }
    Ok((as_of.unwrap_or_default(), models, removed))
}

/// Brings `state` up to the API's list: whole while there is none, then by what changed; its time moves only with a change.
fn read_catalogue(
    state: &mut Catalogue,
    url: &str,
    get: &dyn Fn(&str) -> Result<String, String>,
) -> Result<String, String> {
    let id = |m: &serde_json::Value| m["id"].as_str().map(str::to_string);
    if state.models.is_empty() {
        let (as_of, models, _) = pages(url.to_string(), get)?;
        state.models = models
            .into_iter()
            .filter_map(|m| Some((id(&m)?, m)))
            .collect();
        state.as_of = as_of;
        return Ok(format!("{} models read", state.models.len()));
    }
    let since = reqwest::Url::parse_with_params(url, [("since", &state.as_of)]);
    let (as_of, models, removed) = pages(since.map_err(|e| e.to_string())?.to_string(), get)?;
    let (mut changed, mut gone) = (0, 0);
    for id in removed {
        gone += usize::from(state.models.remove(&id).is_some());
    }
    for (id, m) in models.into_iter().filter_map(|m| Some((id(&m)?, m))) {
        if state.models.get(&id) != Some(&m) {
            changed += 1;
            state.models.insert(id, m);
        }
    }
    if changed + gone > 0 {
        state.as_of = as_of;
    }
    Ok(format!("{changed} changed, {gone} removed"))
}

/// The map elements read so far, as an Overpass answer holds them, and what the map lacked.
#[derive(Default, Serialize, Deserialize)]
struct Elements {
    elements: Vec<serde_json::Value>,
    /// By model id: when its elements were asked for, and those of them the map did not hold.
    #[serde(default)]
    absent: BTreeMap<String, (u64, Vec<Element>)>,
    /// By square: the bakes in a row whose request for it failed.
    #[serde(default)]
    failed: BTreeMap<String, u32>,
}

fn kind_rank(kind: &str) -> u8 {
    ["node", "way", "relation"]
        .iter()
        .position(|k| *k == kind)
        .map_or(3, |at| at as u8)
}

fn element_key(e: &serde_json::Value) -> Option<(u8, u64)> {
    Some((kind_rank(e["type"].as_str()?), e["id"].as_u64()?))
}

impl Elements {
    fn held(&self) -> HashSet<(u8, u64)> {
        self.elements.iter().filter_map(element_key).collect()
    }

    /// The elements `record` lists that are neither held nor known to be absent for it.
    fn lacking(&self, held: &HashSet<(u8, u64)>, record: &Record) -> Vec<Element> {
        let absent = self.absent.get(&record.id).map(|(_, absent)| absent);
        let known = |e: &Element| absent.is_some_and(|a| a.contains(e));
        let lacks = |e: &&Element| !held.contains(&(kind_rank(&e.0), e.1)) && !known(e);
        record.replaced.iter().filter(lacks).cloned().collect()
    }
}

/// The query for a batch of listed elements in one square, with the relations' ways and every node.
fn elements_query(square: Square, batch: &[Element]) -> String {
    let of = |kind: &str| {
        let ids = batch.iter().filter(|(k, _)| k == kind);
        let ids: Vec<String> = ids.map(|(_, i)| i.to_string()).collect();
        match ids.is_empty() {
            true => String::new(),
            false => format!("{kind}(id:{});", ids.join(",")),
        }
    };
    let edge = |cell: i32, side: f64| f64::from(cell) * SQUARE + side * (SQUARE + MARGIN);
    format!(
        "[out:json][timeout:120][bbox:{:.2},{:.2},{:.2},{:.2}];({}{}{})->.listed;\
         (way(r.listed);)->.members;(node(w.members);node(w.listed);)->.nodes;\
         .listed out body;.members out body;.nodes out skel qt;",
        edge(square.0, 0.0) - MARGIN,
        edge(square.1, 0.0) - MARGIN,
        edge(square.0, 1.0),
        edge(square.1, 1.0),
        of("node"),
        of("way"),
        of("relation")
    )
}

/// Asks for the elements `open` records lack, `pace` apart: the requests made, why the asking stopped early, and the models given up on.
fn read_elements(
    store: &mut Elements,
    open: &[&Record],
    ask: &dyn Fn(&str) -> Result<String, String>,
    pace: Duration,
    now: u64,
) -> (usize, Option<String>, Vec<String>) {
    // An absence is one record's, and is asked about again after a week.
    store
        .absent
        .retain(|_, (since, _)| *since <= now && now - *since < ABSENT_SECS);
    let mut held: BTreeMap<(u8, u64), serde_json::Value> = BTreeMap::new();
    for e in std::mem::take(&mut store.elements) {
        if let Some(key) = element_key(&e) {
            held.insert(key, e);
        }
    }
    let have: HashSet<(u8, u64)> = held.keys().copied().collect();
    type Asked<'a> = BTreeMap<(u8, u64), (Element, Vec<&'a str>)>;
    let mut lacking: BTreeMap<Square, Asked> = BTreeMap::new();
    for record in open {
        let square = (
            (record.lat / SQUARE).floor() as i32,
            (record.lon / SQUARE).floor() as i32,
        );
        for e in store.lacking(&have, record) {
            let asked = lacking.entry(square).or_default();
            let slot = asked.entry((kind_rank(&e.0), e.1));
            slot.or_insert((e, Vec::new())).1.push(&record.id);
        }
    }
    // A square whose request failed goes behind the others, so one bad record holds up its own square only.
    let name = |square: &Square| format!("{},{}", square.0, square.1);
    let failures = |store: &Elements, square: &Square| store.failed.get(&name(square)).copied();
    let mut order: Vec<(u32, Square)> = lacking
        .keys()
        .map(|square| (failures(store, square).unwrap_or(0), *square))
        .collect();
    order.sort();
    store
        .failed
        .retain(|square, _| order.iter().any(|(_, s)| name(s) == *square));
    let (mut asked, mut stopped, mut given_up) = (0, None, Vec::new());
    'squares: for (failed, square) in &order {
        let listed: Vec<&(Element, Vec<&str>)> = lacking[square].values().collect();
        if *failed >= SQUARE_TRIES {
            let askers = listed.iter().flat_map(|(_, askers)| askers.iter());
            given_up.extend(askers.map(|id| id.to_string()));
            store.failed.remove(&name(square));
            continue;
        }
        for batch in listed.chunks(BATCH) {
            if asked == MAX_REQUESTS {
                break 'squares;
            }
            if asked > 0 {
                std::thread::sleep(pace);
            }
            asked += 1;
            let ids: Vec<Element> = batch.iter().map(|(e, _)| e.clone()).collect();
            let read = ask(&elements_query(*square, &ids)).and_then(|body| {
                let v: serde_json::Value =
                    serde_json::from_str(&body).map_err(|e| e.to_string())?;
                let elements = v["elements"].as_array().cloned();
                elements.ok_or("no elements".to_string())
            });
            let got = match read {
                Ok(got) => got,
                Err(why) => {
                    *store.failed.entry(name(square)).or_default() += 1;
                    stopped = Some(why);
                    break 'squares;
                }
            };
            for e in got {
                let Some(key) = element_key(&e) else { continue };
                // A node met as a way's corner does not replace the same node read with its tags.
                let bare = e.get("tags").is_none();
                let slot = held.entry(key).and_modify(|old| {
                    if !bare {
                        *old = e.clone();
                    }
                });
                slot.or_insert(e);
            }
            for (e, askers) in batch {
                if held.contains_key(&(kind_rank(&e.0), e.1)) {
                    continue;
                }
                for id in askers {
                    let (since, absent) = store.absent.entry(id.to_string()).or_default();
                    *since = now;
                    absent.push(e.clone());
                    absent.sort();
                    absent.dedup();
                }
            }
        }
        store.failed.remove(&name(square));
    }
    store.elements = held.into_values().collect();
    given_up.sort();
    given_up.dedup();
    (asked, stopped, given_up)
}

/// What the child reads: the model, its file, and the map elements to judge it against.
#[derive(Serialize, Deserialize)]
struct Job {
    record: Record,
    glb: PathBuf,
    elements: PathBuf,
}

fn verdict_path(job: &Path) -> PathBuf {
    job.with_extension("verdict")
}

/// What the map elements hold of the record's buildings; nothing when they hold none.
fn seen_of(seen: &HashMap<String, Seen>, record: &Record) -> Seen {
    seen.get(&record.id).cloned().unwrap_or_default()
}

/// `--judge-model-file`, the bake's child: judges the file the job names and leaves the verdict beside the job.
pub fn judge_file(job: &Path) -> Result<(), String> {
    let read = |path: &Path| std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()));
    let Job {
        record,
        glb,
        elements,
    } = serde_json::from_slice(&read(job)?).map_err(|e| e.to_string())?;
    let glb = read(&glb)?;
    #[cfg(test)]
    tests::played(&glb);
    let data: OsmData = serde_json::from_slice(&read(&elements)?).map_err(|e| e.to_string())?;
    let seen = seen_of(&rules::survey(&data, std::iter::once(&record)), &record);
    let judge = || rules::verdict(&record, &seen, &glb);
    let verdict = std::panic::catch_unwind(std::panic::AssertUnwindSafe(judge))
        .unwrap_or_else(|_| Verdict::Refused("it could not be measured".into()));
    let raw = serde_json::to_vec(&verdict).map_err(|e| e.to_string())?;
    match write_atomic(&verdict_path(job), &raw) {
        true => Ok(()),
        false => Err("the verdict could not be written".into()),
    }
}

/// What a child may take.
#[derive(Clone, Copy)]
struct Limits {
    time: Duration,
    /// Bytes of memory of its own; held to on Linux only.
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    memory: u64,
}

/// The child's verdict on the job within the limits; the inner `Err` says why it came to none.
fn judge_in_child(
    mut child: Command,
    job: &Path,
    limits: Limits,
) -> Result<Result<Verdict, String>, String> {
    let _ = std::fs::remove_file(verdict_path(job));
    child
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::process::CommandExt;
        let most = limits.memory as libc::rlim_t;
        let limit = libc::rlimit {
            rlim_cur: most,
            rlim_max: most,
        };
        // The data limit, not the address space: what an allocator reserves is not memory.
        // SAFETY: setrlimit is async-signal-safe and touches nothing of this process.
        unsafe {
            child.pre_exec(move || match libc::setrlimit(libc::RLIMIT_DATA, &limit) {
                0 => Ok(()),
                _ => Err(std::io::Error::last_os_error()),
            });
        }
    }
    let mut running = child
        .spawn()
        .map_err(|e| format!("a child could not be started ({e})"))?;
    let end = Instant::now() + limits.time;
    let status = loop {
        match running.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) if Instant::now() < end => std::thread::sleep(Duration::from_millis(20)),
            _ => {
                let _ = running.kill();
                let _ = running.wait();
                break None;
            }
        }
    };
    let verdict = std::fs::read(verdict_path(job))
        .ok()
        .and_then(|raw| serde_json::from_slice::<Verdict>(&raw).ok());
    let _ = std::fs::remove_file(verdict_path(job));
    Ok(match (status, verdict) {
        (Some(status), Some(verdict)) if status.success() => Ok(verdict),
        (None, _) => Err(format!(
            "judging did not finish in {} s",
            limits.time.as_secs()
        )),
        (Some(status), _) => Err(format!("judging broke off ({})", ended(status))),
    })
}

fn ended(status: std::process::ExitStatus) -> String {
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        if let Some(signal) = status.signal() {
            return format!("signal {signal}");
        }
    }
    match status.code() {
        Some(code) => format!("exit code {code}"),
        None => "no exit code".into(),
    }
}

/// Which try a refusal for a judging without verdict was, if it is one.
fn tried(why: &str) -> Option<u32> {
    let (_, tries) = why.strip_prefix("judging ")?.rsplit_once(", try ")?;
    tries.split(' ').next()?.parse().ok()
}

/// How a bake reaches what it reads and starts its children.
pub struct Bake<'a> {
    /// Whether the catalogue, Overpass and model files may be asked for.
    pub online: bool,
    list_url: String,
    get: Ask<'a>,
    overpass: Ask<'a>,
    /// The pause between two requests to Overpass.
    pace: Duration,
    /// How long the bake starts new downloads and children.
    time: Duration,
    child: Box<dyn Fn(&Path) -> Command + Sync + 'a>,
    limits: Limits,
}

impl Bake<'_> {
    /// The bake as the command runs it: the catalogue's API, the Overpass a run asks, this program as the child.
    pub fn real(online: bool) -> Result<Bake<'static>, String> {
        let program = std::env::current_exe().map_err(|e| e.to_string())?;
        let end = Instant::now() + LIST_TIME;
        Ok(Bake {
            online,
            list_url: LIST_API.to_string(),
            get: Box::new(move |url| match on_the_list(url) {
                true => client::get_text(url, end, MAX_PAGE_BYTES, Duration::from_millis(500)),
                false => Err("a page is not at the catalogue's address".into()),
            }),
            overpass: Box::new(|query| crate::retrieve_data::ask_overpass(query, 180)),
            pace: PACE,
            time: BAKE_TIME,
            child: Box::new(move |job| {
                let mut child = Command::new(&program);
                child.arg("--judge-model-file").arg(job);
                child
            }),
            limits: Limits {
                time: JUDGE_TIME,
                memory: JUDGE_MEMORY,
            },
        })
    }
}

/// What a bake did, for its one line of output.
#[derive(Debug, Default, PartialEq)]
pub struct Baked {
    pub listed: usize,
    pub passed: usize,
    pub refused: usize,
    /// Files judged in this bake, and those among them a child came to no verdict on.
    pub judged: usize,
    pub unfinished: usize,
    pub not_fetched: usize,
    /// Models left for a later bake: their map elements are not read yet.
    pub waiting: usize,
    /// Files left for a later bake: this one had run its time.
    pub late: usize,
    pub overpass_requests: usize,
    pub said: Vec<String>,
}

#[derive(Serialize)]
struct Listed<'a> {
    #[serde(flatten)]
    record: &'a Record,
    #[serde(flatten)]
    facts: &'a Facts,
}

/// A value as one line of JSON.
fn line<T: Serialize + ?Sized>(value: &T) -> String {
    serde_json::to_string(value).unwrap_or_default()
}

/// The list as text: a model and a refusal to a line, in the order of their ids and keys.
fn written(as_of: &str, passed: &[(Record, Facts)], refused: &BTreeMap<String, String>) -> String {
    let models: Vec<String> = passed
        .iter()
        .map(|(record, facts)| line(&Listed { record, facts }))
        .collect();
    let refusals: Vec<String> = refused
        .iter()
        .map(|(key, why)| format!("{}:{}", line(key), line(why)))
        .collect();
    format!(
        "{{\"version\":{LIST_VERSION},\"rules\":{RULES},\"source\":{},\"as_of\":{},\"models\":[\n{}\n],\"refused\":{{\n{}\n}}}}\n",
        line(LIST_API),
        line(as_of),
        models.join(",\n"),
        refusals.join(",\n")
    )
}

fn now_secs() -> u64 {
    let now = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH);
    now.map_or(0, |d| d.as_secs())
}

/// One bake in `dir`: the catalogue brought up to date, every model without a verdict judged, the list written.
pub fn bake(dir: &Path, how: &Bake) -> Result<Baked, String> {
    let mut done = Baked::default();
    let end = Instant::now() + how.time;
    let read_json = |name: &str| std::fs::read(dir.join(name)).ok();
    let mut state: Catalogue = read_json(CATALOGUE)
        .and_then(|raw| serde_json::from_slice(&raw).ok())
        .unwrap_or_default();
    if how.online {
        let brought = read_catalogue(&mut state, &how.list_url, &*how.get)
            .map_err(|why| format!("the catalogue's list could not be read ({why})"))?;
        done.said
            .push(format!("Catalogue as of {}: {brought}", state.as_of));
        let raw = serde_json::to_vec(&state).map_err(|e| e.to_string())?;
        if !write_atomic(&dir.join(CATALOGUE), &raw) {
            return Err("the catalogue could not be kept".into());
        }
    }
    if state.models.is_empty() {
        return Err("there is no catalogue to bake from".into());
    }
    let as_of =
        in_the_form_read(&state.as_of).ok_or("the catalogue's time is none a run would read")?;
    let records: Vec<Record> = state
        .models
        .values()
        .filter_map(Record::from_api)
        .filter(|r| r.fault().is_none())
        .collect();
    done.listed = state.models.len();
    let before = read_json(LIST)
        .and_then(|raw| String::from_utf8(raw).ok())
        .map(|text| Judged::read(&text))
        .filter(|list| list.rules == u64::from(RULES));
    let mut verdicts: HashMap<String, Verdict> =
        before.iter().flat_map(|list| list.verdicts()).collect();
    // A judging that came to no verdict is tried again until its last try.
    let tries = |verdicts: &HashMap<String, Verdict>, key: &str| match verdicts.get(key) {
        Some(Verdict::Refused(why)) => tried(why).unwrap_or(TRIES),
        Some(Verdict::Pass(_)) => TRIES,
        None => 0,
    };
    let open: Vec<&Record> = records
        .iter()
        .filter(|r| tries(&verdicts, &r.verdict_key()) < TRIES)
        .collect();

    let elements_path = dir.join(ELEMENTS);
    let mut store: Elements = read_json(ELEMENTS)
        .and_then(|raw| serde_json::from_slice(&raw).ok())
        .unwrap_or_default();
    let before_read = serde_json::to_vec(&store).map_err(|e| e.to_string())?;
    if how.online {
        let (asked, stopped, given_up) =
            read_elements(&mut store, &open, &*how.overpass, how.pace, now_secs());
        done.overpass_requests = asked;
        if let Some(why) = stopped {
            done.said
                .push(format!("Map elements: no more asked in this bake ({why})"));
        }
        for record in records.iter().filter(|r| given_up.contains(&r.id)) {
            let title = super::index::shown(&record.title);
            done.said.push(format!("Refused \"{title}\": {UNREAD}"));
            verdicts.insert(record.verdict_key(), Verdict::Refused(UNREAD.into()));
        }
    }
    let raw = serde_json::to_vec(&store).map_err(|e| e.to_string())?;
    if (raw != before_read || !elements_path.exists()) && !write_atomic(&elements_path, &raw) {
        return Err("the map elements could not be kept".into());
    }
    // A model whose elements are not all read waits for a later bake.
    let held = store.held();
    let (open, waiting): (Vec<&Record>, Vec<&Record>) = open
        .into_iter()
        .filter(|r| tries(&verdicts, &r.verdict_key()) < TRIES)
        .partition(|r| store.lacking(&held, r).is_empty());
    done.waiting = waiting.len();
    let data: OsmData = serde_json::from_slice(&raw).map_err(|e| e.to_string())?;
    drop((store, raw));
    let seen = rules::survey(&data, open.iter().copied());
    drop(data);

    // A model its buildings' tags rule out is not downloaded; a file at hand is judged all the same.
    let files = dir.join(FILES);
    let mut jobs: Vec<(&Record, PathBuf)> = Vec::new();
    let (mut keys, mut failed) = (HashSet::new(), 0);
    for record in open {
        // Two models of one file, place and buildings share the verdict.
        if !keys.insert(record.verdict_key()) {
            continue;
        }
        let stand_in = Entry::new(
            record,
            &Facts {
                bounds: [0.0; 6],
                outline: Vec::new(),
                kind: Default::default(),
            },
        );
        if client::held_glb(&files, &stand_in).is_none() {
            let ruled_out = !rules::early(&seen_of(&seen, record), record).is_empty();
            let late = Instant::now() >= end;
            if ruled_out || !how.online || failed >= FAILED_DOWNLOADS || late {
                done.not_fetched += usize::from(!ruled_out);
                continue;
            }
            if let Err(miss) = client::fetch_glb_unhurried(&files, &stand_in) {
                (done.not_fetched, failed) = (done.not_fetched + 1, failed + 1);
                let title = super::index::shown(&record.title);
                done.said.push(format!("Not fetched \"{title}\": {miss:?}"));
                continue;
            }
            failed = 0;
        }
        let job = dir
            .join("judging")
            .join(format!("{}.json", record.verdict_key()));
        let wrote = serde_json::to_vec(&Job {
            record: record.clone(),
            glb: files.join(format!("{}.glb", record.sha256)),
            elements: elements_path.clone(),
        });
        match wrote.map(|raw| write_atomic(&job, &raw)) {
            Ok(true) => jobs.push((record, job)),
            _ => return Err("a job could not be written".into()),
        }
    }
    let workers = std::thread::available_parallelism().map_or(1, |n| n.get() / 2);
    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(workers.clamp(1, 4))
        .build()
        .map_err(|e| e.to_string())?;
    let (child, limits) = (&how.child, how.limits);
    type Judging = Result<Vec<Option<(String, Result<Verdict, String>)>>, String>;
    let judged: Judging = pool.install(|| {
        jobs.par_iter()
            .map(|(record, job)| {
                // Past the bake's time no child is started: the file is judged by the next bake.
                let started = (Instant::now() < end).then(|| child(job));
                let verdict = started.map(|child| judge_in_child(child, job, limits));
                let _ = std::fs::remove_file(job);
                match verdict {
                    Some(verdict) => Ok(Some((record.verdict_key(), verdict?))),
                    None => Ok(None),
                }
            })
            .collect()
    });
    let _ = std::fs::remove_dir(dir.join("judging"));
    let judged = judged?;
    done.late = judged.iter().filter(|j| j.is_none()).count();
    done.judged = judged.len() - done.late;
    for (key, verdict) in judged.into_iter().flatten() {
        let verdict = match verdict {
            // What a child measured is checked as any list entry is.
            Ok(Verdict::Pass(facts)) => match facts.fault() {
                Some(fault) => Verdict::Refused(fault.into()),
                None => Verdict::Pass(facts),
            },
            Ok(refused) => refused,
            Err(why) => {
                done.unfinished += 1;
                let try_now = tries(&verdicts, &key) + 1;
                Verdict::Refused(format!("{why}, try {try_now} of {TRIES}"))
            }
        };
        verdicts.insert(key, verdict);
    }

    let mut passed: Vec<(Record, Facts)> = Vec::new();
    let mut refused: BTreeMap<String, String> = BTreeMap::new();
    let cut = |text: &str| text.chars().take(TEXT).collect::<String>();
    for record in &records {
        match verdicts.get(&record.verdict_key()) {
            Some(Verdict::Pass(facts)) => {
                let listed = Record {
                    title: cut(&record.title),
                    credit: cut(&record.credit),
                    ..record.clone()
                };
                passed.push((listed, facts.clone()));
            }
            Some(Verdict::Refused(why)) => {
                refused.insert(record.verdict_key(), why.clone());
            }
            None => {}
        }
    }
    passed.sort_by(|a, b| a.0.id.cmp(&b.0.id));
    (done.passed, done.refused) = (passed.len(), refused.len());
    kept(dir, &written(&as_of, &passed, &refused))?;
    Ok(done)
}

/// Writes the list, unless it is longer than a run reads.
fn kept(dir: &Path, text: &str) -> Result<(), String> {
    if text.len() > MAX_LIST_BYTES {
        return Err("the list would be longer than a run reads".into());
    }
    match write_atomic(&dir.join(LIST), text.as_bytes()) {
        true => Ok(()),
        false => Err("the list could not be written".into()),
    }
}

/// `--bake-model-catalogue`: one bake in `dir`, said in a few lines; whether it went through.
pub fn run(dir: &Path, online: bool) -> bool {
    let done = Bake::real(online).and_then(|how| bake(dir, &how));
    match done {
        Ok(done) => {
            for line in &done.said {
                println!("{line}");
            }
            println!(
                "Model catalogue baked: {} listed, {} pass, {} files refused; {} files judged now \
                 ({} without a verdict, {} left for the next bake), {} not fetched, {} waiting for map elements, {} Overpass requests",
                done.listed,
                done.passed,
                done.refused,
                done.judged,
                done.unfinished,
                done.late,
                done.not_fetched,
                done.waiting,
                done.overpass_requests
            );
            println!("{}", dir.join(LIST).display());
            true
        }
        Err(why) => {
            eprintln!("Model catalogue not baked: {why}");
            false
        }
    }
}

#[cfg(test)]
mod tests;
