//! Requests for the catalogue: model files kept by checksum, one at a time and never in a run's
//! way, the judged list from where it is published, and the pages of the catalogue's API for the bake.

use crate::elevation::cache::{missing_marker_holds, write_atomic};
use crate::models_3d::catalogue::index::Entry;
use crate::models_3d::{ok_status, read_body, unless_absent, Body, FetchError};
use reqwest::blocking::{Client, ClientBuilder};
use sha2::{Digest, Sha256};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

const CACHE_SUBDIR: &str = "arnis/model_catalogue";
const HOST: &str = "immersivemap.dev";
const MAX_GLB_BYTES: u64 = super::index::MAX_BYTES;
/// Longest wait to connect, for the answer's head, and for any one read of the body.
const STEP_TIMEOUT: Duration = Duration::from_secs(10);
/// A download's whole time: the floor, plus its listed size at the slowest rate accepted.
const BUDGET_FLOOR: Duration = Duration::from_secs(10);
const BUDGET_CEILING: Duration = Duration::from_secs(60);
const SLOWEST_BYTES_PER_SEC: u64 = 100 * 1024;
const MAX_REDIRECTS: usize = 5;
/// Least pause between two requests to the catalogue's host.
const GAP: Duration = Duration::from_millis(500);
/// How long after its first download a run still starts another.
const RUN_ALLOWANCE: Duration = Duration::from_secs(120);

/// Why no model came back. None of these stops a run: the generator builds the buildings.
#[derive(Debug)]
pub enum Miss {
    /// Offline and not in the cache: the buildings are built as mapped and nothing is missed.
    Offline,
    /// The host failed earlier in this run and is not asked again.
    HostDown,
    /// What the address gave is not the file the list names, by size or checksum.
    Changed,
    /// This run has spent its time for downloads; whether it is the first model told so.
    OutOfTime(bool),
    Fetch(FetchError),
}

pub(crate) fn cache_root() -> PathBuf {
    crate::elevation::cache::user_cache_dir()
        .map(|d| d.join(CACHE_SUBDIR))
        .unwrap_or_else(|| PathBuf::from("./.arnis_model_catalogue_cache"))
}

/// The file's name in the cache, its checksum: a model that changes is another file.
fn cache_key(sha256: &str) -> String {
    sha256
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect()
}

/// An address on the catalogue's own host, over TLS.
pub(super) fn on_catalogue_host(url: &str) -> bool {
    reqwest::Url::parse(url)
        .is_ok_and(|u| u.scheme() == "https" && u.host_str() == Some(HOST) && u.port().is_none())
}

/// A file a list names: what a run calls it, its address, and the size and checksum it must have.
pub(in crate::models_3d) struct Listed<'a> {
    pub what: String,
    pub url: &'a str,
    pub sha256: &'a str,
    pub bytes: u64,
}

impl Listed<'_> {
    fn is(&self, bytes: &[u8]) -> bool {
        bytes.len() as u64 == self.bytes && sha256_hex(bytes) == self.sha256
    }
}

fn listed(entry: &Entry) -> Listed<'_> {
    Listed {
        what: format!("catalogue model {}", super::index::shown(&entry.id)),
        url: &entry.url,
        sha256: &entry.sha256,
        bytes: entry.bytes,
    }
}

/// The kind of file a host is asked for.
pub(in crate::models_3d) struct Format {
    /// Its ending in the cache folder.
    pub ext: &'static str,
    /// As a failure names it.
    pub name: &'static str,
    pub is: fn(&[u8]) -> bool,
    pub max_bytes: u64,
}

const GLB: Format = Format {
    ext: "glb",
    name: "GLB",
    is: is_glb,
    max_bytes: MAX_GLB_BYTES,
};

/// A binary glTF 2.0 file whose header length is its own.
fn is_glb(bytes: &[u8]) -> bool {
    bytes.len() >= 12
        && bytes[..4] == *b"glTF"
        && bytes[4..8] == 2u32.to_le_bytes()
        && u32::from_le_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]) as usize == bytes.len()
}

pub(in crate::models_3d) fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// A redirect may stay at the scheme, host and port it started from, a few times.
fn may_follow(previous: &[reqwest::Url], next: &reqwest::Url) -> bool {
    previous.len() < MAX_REDIRECTS
        && previous.first().is_some_and(|start| {
            start.scheme() == next.scheme()
                && start.host_str() == next.host_str()
                && start.port_or_known_default() == next.port_or_known_default()
        })
}

