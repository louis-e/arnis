//! The bake, a developer command the project's scheduled job runs: it reads the catalogue's API,
//! applies the rules, judges each new model file in a child process under a time and a memory
//! limit, and writes the list every run places models from.

use super::client;
use super::index::{Entry, Facts, Record};
use super::list::{Judged, LIST_VERSION};
use super::rules::{self, Seen, Verdict, RULES};
use crate::elevation::cache::write_atomic;
use crate::osm_parser::OsmData;
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const LIST_API: &str = "https://immersivemap.dev/api/models";
/// In the bake's folder: the catalogue as last read, the map elements its models list, the
/// model files, and the list written.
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
/// The project's instance serves 500 km² a request and one request in ten minutes: models are
/// asked for by squares of this side in degrees, this far round them, this long apart.
const SQUARE: f64 = 0.1;
const MARGIN: f64 = 0.02;
const PACE: Duration = Duration::from_secs(605);
/// The longest a child may take over one file, and the most address space it may have.
const JUDGE_TIME: Duration = Duration::from_secs(120);
const JUDGE_MEMORY: u64 = 2 << 30;

/// A map element as a model lists it, a square of the globe it is asked for in, and what
/// answers a request with the text it brought.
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

/// Brings `state` up to the API's list: the whole list while there is none, afterwards what
/// changed since. The list's time moves only with a change, so a day without one writes nothing new.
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

/// The map elements the bake has read, in the shape of an Overpass answer, and the listed ones
/// the map does not hold.
#[derive(Default, Serialize, Deserialize)]
struct Elements {
    elements: Vec<serde_json::Value>,
    #[serde(default)]
    missing: Vec<Element>,
}

fn kind_rank(kind: &str) -> u8 {
    ["node", "way", "relation"]
        .iter()
        .position(|k| *k == kind)
        .map_or(3, |at| at as u8)
}

/// The query for a batch of listed elements in one square, with the ways of the relations and
/// every node.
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

/// Reads into `store` the elements `wanted`, each with the place of its model, that it lacks;
/// how many requests that took, `pace` apart.
fn read_elements(
    store: &mut Elements,
    wanted: &HashMap<Element, (f64, f64)>,
    ask: &dyn Fn(&str) -> Result<String, String>,
    pace: Duration,
) -> Result<usize, String> {
    let key = |e: &serde_json::Value| Some((e["type"].as_str()?.to_string(), e["id"].as_u64()?));
    let mut held: BTreeMap<(u8, u64), serde_json::Value> = BTreeMap::new();
    for e in std::mem::take(&mut store.elements) {
        if let Some((kind, id)) = key(&e) {
            held.insert((kind_rank(&kind), id), e);
        }
    }
    let known: HashSet<&Element> = store.missing.iter().collect();
    let mut lacking: BTreeMap<Square, Vec<Element>> = BTreeMap::new();
    for (w, (lat, lon)) in wanted {
        if !held.contains_key(&(kind_rank(&w.0), w.1)) && !known.contains(w) {
            let square = ((lat / SQUARE).floor() as i32, (lon / SQUARE).floor() as i32);
            lacking.entry(square).or_default().push(w.clone());
        }
    }
    let mut batches: Vec<(Square, Vec<Element>)> = Vec::new();
    for (square, mut listed) in lacking {
        listed.sort_by_key(|(kind, id)| (kind_rank(kind), *id));
        batches.extend(listed.chunks(BATCH).map(|batch| (square, batch.to_vec())));
    }
    let mut asked = 0;
    let mut answer = Ok(());
    for (square, batch) in &batches {
        if asked > 0 {
            std::thread::sleep(pace);
        }
        asked += 1;
        let read = ask(&elements_query(*square, batch)).and_then(|body| {
            let v: serde_json::Value = serde_json::from_str(&body).map_err(|e| e.to_string())?;
            v["elements"]
                .as_array()
                .cloned()
                .ok_or("no elements".to_string())
        });
        let got = match read {
            Ok(got) => got,
            Err(why) => {
                answer = Err(format!("the map elements could not be read ({why})"));
                break;
            }
        };
        for e in got {
            let Some((kind, id)) = key(&e) else { continue };
            // A node met as a way's corner does not replace the same node read with its tags.
            let slot = held.entry((kind_rank(&kind), id));
            let bare = e.get("tags").is_none();
            slot.and_modify(|old| {
                if !bare {
                    *old = e.clone();
                }
            })
            .or_insert(e);
        }
        let absent = batch
            .iter()
            .filter(|(k, i)| !held.contains_key(&(kind_rank(k), *i)));
        store.missing.extend(absent.cloned());
    }
    store.elements = held.into_values().collect();
    store
        .missing
        .sort_by_key(|(kind, id)| (kind_rank(kind), *id));
    store.missing.dedup();
    answer.map(|()| asked)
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

/// `--judge-model-file`: judges the file the job names and leaves the verdict beside the job.
/// Run by the bake as a child, so that a file can end or exhaust this process and nothing else.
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
    /// Address space in bytes; held to on Linux only.
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    memory: u64,
}

/// Starts `child` on the job and waits for its verdict within the limits. A child that is
/// stopped at the time limit, dies or leaves no verdict refuses the file with that as the reason.
fn judge_in_child(mut child: Command, job: &Path, limits: Limits) -> Result<Verdict, String> {
    let refused = |why: String| Ok(Verdict::Refused(why));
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
        // SAFETY: setrlimit is async-signal-safe and touches nothing of this process.
        unsafe {
            child.pre_exec(move || match libc::setrlimit(libc::RLIMIT_AS, &limit) {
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
    match (status, verdict) {
        (Some(status), Some(verdict)) if status.success() => Ok(verdict),
        (None, _) => refused(format!(
            "judging did not finish in {} s",
            limits.time.as_secs()
        )),
        (Some(status), _) => refused(format!("judging broke off ({})", ended(status))),
    }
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

/// How a bake reaches what it reads and starts its children.
pub struct Bake<'a> {
    /// Whether the catalogue, Overpass and model files may be asked for.
    pub online: bool,
    list_url: String,
    get: Ask<'a>,
    overpass: Ask<'a>,
    /// The pause between two requests to Overpass.
    pace: Duration,
    child: Box<dyn Fn(&Path) -> Command + Sync + 'a>,
    limits: Limits,
}

impl Bake<'_> {
    /// The bake as the command runs it: the catalogue's API, the project's Overpass, and this
    /// program as the child.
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
    /// Files judged in this bake, and those among them a child did not get through.
    pub judged: usize,
    pub unfinished: usize,
    pub not_fetched: usize,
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
fn written(as_of: &str, passed: &[(&Record, Facts)], refused: &BTreeMap<String, String>) -> String {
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

/// One bake in `dir`: the catalogue brought up to date, every model without a verdict judged,
/// and the list written. The verdicts of the list already there are kept, so a file is judged once.
pub fn bake(dir: &Path, how: &Bake) -> Result<Baked, String> {
    let mut done = Baked::default();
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
    let open: Vec<&Record> = records
        .iter()
        .filter(|r| !verdicts.contains_key(&r.verdict_key()))
        .collect();

    let elements_path = dir.join(ELEMENTS);
    let wanted: HashMap<Element, (f64, f64)> = open
        .iter()
        .flat_map(|r| r.replaced.iter().map(|e| (e.clone(), (r.lat, r.lon))))
        .collect();
    let mut store: Elements = read_json(ELEMENTS)
        .and_then(|raw| serde_json::from_slice(&raw).ok())
        .unwrap_or_default();
    let had = (store.elements.len(), store.missing.len());
    let asked = match how.online {
        true => read_elements(&mut store, &wanted, &*how.overpass, how.pace),
        false => Ok(0),
    };
    if (store.elements.len(), store.missing.len()) != had || !elements_path.exists() {
        let raw = serde_json::to_vec(&store).map_err(|e| e.to_string())?;
        if !write_atomic(&elements_path, &raw) {
            return Err("the map elements could not be kept".into());
        }
    }
    done.overpass_requests = asked?;
    let data: OsmData = serde_json::to_value(&store)
        .and_then(serde_json::from_value)
        .map_err(|e| e.to_string())?;
    drop(store);
    let seen = rules::survey(&data, open.iter().copied());
    drop(data);

    // A model its buildings' tags rule out is not downloaded; a file at hand is judged all the same.
    let files = dir.join(FILES);
    let mut jobs: Vec<(&Record, PathBuf)> = Vec::new();
    let mut keys = HashSet::new();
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
            if ruled_out || !how.online {
                done.not_fetched += usize::from(!ruled_out);
                continue;
            }
            if let Err(miss) = client::fetch_glb_unhurried(&files, &stand_in) {
                done.not_fetched += 1;
                let title = super::index::shown(&record.title);
                done.said.push(format!("Not fetched \"{title}\": {miss:?}"));
                continue;
            }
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
    let judged: Result<Vec<(String, Verdict)>, String> = pool.install(|| {
        jobs.par_iter()
            .map(|(record, job)| {
                let verdict = judge_in_child(child(job), job, limits);
                let _ = std::fs::remove_file(job);
                Ok((record.verdict_key(), verdict?))
            })
            .collect()
    });
    let _ = std::fs::remove_dir(dir.join("judging"));
    let judged = judged?;
    done.judged = judged.len();
    let unfinished =
        |v: &Verdict| matches!(v, Verdict::Refused(why) if why.starts_with("judging "));
    done.unfinished = judged.iter().filter(|(_, v)| unfinished(v)).count();
    verdicts.extend(judged);

    let mut passed: Vec<(&Record, Facts)> = Vec::new();
    let mut refused: BTreeMap<String, String> = BTreeMap::new();
    for record in &records {
        match verdicts.get(&record.verdict_key()) {
            Some(Verdict::Pass(facts)) => passed.push((record, facts.clone())),
            Some(Verdict::Refused(why)) => {
                refused.insert(record.verdict_key(), why.clone());
            }
            None => {}
        }
    }
    passed.sort_by(|a, b| a.0.id.cmp(&b.0.id));
    (done.passed, done.refused) = (passed.len(), refused.len());
    let text = written(&state.as_of, &passed, &refused);
    if !write_atomic(&dir.join(LIST), text.as_bytes()) {
        return Err("the list could not be written".into());
    }
    Ok(done)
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
                 ({} not got through by a child), {} not fetched, {} Overpass requests",
                done.listed,
                done.passed,
                done.refused,
                done.judged,
                done.unfinished,
                done.not_fetched,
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