fn client() -> Result<&'static Client, String> {
    static CLIENT: OnceLock<Result<Client, String>> = OnceLock::new();
    CLIENT
        .get_or_init(|| {
            ClientBuilder::new()
                .timeout(STEP_TIMEOUT)
                .connect_timeout(STEP_TIMEOUT)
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

/// The run in which the host last failed. It is left alone for the rest of that run, so the
/// models still to come do not each wait out a timeout of their own.
pub(in crate::models_3d) struct Host {
    failed_in: Mutex<Option<u64>>,
    run: fn() -> u64,
}

static HOST_STATE: Host = Host::new();

impl Host {
    pub(in crate::models_3d) const fn new() -> Host {
        Host {
            failed_in: Mutex::new(None),
            run: crate::net::run_number,
        }
    }

    fn down(&self) -> bool {
        *self.failed_in.lock().unwrap_or_else(|e| e.into_inner()) == Some((self.run)())
    }

    /// Notes the failure; whether it is this run's first, the one the output names.
    fn fail(&self) -> bool {
        let mut failed_in = self.failed_in.lock().unwrap_or_else(|e| e.into_inner());
        let run = Some((self.run)());
        let first = *failed_in != run;
        *failed_in = run;
        first
    }
}

/// Requests of this process to one host take turns, a gap apart.
pub(in crate::models_3d) struct Turns {
    /// Whether a request is under way, and when the last one ended.
    state: Mutex<(bool, Option<Instant>)>,
    freed: Condvar,
    /// A file by which the processes of this machine keep the gap between them too.
    across: Option<fn() -> PathBuf>,
}

static TURNS: Turns = Turns::new();

pub(in crate::models_3d) struct Turn<'a>(&'a Turns);

impl Turns {
    pub(in crate::models_3d) const fn new() -> Turns {
        Turns {
            state: Mutex::new((false, None)),
            freed: Condvar::new(),
            across: None,
        }
    }

    /// Turns kept a gap apart across the processes of this machine as well, by `file`.
    pub(in crate::models_3d) const fn across(file: fn() -> PathBuf) -> Turns {
        Turns {
            state: Mutex::new((false, None)),
            freed: Condvar::new(),
            across: Some(file),
        }
    }

    /// The next turn, if it starts before `until`.
    pub(in crate::models_3d) fn take(&self, gap: Duration, until: Instant) -> Option<Turn<'_>> {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        while state.0 {
            let left = until.checked_duration_since(Instant::now())?;
            state = self
                .freed
                .wait_timeout(state, left)
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
        let start = state.1.map_or_else(Instant::now, |ended| ended + gap);
        if start > until {
            return None;
        }
        state.0 = true;
        drop(state);
        std::thread::sleep(start.saturating_duration_since(Instant::now()));
        let turn = Turn(self);
        match self.across {
            Some(file) if !paced(&file(), gap, until) => None,
            _ => Some(turn),
        }
    }
}

/// Waits out `gap` after the last request any process noted in `path`, noting this one; false past `until`.
fn paced(path: &Path, gap: Duration, until: Instant) -> bool {
    use fs2::FileExt;
    use std::io::{Read, Seek, Write};
    let _ = path.parent().map(fs::create_dir_all);
    let open = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(path);
    // Without the file, or without locks on this disk, only the process's own gap holds.
    let Ok(mut file) = open else {
        return true;
    };
    loop {
        match file.try_lock_exclusive() {
            Ok(()) => break,
            Err(e) if !crate::models_3d::published::contended(&e) => return true,
            Err(_) if Instant::now() >= until => return false,
            Err(_) => std::thread::sleep(Duration::from_millis(10)),
        }
    }
    let now_ms = || {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as u64)
    };
    let mut last = String::new();
    let _ = file.rewind().and_then(|_| file.read_to_string(&mut last));
    let next = (last.trim().parse::<u64>().unwrap_or(0)).saturating_add(gap.as_millis() as u64);
    // A clock that went back waits one gap at most.
    let wait = Duration::from_millis(next.saturating_sub(now_ms())).min(gap);
    if Instant::now() + wait > until {
        return false;
    }
    std::thread::sleep(wait);
    let _ = file.set_len(0);
    let _ = file
        .rewind()
        .and_then(|_| file.write_all(now_ms().to_string().as_bytes()));
    true
}

impl Drop for Turn<'_> {
    fn drop(&mut self) {
        *self.0.state.lock().unwrap_or_else(|e| e.into_inner()) = (false, Some(Instant::now()));
        self.0.freed.notify_one();
    }
}

/// What a run asked of the catalogue's host and took from the cache, for its one line of output.
#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub struct Tally {
    pub requests: usize,
    pub bytes: u64,
    pub cached: usize,
    pub cached_bytes: u64,
}

/// The run, its tally, when its downloads end, and whether a model was told they have.
static RUN: Mutex<(u64, Tally, Option<Instant>, bool)> = Mutex::new((
    0,
    Tally {
        requests: 0,
        bytes: 0,
        cached: 0,
        cached_bytes: 0,
    },
    None,
    false,
));

fn this_run() -> std::sync::MutexGuard<'static, (u64, Tally, Option<Instant>, bool)> {
    let mut run = RUN.lock().unwrap_or_else(|e| e.into_inner());
    let now = crate::net::run_number();
    if run.0 != now {
        *run = (now, Tally::default(), None, false);
    }
    run
}

fn count_request(bytes: u64) {
    let mut run = this_run();
    run.1.requests += 1;
    run.1.bytes += bytes;
}

/// The tally so far, handed out once.
pub(super) fn tally() -> Tally {
    std::mem::take(&mut this_run().1)
}

/// When this run's downloads end: `RUN_ALLOWANCE` after the first one starts.
fn downloads_end() -> Instant {
    *this_run()
        .2
        .get_or_insert_with(|| Instant::now() + RUN_ALLOWANCE)
}

/// What asking for a published list brought.
pub(in crate::models_3d) enum Got {
    /// The list is the one whose tag was sent.
    Same,
    New {
        text: String,
        etag: String,
    },
}

/// The published list at `url` unless it still carries `etag`, `cap` bytes at most, done by `deadline`.
pub(in crate::models_3d) fn get_list(
    url: &str,
    etag: &str,
    deadline: Instant,
    cap: u64,
) -> Result<Got, String> {
    let client = client()?;
    let left = || deadline.saturating_duration_since(Instant::now());
    let _permit = crate::net::request_permit_within(left()).ok_or("no free request slot")?;
    if left().is_zero() {
        return Err("out of time".into());
    }
    let mut request = client.get(url).timeout(left());
    if !etag.is_empty() {
        request = request.header(reqwest::header::IF_NONE_MATCH, etag);
    }
    let resp = request.send().map_err(|e| crate::net::failure_kind(&e))?;
    if resp.status() == reqwest::StatusCode::NOT_MODIFIED {
        return Ok(Got::Same);
    }
    if !resp.status().is_success() {
        return Err(format!("HTTP {}", resp.status().as_u16()));
    }
    let tag = resp.headers().get(reqwest::header::ETAG);
    let etag = tag
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default()
        .to_string();
    match read_body(resp, cap, Some(deadline)) {
        Ok(Body::Whole(bytes)) => {
            let text = String::from_utf8(bytes).map_err(|_| "not text".to_string())?;
            Ok(Got::New { text, etag })
        }
        Ok(Body::TooLong) => Err("too long".into()),
        Ok(Body::TooSlow) => Err("too slow".into()),
        Err(_) if left().is_zero() => Err("too slow".into()),
        Err(_) => Err("broken off".into()),
    }
}

/// One page of the catalogue's API, as text of `cap` bytes at most, done by `deadline`.
pub(super) fn get_text(
    url: &str,
    deadline: Instant,
    cap: u64,
    gap: Duration,
) -> Result<String, String> {
    let client = client()?;
    let left = || deadline.saturating_duration_since(Instant::now());
    let _turn = TURNS.take(gap, deadline).ok_or("no turn in time")?;
    let _permit = crate::net::request_permit_within(left()).ok_or("no free request slot")?;
    if left().is_zero() {
        return Err("out of time".into());
    }
    let resp = client
        .get(url)
        .timeout(left())
        .send()
        .map_err(|e| crate::net::failure_kind(&e))?;
    if !resp.status().is_success() {
        count_request(0);
        return Err(format!("HTTP {}", resp.status().as_u16()));
    }
    let body = read_body(resp, cap, Some(deadline));
    match body {
        Ok(Body::Whole(bytes)) => {
            count_request(bytes.len() as u64);
            String::from_utf8(bytes).map_err(|_| "not text".to_string())
        }
        Ok(Body::TooLong) => Err("too long".into()),
        Ok(Body::TooSlow) => Err("too slow".into()),
        Err(_) if left().is_zero() => Err("too slow".into()),
        Err(_) => Err("broken off".into()),
    }
}

/// How one download is held: where it may go, and how long it may take.
pub(in crate::models_3d) struct Rules<'a> {
    pub host: &'a Host,
    pub turns: &'a Turns,
    /// As a failure names where the files are.
    pub source: &'a str,
    pub format: &'a Format,
    pub allowed: fn(&str) -> bool,
    /// Head and body together.
    pub budget: Duration,
    /// For the head, in place of the client's own step timeout.
    pub head: Option<Duration>,
    /// Between two requests.
    pub gap: Duration,
    /// When the run stops starting downloads; `None` is two minutes after its first.
    pub end: Option<Instant>,
    /// Whether the catalogue's line of a run counts it.
    pub tallied: bool,
    /// The User-Agent the host is sent, in place of the client's own.
    pub agent: Option<&'a str>,
}

/// A catalogue download's rules but for `host`, `budget` and `end`.
fn catalogue_rules(host: &Host, budget: Duration, end: Option<Instant>) -> Rules<'_> {
    Rules {
        host,
        turns: &TURNS,
        source: "the catalogue",
        format: &GLB,
        allowed: on_catalogue_host,
        budget,
        head: None,
        gap: GAP,
        end,
        tallied: true,
        agent: None,
    }
}

pub(in crate::models_3d) fn budget_for(bytes: u64) -> Duration {
    (BUDGET_FLOOR + Duration::from_secs(bytes / SLOWEST_BYTES_PER_SEC)).min(BUDGET_CEILING)
}

pub(super) fn fetch_glb_in(dir: &Path, entry: &Entry) -> Result<Vec<u8>, Miss> {
    // No test asks the catalogue's host, whatever entry of the built-in list it comes by.
    if cfg!(test) && on_catalogue_host(&entry.url) && held_glb(dir, entry).is_none() {
        return Err(Miss::Offline);
    }
    let rules = catalogue_rules(&HOST_STATE, budget_for(entry.bytes), None);
    fetch_with(dir, entry, &rules)
}

/// The model's file as `dir` holds it, if that is the file the list names.
pub(super) fn held_glb(dir: &Path, entry: &Entry) -> Option<Vec<u8>> {
    held(dir, &listed(entry), &GLB)
}

/// The file as `dir` holds it, if that is the file the list names.
pub(in crate::models_3d) fn held(dir: &Path, file: &Listed, format: &Format) -> Option<Vec<u8>> {
    let name = format!("{}.{}", cache_key(file.sha256), format.ext);
    let bytes = fs::read(dir.join(name)).ok()?;
    ((format.is)(&bytes) && file.is(&bytes)).then_some(bytes)
}

/// `fetch_glb_in` for the bake: no end to its downloads, and one failure does not leave the host alone.
pub(super) fn fetch_glb_unhurried(dir: &Path, entry: &Entry) -> Result<Vec<u8>, Miss> {
    if cfg!(test) && on_catalogue_host(&entry.url) && held_glb(dir, entry).is_none() {
        return Err(Miss::Offline);
    }
    let host = Host::new();
    let end = Some(Instant::now() + Duration::from_secs(24 * 3600));
    fetch_with(
        dir,
        entry,
        &catalogue_rules(&host, budget_for(entry.bytes), end),
    )
}

fn fetch_with(dir: &Path, entry: &Entry, rules: &Rules) -> Result<Vec<u8>, Miss> {
    fetch_listed(dir, &listed(entry), rules)
}

/// The listed file from `dir`, or from its address under `rules` and then kept in `dir`.
pub(in crate::models_3d) fn fetch_listed(
    dir: &Path,
    entry: &Listed,
    rules: &Rules,
) -> Result<Vec<u8>, Miss> {
    let key = cache_key(entry.sha256);
    let path = dir.join(format!("{key}.{}", rules.format.ext));
    let held = || held(dir, entry, rules.format);
    if let Some(bytes) = held() {
        if rules.tallied {
            let mut run = this_run();
            run.1.cached += 1;
            run.1.cached_bytes += entry.bytes;
        }
        return Ok(bytes);
    }
    if crate::net::offline() {
        return Err(Miss::Offline);
    }
    // A second model of the same file waits for the first and reads what it fetched.
    static IN_FLIGHT: Mutex<Vec<(PathBuf, Arc<Mutex<()>>)>> = Mutex::new(Vec::new());
    let flight = {
        let mut all = IN_FLIGHT.lock().unwrap_or_else(|e| e.into_inner());
        match all.iter().find(|(p, _)| *p == path) {
            Some((_, flight)) => flight.clone(),
            None => {
                all.push((path.clone(), Arc::default()));
                all[all.len() - 1].1.clone()
            }
        }
    };
    let _one = flight.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(bytes) = held() {
        return Ok(bytes);
    }
    let changed = dir.join(format!("{key}.changed"));
    if missing_marker_holds(&changed) {
        return Err(Miss::Changed);
    }
    let what = &entry.what;
    if !(rules.allowed)(entry.url) {
        let e = format!("{what}: not at the address of {}", rules.source);
        return Err(Miss::Fetch(FetchError::Failed(e)));
    }
    if rules.host.down() {
        return Err(Miss::HostDown);
    }
    let mut late = false;
    let got = unless_absent(&dir.join(format!("{key}.missing")), what, || {
        let end = rules.end.unwrap_or_else(downloads_end);
        let Some(_turn) = rules.turns.take(rules.gap, end) else {
            late = true;
            return Err(FetchError::Failed(format!("{what}: no time left")));
        };
        download(entry, rules, what)
    });
    if late {
        return Err(Miss::OutOfTime(!std::mem::replace(&mut this_run().3, true)));
    }
    let bytes = match got {
        Ok(Some(bytes)) if entry.is(&bytes) => bytes,
        Ok(_) => {
            write_atomic(&changed, b"");
            return Err(Miss::Changed);
        }
        Err(FetchError::Failed(e)) => {
            // Only the run's first failure is said.
            return Err(if rules.host.fail() {
                let e = format!("{e}; {} is not asked again in this run", rules.source);
                Miss::Fetch(FetchError::Failed(e))
            } else {
                Miss::HostDown
            });
        }
        Err(e) => return Err(Miss::Fetch(e)),
    };
    write_atomic(&path, &bytes);
    Ok(bytes)
}

/// The body if it is a file of the format and of the listed length at most; `None` if it is some
/// other file. An error is the host's failing, a 404 apart.
fn download(entry: &Listed, rules: &Rules, what: &str) -> Result<Option<Vec<u8>>, FetchError> {
    let count_request = |bytes: u64| {
        if rules.tallied {
            count_request(bytes);
        }
    };
    let client = client()?;
    let Some(_permit) = crate::net::request_permit_within(STEP_TIMEOUT) else {
        return Err(FetchError::Failed(format!("{what}: no free request slot")));
    };
    let deadline = Instant::now() + rules.budget;
    // A drawing on the project's tile host comes through its mirror once the host failed.
    let mut request = client.get(crate::tile_mirror::route(entry.url).as_ref());
    if let Some(agent) = rules.agent {
        request = request.header(reqwest::header::USER_AGENT, agent);
    }
    if let Some(head) = rules.head {
        request = request.timeout(head);
    }
    let resp = request
        .send()
        .map_err(|e| format!("{what}: {}", crate::net::failure_kind(&e)))?;
    let resp = ok_status(resp, what).inspect_err(|_| count_request(0))?;
    if resp.content_length().is_some_and(|n| n != entry.bytes) {
        count_request(0);
        let page = resp
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|t| t.starts_with("text/"));
        return if page {
            Err(FetchError::Failed(format!("{what}: not a model file")))
        } else {
            Ok(None)
        };
    }
    let cap = entry.bytes.min(rules.format.max_bytes);
    let body = read_body(resp, cap, Some(deadline)).map_err(|e| format!("{what}: {e}"));
    count_request(match &body {
        Ok(Body::Whole(bytes)) => bytes.len() as u64,
        _ => 0,
    });
    match body? {
        Body::Whole(bytes) if (rules.format.is)(&bytes) => Ok(Some(bytes)),
        Body::Whole(_) => Err(FetchError::Failed(format!(
            "{what}: not a {} file",
            rules.format.name
        ))),
        Body::TooLong => Ok(None),
        Body::TooSlow => Err(FetchError::Failed(format!(
            "{what}: not finished in {} s",
            rules.budget.as_secs()
        ))),
    }
}

#[cfg(test)]
pub(in crate::models_3d) mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::{TcpListener, TcpStream};
    use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
    use std::sync::Arc;

    fn glb_bytes(fill: u8) -> Vec<u8> {
        let mut b = b"glTF".to_vec();
        b.extend(2u32.to_le_bytes());
        b.extend(20u32.to_le_bytes());
        b.extend([fill; 8]);
        b
    }

    fn entry() -> Entry {
        Entry {
            id: "15/1/2/some-church".into(),
            title: "Some church".into(),
            lat: 0.0,
            lon: 0.0,
            replaced: vec![("way".into(), 1)],
            bounds: [0.0, 0.0, 0.0, 1.0, 1.0, 1.0],
            outline: vec![],
            license_url: "u".into(),
            credit: "c".into(),
            page: "https://example.invalid/p".into(),
            url: "https://example.invalid/m.glb".into(),
            sha256: sha256_hex(&glb_bytes(0)),
            bytes: 20,
            kind: Default::default(),
        }
    }

    /// Hands each connection on a local port, with the path it asks for, to `answer`; the
    /// base URL.
    pub fn serve_with(answer: impl Fn(&str, &mut TcpStream) + Send + 'static) -> String {
        serve_heads(move |path, _, s| answer(path, s))
    }

    /// `serve_with`, the request's head handed on too.
    pub fn serve_heads(answer: impl Fn(&str, &str, &mut TcpStream) + Send + 'static) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port());
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut s) = stream else { continue };
                let mut buf = [0u8; 4096];
                let n = s.read(&mut buf).unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                let path = req.split_whitespace().nth(1).unwrap_or("").to_string();
                answer(&path, &req, &mut s);
            }
        });
        base
    }

    /// Answers each request from the routes (path, raw response) made for its base URL, and
    /// counts the requests.
    fn serve_counting(
        routes: impl FnOnce(&str) -> Vec<(&'static str, Vec<u8>)>,
    ) -> (String, Arc<AtomicUsize>) {
        let (asked, seen) = (Arc::new(AtomicUsize::new(0)), Arc::new(Mutex::new(None)));
        let (count, slot) = (asked.clone(), seen.clone());
        let base = serve_with(move |path, s| {
            count.fetch_add(1, Ordering::SeqCst);
            let routes: Vec<(&'static str, Vec<u8>)> =
                slot.lock().unwrap().clone().unwrap_or_default();
            let reply = routes
                .iter()
                .find(|(p, _)| *p == path)
                .map(|(_, r)| r.clone())
                .unwrap_or_else(|| b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n".to_vec());
            let _ = s.write_all(&reply);
        });
        *seen.lock().unwrap() = Some(routes(&base));
        (base, asked)
    }

    fn serve(routes: impl FnOnce(&str) -> Vec<(&'static str, Vec<u8>)>) -> String {
        serve_counting(routes).0
    }

    pub fn ok_body(body: &[u8]) -> Vec<u8> {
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

    fn cached(dir: &Path, e: &Entry) -> PathBuf {
        dir.join(format!("{}.glb", cache_key(&e.sha256)))
    }

    /// An entry for the GLB `fill` makes, at `url`.
    fn entry_for(fill: u8, url: String) -> Entry {
        Entry {
            url,
            sha256: sha256_hex(&glb_bytes(fill)),
            ..entry()
        }
    }

    static TEST_RUN: AtomicU64 = AtomicU64::new(1);

    /// A host nothing has failed against, in a run of the tests' own.
    fn host() -> Host {
        Host {
            failed_in: Mutex::new(None),
            run: || TEST_RUN.load(Ordering::SeqCst),
        }
    }

    fn anywhere(host: &Host) -> Rules<'_> {
        Rules {
            allowed: |_| true,
            gap: Duration::ZERO,
            ..catalogue_rules(
                host,
                Duration::from_secs(5),
                Some(Instant::now() + Duration::from_secs(60)),
            )
        }
    }

    fn failed(got: &Result<Vec<u8>, Miss>) -> bool {
        matches!(got, Err(Miss::Fetch(FetchError::Failed(_))))
    }

    #[test]
    fn offline_a_cached_model_is_read_and_a_missing_one_is_skipped_without_a_miss() {
        let _floor = crate::world_editor::FLOOR_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let tmp = tempfile::tempdir().unwrap();
        let held = entry();
        fs::write(cached(tmp.path(), &held), glb_bytes(0)).unwrap();
        let other = entry_for(3, held.url.clone());
        let spoilt = entry_for(5, held.url.clone());
        fs::write(cached(tmp.path(), &spoilt), glb_bytes(6)).unwrap();
        crate::net::set_offline(true);
        let before = crate::net::offline_misses();
        let hit = fetch_glb_in(tmp.path(), &held);
        let miss = fetch_glb_in(tmp.path(), &other);
        let stale = fetch_glb_in(tmp.path(), &spoilt);
        let after = crate::net::offline_misses();
        crate::net::set_offline(false);
        assert_eq!(hit.unwrap(), glb_bytes(0));
        assert!(matches!(miss, Err(Miss::Offline)));
        assert!(
            matches!(stale, Err(Miss::Offline)),
            "a cached file with another checksum is not used"
        );
        assert_eq!(before, after, "nothing is recorded as missing");
        assert_eq!(fs::read_dir(tmp.path()).unwrap().count(), 2, "no marker");
    }

    #[test]
    fn two_models_of_one_file_ask_for_it_once() {
        let _floor = crate::world_editor::FLOOR_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let hits = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let count = hits.clone();
        let base = serve_with(move |_, s| {
            count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            std::thread::sleep(Duration::from_millis(150));
            let _ = std::io::Write::write_all(s, &ok_body(&glb_bytes(0)));
        });
        let tmp = tempfile::tempdir().unwrap();
        let e = entry_for(0, format!("{base}/a.glb"));
        let host = host();
        let got: Vec<bool> = std::thread::scope(|s| {
            let both =
                [0, 1].map(|_| s.spawn(|| fetch_with(tmp.path(), &e, &anywhere(&host)).is_ok()));
            both.into_iter().map(|t| t.join().unwrap()).collect()
        });
        assert_eq!(got, [true, true]);
        assert_eq!(hits.load(std::sync::atomic::Ordering::SeqCst), 1);
    }

    #[test]
    fn a_body_that_is_not_a_model_fails_and_is_not_cached() {
        let _floor = crate::world_editor::FLOOR_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let page = b"<html>maintenance</html>";
        let mut typed = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\n\r\n",
            page.len()
        )
        .into_bytes();
        typed.extend(page);
        let base = serve(|_| vec![("/page.glb", typed), ("/noise.glb", ok_body(&[7u8; 20]))]);
        let tmp = tempfile::tempdir().unwrap();
        for path in ["/page.glb", "/noise.glb"] {
            let e = entry_for(0, format!("{base}{path}"));
            let host = host();
            let got = fetch_with(tmp.path(), &e, &anywhere(&host));
            assert!(failed(&got), "{path}: {got:?}");
            assert!(host.down(), "{path}");
        }
        assert_eq!(
            fs::read_dir(tmp.path()).unwrap().count(),
            0,
            "no file, no marker"
        );
        // A cached file that is not a GLB is not used either.
        fs::write(cached(tmp.path(), &entry()), b"<html>").unwrap();
        crate::net::set_offline(true);
        let got = fetch_glb_in(tmp.path(), &entry());
        crate::net::set_offline(false);
        assert!(matches!(got, Err(Miss::Offline)));
    }

    #[test]
    fn a_file_of_another_checksum_or_size_is_refused_and_not_fetched_again() {
        let _floor = crate::world_editor::FLOOR_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let mut unsized_long = b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n".to_vec();
        unsized_long.extend([glb_bytes(2), vec![0u8; 5000]].concat());
        let (base, asked) = serve_counting(|_| {
            vec![
                ("/same.glb", ok_body(&glb_bytes(0))),
                ("/other.glb", ok_body(&glb_bytes(7))),
                ("/sized.glb", ok_body(&glb_bytes(2))),
                (
                    "/long.glb",
                    ok_body(&[glb_bytes(2), vec![0u8; 5000]].concat()),
                ),
                ("/unsized.glb", unsized_long),
            ]
        });
        let tmp = tempfile::tempdir().unwrap();
        let host = host();
        let rules = anywhere(&host);
        let same = entry_for(0, format!("{base}/same.glb"));
        assert_eq!(fetch_with(tmp.path(), &same, &rules).unwrap(), glb_bytes(0));
        assert!(cached(tmp.path(), &same).exists());
        // The address answers with other bytes than the checksum it is listed under.
        let changed = entry_for(1, format!("{base}/other.glb"));
        let got = fetch_with(tmp.path(), &changed, &rules);
        assert!(matches!(got, Err(Miss::Changed)), "{got:?}");
        assert!(!cached(tmp.path(), &changed).exists());
        let before = asked.load(Ordering::SeqCst);
        let again = Entry {
            url: format!("{base}/same.glb"),
            ..changed
        };
        assert!(matches!(
            fetch_with(tmp.path(), &again, &rules),
            Err(Miss::Changed)
        ));
        assert_eq!(asked.load(Ordering::SeqCst), before, "the marker holds");
        // A listed size the answer does not have, announced or not: changed, never absent.
        for (path, bytes) in [("/sized.glb", 21), ("/long.glb", 20), ("/unsized.glb", 20)] {
            let tmp = tempfile::tempdir().unwrap();
            let e = Entry {
                bytes,
                ..entry_for(2, format!("{base}{path}"))
            };
            let got = fetch_with(tmp.path(), &e, &rules);
            assert!(matches!(got, Err(Miss::Changed)), "{path}: {got:?}");
            assert!(!cached(tmp.path(), &e).exists(), "{path}");
            let key = cache_key(&e.sha256);
            assert!(tmp.path().join(format!("{key}.changed")).exists(), "{path}");
            assert!(
                !tmp.path().join(format!("{key}.missing")).exists(),
                "{path}"
            );
        }
        // Nor is a file of another size than listed taken from the cache.
        let sized = Entry {
            bytes: 21,
            ..entry_for(2, format!("{base}/sized.glb"))
        };
        fs::write(cached(tmp.path(), &sized), glb_bytes(2)).unwrap();
        crate::net::set_offline(true);
        let got = fetch_glb_in(tmp.path(), &sized);
        crate::net::set_offline(false);
        assert!(matches!(got, Err(Miss::Offline)));
        assert!(!host.down(), "another file is no failure of the host");
    }

    #[test]
    fn a_file_is_fetched_only_from_the_catalogues_host() {
        let _floor = crate::world_editor::FLOOR_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        for (url, ok) in [
            ("https://immersivemap.dev/api/models/files/ab.glb", true),
            ("http://immersivemap.dev/api/models/files/ab.glb", false),
            (
                "https://immersivemap.dev:8443/api/models/files/ab.glb",
                false,
            ),
            ("https://immersivemap.dev.example.org/ab.glb", false),
            ("https://example.org/immersivemap.dev/ab.glb", false),
            ("https://files.immersivemap.dev/ab.glb", false),
            ("immersivemap.dev/ab.glb", false),
        ] {
            assert_eq!(on_catalogue_host(url), ok, "{url}");
        }
        // The right file elsewhere is not asked for.
        let (base, asked) = serve_counting(|_| vec![("/same.glb", ok_body(&glb_bytes(0)))]);
        let tmp = tempfile::tempdir().unwrap();
        let elsewhere = entry_for(0, format!("{base}/same.glb"));
        assert!(failed(&fetch_glb_in(tmp.path(), &elsewhere)));
        assert_eq!(asked.load(Ordering::SeqCst), 0);
        assert_eq!(fs::read_dir(tmp.path()).unwrap().count(), 0);
    }

    #[test]
    fn a_redirect_to_another_host_scheme_or_port_is_not_followed() {
        let _floor = crate::world_editor::FLOOR_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let url = |s: &str| reqwest::Url::parse(s).unwrap();
        let start = [url("https://immersivemap.dev/a.glb")];
        for (next, ok) in [
            ("https://immersivemap.dev/b.glb", true),
            ("https://immersivemap.dev:443/b.glb", true),
            ("http://immersivemap.dev/b.glb", false),
            ("https://immersivemap.dev:8443/b.glb", false),
            ("https://cdn.immersivemap.dev/b.glb", false),
        ] {
            assert_eq!(may_follow(&start, &url(next)), ok, "{next}");
        }
        // The same file behind another port and another name of this machine.
        let (elsewhere, asked) = serve_counting(|_| vec![("/model.glb", ok_body(&glb_bytes(0)))]);
        let base = serve(|base| {
            vec![
                ("/model.glb", ok_body(&glb_bytes(0))),
                ("/here.glb", redirect("/model.glb")),
                ("/port.glb", redirect(&format!("{elsewhere}/model.glb"))),
                (
                    "/name.glb",
                    redirect(&format!(
                        "{}/model.glb",
                        base.replace("127.0.0.1", "localhost")
                    )),
                ),
                (
                    "/scheme.glb",
                    redirect(&format!("{}/model.glb", base.replace("http:", "https:"))),
                ),
            ]
        });
        let tmp = tempfile::tempdir().unwrap();
        let host = host();
        let here = entry_for(0, format!("{base}/here.glb"));
        assert!(fetch_with(tmp.path(), &here, &anywhere(&host)).is_ok());
        for path in ["/port.glb", "/name.glb", "/scheme.glb"] {
            let (tmp, host) = (tempfile::tempdir().unwrap(), self::host());
            let away = entry_for(0, format!("{base}{path}"));
            let got = fetch_with(tmp.path(), &away, &anywhere(&host));
            assert!(failed(&got), "{path}: {got:?}");
        }
        assert_eq!(
            asked.load(Ordering::SeqCst),
            0,
            "the other port was not asked"
        );
    }

    #[test]
    fn a_host_that_is_down_fails_one_model_and_is_left_alone_for_the_run() {
        let _floor = crate::world_editor::FLOOR_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        // A port nothing listens on.
        let port = {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            listener.local_addr().unwrap().port()
        };
        let tmp = tempfile::tempdir().unwrap();
        let host = host();
        let rules = anywhere(&host);
        let started = Instant::now();
        let first = fetch_with(
            tmp.path(),
            &entry_for(0, format!("http://127.0.0.1:{port}/a.glb")),
            &rules,
        );
        let Err(Miss::Fetch(FetchError::Failed(said))) = first else {
            panic!("{first:?}");
        };
        assert!(said.contains("not asked again"), "{said}");
        for fill in 1..40 {
            let e = entry_for(fill, format!("http://127.0.0.1:{port}/{fill}.glb"));
            let got = fetch_with(tmp.path(), &e, &rules);
            assert!(matches!(got, Err(Miss::HostDown)), "{got:?}");
        }
        assert!(started.elapsed() < Duration::from_secs(5));
        assert_eq!(
            fs::read_dir(tmp.path()).unwrap().count(),
            0,
            "nothing remembered"
        );
        // The next run asks again.
        TEST_RUN.fetch_add(1, Ordering::SeqCst);
        assert!(!host.down());
        let next = entry_for(0, format!("http://127.0.0.1:{port}/a.glb"));
        assert!(failed(&fetch_with(tmp.path(), &next, &rules)));
    }

    #[test]
    fn a_host_that_accepts_and_says_nothing_is_given_up_within_the_step_timeout() {
        let _floor = crate::world_editor::FLOOR_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let base = serve_with(|_, _| std::thread::sleep(Duration::from_secs(3)));
        let tmp = tempfile::tempdir().unwrap();
        let host = host();
        let rules = Rules {
            head: Some(Duration::from_millis(300)),
            ..anywhere(&host)
        };
        let started = Instant::now();
        let got = fetch_with(tmp.path(), &entry_for(0, format!("{base}/a.glb")), &rules);
        assert!(failed(&got), "{got:?}");
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "{:?}",
            started.elapsed()
        );
        let next = fetch_with(tmp.path(), &entry_for(1, format!("{base}/b.glb")), &rules);
        assert!(matches!(next, Err(Miss::HostDown)));
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "the second did not wait"
        );
    }

    #[test]
    fn a_body_that_trickles_is_given_up_at_the_downloads_deadline() {
        let _floor = crate::world_editor::FLOOR_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        // The right file, one byte every 100 ms: never a stalled read, two seconds in all.
        let base = serve_with(|_, s| {
            let _ = s.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 20\r\n\r\n");
            for b in glb_bytes(0) {
                if s.write_all(&[b]).and_then(|_| s.flush()).is_err() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(100));
            }
        });
        let tmp = tempfile::tempdir().unwrap();
        let host = host();
        let rules = Rules {
            budget: Duration::from_millis(400),
            ..anywhere(&host)
        };
        let e = entry_for(0, format!("{base}/slow.glb"));
        let started = Instant::now();
        let got = fetch_with(tmp.path(), &e, &rules);
        let Err(Miss::Fetch(FetchError::Failed(said))) = got else {
            panic!("{got:?}");
        };
        assert!(said.contains("not finished"), "{said}");
        assert!(
            started.elapsed() < Duration::from_millis(1500),
            "{:?}",
            started.elapsed()
        );
        assert!(host.down());
        assert_eq!(
            fs::read_dir(tmp.path()).unwrap().count(),
            0,
            "not filed as absent"
        );
    }

    #[test]
    fn an_error_status_fails_the_host_and_a_missing_file_only_itself() {
        let _floor = crate::world_editor::FLOOR_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let (base, asked) = serve_counting(|_| {
            vec![
                ("/same.glb", ok_body(&glb_bytes(0))),
                (
                    "/broken.glb",
                    b"HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\n\r\n".to_vec(),
                ),
            ]
        });
        let tmp = tempfile::tempdir().unwrap();
        let host = host();
        let rules = anywhere(&host);
        // 404: this model is absent, which is remembered; the host is fine.
        let gone = entry_for(4, format!("{base}/gone.glb"));
        let got = fetch_with(tmp.path(), &gone, &rules);
        assert!(
            matches!(got, Err(Miss::Fetch(FetchError::Absent(_)))),
            "{got:?}"
        );
        assert!(!host.down());
        assert!(matches!(
            fetch_with(tmp.path(), &gone, &rules),
            Err(Miss::Fetch(FetchError::Absent(_)))
        ));
        assert_eq!(asked.load(Ordering::SeqCst), 1, "not asked twice");
        let same = entry_for(0, format!("{base}/same.glb"));
        assert!(fetch_with(tmp.path(), &same, &rules).is_ok());
        // 503: the host is failing; the next model is not asked for.
        let broken = entry_for(5, format!("{base}/broken.glb"));
        assert!(failed(&fetch_with(tmp.path(), &broken, &rules)));
        let before = asked.load(Ordering::SeqCst);
        let later = entry_for(6, format!("{base}/same.glb"));
        assert!(matches!(
            fetch_with(tmp.path(), &later, &rules),
            Err(Miss::HostDown)
        ));
        assert_eq!(asked.load(Ordering::SeqCst), before);
    }

    #[test]
    fn a_cache_that_cannot_be_written_still_gives_the_model() {
        let _floor = crate::world_editor::FLOOR_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let (base, asked) = serve_counting(|_| {
            vec![
                ("/same.glb", ok_body(&glb_bytes(0))),
                ("/other.glb", ok_body(&glb_bytes(7))),
            ]
        });
        // A cache folder that is a file: nothing can be kept in it.
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("cache");
        fs::write(&dir, b"").unwrap();
        let host = host();
        let rules = anywhere(&host);
        let same = entry_for(0, format!("{base}/same.glb"));
        assert_eq!(fetch_with(&dir, &same, &rules).unwrap(), glb_bytes(0));
        assert_eq!(fetch_with(&dir, &same, &rules).unwrap(), glb_bytes(0));
        let other = entry_for(1, format!("{base}/other.glb"));
        assert!(matches!(
            fetch_with(&dir, &other, &rules),
            Err(Miss::Changed)
        ));
        assert_eq!(asked.load(Ordering::SeqCst), 3);
        assert!(!host.down());
    }

    #[test]
    fn a_download_gets_ten_seconds_and_its_size_at_the_slowest_rate_up_to_a_minute() {
        assert_eq!(budget_for(0), Duration::from_secs(10));
        assert_eq!(budget_for(1_300_000), Duration::from_secs(22));
        assert_eq!(budget_for(40 * 1024 * 1024), Duration::from_secs(60));
    }

    #[test]
    fn no_test_reaches_the_catalogues_host_through_an_entry_of_the_built_in_list() {
        let list = super::super::list::snapshot();
        let entry = &list.index.models[0];
        assert!(on_catalogue_host(&entry.url));
        let tmp = tempfile::tempdir().unwrap();
        assert!(matches!(
            fetch_glb_in(tmp.path(), entry),
            Err(Miss::Offline)
        ));
        let unhurried = fetch_glb_unhurried(tmp.path(), entry);
        assert!(matches!(unhurried, Err(Miss::Offline)));
    }

    #[test]
    fn cache_keys_are_file_names() {
        assert_eq!(cache_key("0aF9"), "0aF9");
        assert_eq!(cache_key("../a b"), "___a_b");
    }

    #[test]
    fn requests_paced_by_one_file_start_a_gap_apart_whichever_process_makes_them() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("pace");
        let gap = Duration::from_millis(120);
        let until = Instant::now() + Duration::from_secs(10);
        let starts = Arc::new(Mutex::new(Vec::new()));
        let takers: Vec<_> = (0..4)
            .map(|_| {
                let (file, starts) = (file.clone(), starts.clone());
                std::thread::spawn(move || {
                    assert!(paced(&file, gap, until));
                    starts.lock().unwrap().push(Instant::now());
                })
            })
            .collect();
        takers.into_iter().for_each(|t| t.join().unwrap());
        let mut starts = starts.lock().unwrap().clone();
        starts.sort();
        for pair in starts.windows(2) {
            assert!(
                pair[1] - pair[0] >= gap - Duration::from_millis(15),
                "{starts:?}"
            );
        }
        // No turn is given past the deadline.
        let soon = Instant::now() + Duration::from_secs(1);
        assert!(!paced(&file, Duration::from_secs(30), soon));
    }
}
