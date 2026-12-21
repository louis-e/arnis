//! The entries by zoom-8 square of the web map, each square kept on disk and asked for at most every two hours.

use super::list::{self, Entries, MAX_SQUARE_BYTES};
use crate::coordinate_system::geographic::LLBBox;
use crate::elevation::cache::write_atomic;
use crate::models_3d::catalogue::client::Turns;
use crate::models_3d::catalogue::index::shown;
use crate::models_3d::published::{locked, time_of, LockFault};
use crate::models_3d::Body;
use reqwest::blocking::{Client, Response};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

pub const ZOOM: u8 = 8;
/// Most squares one run reads; a larger area reads none.
pub const MAX_SQUARES: usize = 32;
/// How far around its area a run reads: a building's anchor lies within this of any part of it.
const REACH_M: f64 = 1000.0;
/// What each square to ask for adds to the time a run has to start asking for its squares.
const PER_SQUARE: Duration = Duration::from_millis(500);
pub(super) const STEP_TIMEOUT: Duration = Duration::from_secs(10);
/// After its first step a square's body must keep coming at this rate: 8 MiB in 16 s more.
const SLOWEST_BYTES_PER_SEC: f64 = 512.0 * 1024.0;
const NOTE_VERSION: u32 = 1;
/// How long a square's answer is used before it is asked for again, and how long after a failed ask.
const FRESH_SECS: u64 = 2 * 3600;
const RETRY_SECS: u64 = 3600;
/// What a job pins for a square without entries.
const NONE: &[u8] = b"none";
/// What a pin's end file says: written whole, or given up on by a reader.
const DONE: &[u8] = b"done";
const STALE: &[u8] = b"stale";
/// How long, by its own clock, a reader waits for a pin's end file before it decides the pin stale.
const STALE_PIN: Duration = Duration::from_secs(30);
const READ_GAP: Duration = Duration::from_millis(10);

/// A square's column and row.
pub type Square = (u32, u32);

/// `area` with `REACH_M` around it, within the map.
fn widened(area: &LLBBox) -> LLBBox {
    // Metres a degree of latitude at the equator, where it is shortest, and of longitude there.
    const M_PER_DEG_LAT: f64 = 110_574.0;
    const M_PER_DEG: f64 = 111_320.0;
    let (lo, hi) = (area.min(), area.max());
    let dlat = REACH_M / M_PER_DEG_LAT;
    let (s, n) = ((lo.lat() - dlat).max(-90.0), (hi.lat() + dlat).min(90.0));
    // Degrees of longitude are shortest at the edge nearest a pole, but no shorter than the map's last row.
    let cos = s.abs().max(n.abs()).min(85.06).to_radians().cos();
    let dlon = REACH_M / (M_PER_DEG * cos);
    let (w, e) = ((lo.lng() - dlon).max(-180.0), (hi.lng() + dlon).min(180.0));
    LLBBox::new(s, w, n, e).unwrap_or(*area)
}

/// The squares within `REACH_M` of `area`, column by column; past `MAX_SQUARES` the line a run says.
pub fn of(area: &LLBBox) -> Result<Vec<Square>, String> {
    let (x0, x1, y0, y1) = crate::overture::pmtiles::tile_range(&widened(area), ZOOM);
    let count = (x1 - x0 + 1) as usize * (y1 - y0 + 1) as usize;
    if count > MAX_SQUARES {
        return Err(format!(
            "Building entries: the area spans {count} squares of the map, more than {MAX_SQUARES}, so none are read"
        ));
    }
    Ok((x0..=x1)
        .flat_map(|x| (y0..=y1).map(move |y| (x, y)))
        .collect())
}

/// Where and how a run asks for squares.
pub(super) struct Asker<'a> {
    pub home: &'a str,
    /// The cache folder; squares and their notes go under `squares/`.
    pub cache: &'a Path,
    pub turns: &'a Turns,
    pub gap: Duration,
    /// The time a run has to start asking, waiting for another process included, before `PER_SQUARE`.
    pub deadline: Duration,
    /// Longest wait to connect, for an answer's head, and for any one read of its body.
    pub step: Duration,
    pub now: u64,
    pub online: bool,
}

/// How a run reads a job's pins.
#[derive(Clone, Copy)]
pub(super) enum Pins<'a> {
    /// No job: the machine's cache alone.
    Off,
    /// A piece pins what it holds of a square, nothing included, so that every piece reads the same.
    Piece(&'a Path),
    /// The coordinator, before any piece runs, pins only squares whose answer it knows.
    Start(&'a Path),
}

impl<'a> Pins<'a> {
    fn dir(self) -> Option<&'a Path> {
        match self {
            Pins::Off => None,
            Pins::Piece(dir) | Pins::Start(dir) => Some(dir),
        }
    }
}

/// What the cache folder keeps about asking for a square.
#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct Note {
    version: u32,
    /// The file's tag, sent back so that an unchanged square is not sent again.
    etag: String,
    tried_at: u64,
    failed: bool,
    /// The host has no file for it: no entries there.
    none: bool,
    /// The tag of an answer refused as older than the square on disk, sent back so it is not sent again.
    refused: String,
}

impl Note {
    /// Never asked, two hours after an answer, an hour after a failure, or the clock went back.
    fn due(&self, now: u64) -> bool {
        let wait = if self.failed { RETRY_SECS } else { FRESH_SECS };
        self.version != NOTE_VERSION || now < self.tried_at || now - self.tried_at >= wait
    }
}

/// What the host said of a square.
enum Answer {
    /// The square is the one whose tag was sent.
    Same,
    New {
        text: String,
        etag: String,
    },
    /// No file: no entries there.
    Gone,
    /// What came is no square to keep.
    Unfit(String),
}

/// Why a square was not answered.
enum Fault {
    /// Nothing went out: no time, no request slot, or a test.
    Local(String),
    /// The host failed or turned the request away.
    Host(String),
}

/// What a run took of its squares, and how asking for them went.
pub(super) struct Taken {
    /// The squares' entries as one list.
    pub list: Entries,
    pub asked: usize,
    /// Why asking stopped or a square was not kept, the first time.
    pub failed: Option<String>,
    /// Squares whose answer the run had, a remembered none included.
    pub known: usize,
    /// Squares a piece pinned as none there because it had no answer.
    pub hidden: usize,
}

impl Taken {
    /// The lines a run says: on asking, if it asked, and on squares its job builds without.
    pub fn said(&self) -> Vec<String> {
        let mut lines = Vec::new();
        if let Some(why) = &self.failed {
            let fallback = match self.known {
                0 => "none is cached",
                _ => "using what is cached",
            };
            lines.push(format!(
                "Building entries not refreshed ({}): {fallback}",
                shown(why)
            ));
        } else if self.asked > 0 {
            lines.push(match self.list.entries.len() {
                0 => "Building entries read: none in this area".to_string(),
                n => format!(
                    "Building entries read: {n} in this area as of {}",
                    shown(&self.list.as_of)
                ),
            });
        }
        match self.hidden {
            0 => {}
            1 => lines.push(
                "Building entries: 1 square could not be read, so this job builds it without entries"
                    .to_string(),
            ),
            n => lines.push(format!(
                "Building entries: {n} squares could not be read, so this job builds them without entries"
            )),
        }
        lines
    }
}

/// The entries' host's client for a step, per read: no redirect is followed and every request says it is Arnis.
fn client(step: Duration) -> Result<Client, String> {
    static CLIENTS: Mutex<Vec<(Duration, Client)>> = Mutex::new(Vec::new());
    let mut clients = CLIENTS.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((_, client)) = clients.iter().find(|(s, _)| *s == step) {
        return Ok(client.clone());
    }
    let client = Client::builder()
        .timeout(step)
        .connect_timeout(step)
        .user_agent(list::agent())
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|e| e.to_string())?;
    clients.push((step, client.clone()));
    Ok(client)
}

impl Asker<'_> {
    fn url(&self, (x, y): Square) -> String {
        format!("{}squares/{ZOOM}/{x}/{y}.json", self.home)
    }

    fn file(&self, (x, y): Square) -> PathBuf {
        let dir = self.cache.join("squares").join(ZOOM.to_string());
        dir.join(x.to_string()).join(format!("{y}.json"))
    }

    fn note(&self, square: Square) -> Note {
        std::fs::read(self.file(square).with_extension("note.json"))
            .ok()
            .and_then(|raw| serde_json::from_slice::<Note>(&raw).ok())
            .filter(|n| n.version == NOTE_VERSION)
            .unwrap_or_default()
    }

    fn keep(&self, square: Square, note: &Note) {
        let path = self.file(square).with_extension("note.json");
        if let Ok(raw) = serde_json::to_vec(note) {
            write_atomic(&path, &raw);
        }
    }

    fn read(&self, text: &str) -> Option<Entries> {
        Entries::square(text, self.home, self.now).ok()
    }

    /// The square as this machine holds it: a text that reads, none there, or nothing known.
    fn held(&self, square: Square) -> Option<Option<String>> {
        if self.note(square).none {
            return Some(None);
        }
        let file = self.file(square);
        if !small(&file) {
            return None;
        }
        let text = String::from_utf8(std::fs::read(file).ok()?).ok()?;
        self.read(&text).map(|_| Some(text))
    }

    /// One conditional request for a square, started before `start_by`.
    fn ask(&self, square: Square, etag: &str, start_by: Instant) -> Result<Answer, Fault> {
        let url = self.url(square);
        // No test asks the project's host.
        if cfg!(test) && list::published(&url) {
            return Err(Fault::Local("not asked for in a test".into()));
        }
        let client = client(self.step).map_err(Fault::Local)?;
        let left = || start_by.saturating_duration_since(Instant::now());
        let out_of_time = || Fault::Local("out of time".into());
        let _turn = self
            .turns
            .take(self.gap, start_by)
            .ok_or_else(out_of_time)?;
        let _permit = crate::net::request_permit_within(left())
            .ok_or_else(|| Fault::Local("no free request slot".into()))?;
        if left().is_zero() {
            return Err(out_of_time());
        }
        // Once sent, a request has its own step per read and least rate, never what is left of the run's.
        let send = |target: &str| {
            let mut request = client.get(target);
            if !etag.is_empty() {
                request = request.header(reqwest::header::IF_NONE_MATCH, etag);
            }
            request.send()
        };
        let mut target = crate::tile_mirror::route(&url).into_owned();
        let mut sent = send(&target);
        // The host out of reach: once more at the other address (see tile_mirror).
        let failure = match &sent {
            Err(e) => Some((None, crate::net::failure_kind(e))),
            Ok(r) if r.status().is_success() || r.status().is_redirection() => None,
            Ok(r) => Some((
                Some(r.status().as_u16()),
                format!("HTTP {}", r.status().as_u16()),
            )),
        };
        if let Some((status, why)) = failure {
            if crate::tile_mirror::failed(&target, status, &why) && !left().is_zero() {
                target = crate::tile_mirror::route(&url).into_owned();
                sent = send(&target);
            }
        }
        let host = |why: String| Fault::Host(why);
        let resp = sent.map_err(|e| host(crate::net::failure_kind(&e)))?;
        match resp.status() {
            reqwest::StatusCode::NOT_MODIFIED => return Ok(Answer::Same),
            reqwest::StatusCode::NOT_FOUND => return Ok(Answer::Gone),
            s if !s.is_success() => return Err(host(format!("HTTP {}", s.as_u16()))),
            _ => {}
        }
        let tag = resp.headers().get(reqwest::header::ETAG);
        let etag = tag.and_then(|v| v.to_str().ok()).unwrap_or_default();
        let etag = etag.to_string();
        match body(resp, MAX_SQUARE_BYTES, self.step) {
            Ok(Body::Whole(bytes)) => Ok(match String::from_utf8(bytes) {
                Ok(text) => Answer::New { text, etag },
                Err(_) => Answer::Unfit("not text".into()),
            }),
            Ok(Body::TooLong) => Ok(Answer::Unfit("too long".into())),
            // A body that stalls is the host out of reach too (Cloudflare in Russia).
            Ok(Body::TooSlow) => {
                crate::tile_mirror::failed(&target, None, "too slow");
                Err(host("too slow".into()))
            }
            Err(_) => {
                crate::tile_mirror::failed(&target, None, "broken off");
                Err(host("broken off".into()))
            }
        }
    }

    /// Asks for the due squares one after another, stopping at the first failure; asked, and why not.
    fn ask_due(&self, due: &[Square]) -> (usize, Option<String>) {
        let squares = self.cache.join("squares");
        let _ = std::fs::create_dir_all(&squares);
        // Another process may be asking: it is waited for as long as it may take.
        let longest = Instant::now() + self.deadline + PER_SQUARE * MAX_SQUARES as u32;
        let _lock = match locked(&squares.join("asking.lock"), longest) {
            Ok(lock) => lock,
            Err(LockFault::NoFile) => {
                return (0, Some("the cache folder cannot be written".into()))
            }
            Err(LockFault::Busy) => {
                return (0, Some("another process held the squares too long".into()))
            }
        };
        let deadline = Instant::now() + self.deadline + PER_SQUARE * due.len() as u32;
        let (mut asked, mut failed) = (0, None);
        for &square in due {
            let mut note = self.note(square);
            if !note.due(self.now) {
                continue;
            }
            let held = self.file(square);
            let cached = self.held(square).flatten();
            // A tag is sent only for a square on disk that reads, else a 304 would keep a broken one.
            let etag = match (cached.is_some(), note.refused.is_empty()) {
                (true, false) => note.refused.clone(),
                (true, true) => note.etag.clone(),
                (false, _) => String::new(),
            };
            let answer = match self.ask(square, &etag, deadline) {
                Ok(answer) => answer,
                // Nothing went out: no note, so the square is due at the next run.
                Err(Fault::Local(why)) => return (asked, failed.or(Some(why))),
                Err(Fault::Host(why)) => {
                    (note.version, note.tried_at, note.failed) = (NOTE_VERSION, self.now, true);
                    self.keep(square, &note);
                    return (asked + 1, failed.or(Some(why)));
                }
            };
            asked += 1;
            (note.version, note.tried_at) = (NOTE_VERSION, self.now);
            let why = match answer {
                Answer::Same => None,
                Answer::Gone => {
                    let _ = std::fs::remove_file(&held);
                    (note.none, note.etag, note.refused) = (true, String::new(), String::new());
                    None
                }
                Answer::New { text, etag } => {
                    let time = |list: &Entries| time_of(&list.as_of);
                    let older = |new: &Entries| {
                        let old = cached.as_deref().and_then(|t| self.read(t));
                        old.is_some_and(|old| time(new) < time(&old))
                    };
                    match Entries::square(&text, self.home, self.now) {
                        Err(why) => Some(why),
                        Ok(new) if older(&new) => {
                            note.refused = etag;
                            Some("it is older than the one cached".into())
                        }
                        Ok(_) if !write_atomic(&held, text.as_bytes()) => {
                            Some("it could not be kept".into())
                        }
                        Ok(_) => {
                            (note.none, note.etag, note.refused) = (false, etag, String::new());
                            None
                        }
                    }
                }
                Answer::Unfit(why) => Some(why),
            };
            note.failed = why.is_some();
            failed = failed.or(why);
            self.keep(square, &note);
        }
        (asked, failed)
    }
}

/// The squares' entries as one list: each from the job's pins, else the cache after asking for those due.
pub(super) fn take(at: &Asker, pins: Pins, squares: &[Square]) -> Taken {
    let dir = pins.dir();
    let unpinned = |sq: Square| dir.is_none_or(|d| !pin_path(d, sq).exists());
    let due: Vec<Square> = squares
        .iter()
        .copied()
        .filter(|&sq| unpinned(sq) && at.online && at.note(sq).due(at.now))
        .collect();
    let (asked, failed) = match due.is_empty() {
        true => (0, None),
        false => at.ask_due(&due),
    };
    let (mut taken, mut known, mut hidden) = (Vec::new(), 0, 0);
    // One square at a time, so that no more than one square's text is held.
    for &square in squares {
        let text = match dir.and_then(|d| pinned(d, square)) {
            Some(text) => {
                known += 1;
                text
            }
            None => {
                let held = at.held(square);
                known += usize::from(held.is_some());
                match (pins, held) {
                    (Pins::Off, held) | (Pins::Start(_), held @ None) => held.flatten(),
                    (Pins::Start(d) | Pins::Piece(d), held) => {
                        let none_there = held == Some(None);
                        let held = held.flatten();
                        match pin(d, square, held.as_deref()) {
                            // Unknown, or written and not stood: the job builds it without entries.
                            Some((stands, true)) => {
                                hidden += usize::from(stands.is_none() && !none_there);
                                stands
                            }
                            Some((stands, false)) => stands,
                            None => held,
                        }
                    }
                }
            }
        };
        taken.extend(text.as_deref().and_then(|t| at.read(t)));
    }
    Taken {
        list: Entries::merged(taken),
        asked,
        failed,
        known,
        hidden,
    }
}

/// The body up to `cap`, given up when it comes slower than `SLOWEST_BYTES_PER_SEC` after `step`.
fn body(mut resp: Response, cap: u64, step: Duration) -> Result<Body, String> {
    use std::io::Read;
    let started = Instant::now();
    let (mut buf, mut chunk) = (Vec::new(), [0u8; 64 * 1024]);
    loop {
        let n = resp.read(&mut chunk).map_err(|e| e.to_string())?;
        if n == 0 {
            return Ok(Body::Whole(buf));
        }
        buf.extend_from_slice(&chunk[..n]);
        if buf.len() as u64 > cap {
            return Ok(Body::TooLong);
        }
        let past = started.elapsed().saturating_sub(step).as_secs_f64();
        if (buf.len() as f64) < past * SLOWEST_BYTES_PER_SEC {
            return Ok(Body::TooSlow);
        }
    }
}

/// Whether a file on disk is no larger than a square may be.
fn small(path: &Path) -> bool {
    std::fs::metadata(path).is_ok_and(|m| m.len() <= MAX_SQUARE_BYTES)
}

fn pin_path(pins: &Path, (x, y): Square) -> PathBuf {
    pins.join(format!("{ZOOM}_{x}_{y}.json"))
}

/// Makes a pin's end file saying `done` or stale, unless one is there; `None` if one was, else what stands.
fn make_end(pin: &Path, done: bool) -> Option<bool> {
    use std::io::Write;
    let mut new = std::fs::OpenOptions::new();
    let mut file = new
        .write(true)
        .create_new(true)
        .open(pin.with_extension("end"))
        .ok()?;
    let said = file.write_all(if done { DONE } else { STALE }).is_ok();
    Some(done && said)
}

/// Whether a pin stands as written, by its end file; a reader that waits `wait` in vain decides it stale.
fn stands(pin: &Path, wait: Duration) -> bool {
    let end = pin.with_extension("end");
    let started = Instant::now();
    loop {
        let late = started.elapsed() >= wait;
        match std::fs::read(&end) {
            Ok(raw) if raw == DONE => return true,
            Ok(raw) if raw == STALE => return false,
            // An end file made and never written stands as stale, as one never made does.
            Ok(_) if late => return false,
            Err(_) if late => match make_end(pin, false) {
                Some(_) => return false,
                None => continue,
            },
            _ => std::thread::sleep(READ_GAP),
        }
    }
}

/// The square as the job pinned it, if a piece has: its text, or none there.
fn pinned(pins: &Path, square: Square) -> Option<Option<String>> {
    pinned_within(pins, square, STALE_PIN)
}

fn pinned_within(pins: &Path, square: Square, wait: Duration) -> Option<Option<String>> {
    let path = pin_path(pins, square);
    if !path.exists() {
        return None;
    }
    // One that does not stand, is too large or not text is none there, for every piece alike.
    if !stands(&path, wait) || !small(&path) {
        return Some(None);
    }
    let Ok(raw) = std::fs::read(&path) else {
        return Some(None);
    };
    Some((raw != NONE).then(|| String::from_utf8(raw).ok()).flatten())
}

/// Pins `text` (`None`: none there) unless a piece pinned the square first; what stands, and if ours.
fn pin(pins: &Path, square: Square, text: Option<&str>) -> Option<(Option<String>, bool)> {
    pin_by(pins, square, text, true)
}

/// `pin`, by a hard link where `links`: a disk may have none.
fn pin_by(
    pins: &Path,
    square: Square,
    text: Option<&str>,
    links: bool,
) -> Option<(Option<String>, bool)> {
    use std::io::{ErrorKind, Write};
    let path = pin_path(pins, square);
    let raw = text.map_or(NONE, str::as_bytes);
    // Ours: what stands is the end file's word, which a reader that gave up may have had first.
    let ours = |written: bool| {
        let stood = make_end(&path, written).unwrap_or_else(|| stands(&path, STALE_PIN));
        Some((text.filter(|_| stood).map(str::to_string), true))
    };
    let theirs = || pinned(pins, square).map(|stands| (stands, false));
    if std::fs::create_dir_all(pins).is_err() {
        return None;
    }
    if links {
        let temp = path.with_extension(format!("{}.tmp", std::process::id()));
        // A link is made whole or not at all, and never over a pin that is there.
        let linked = match std::fs::write(&temp, raw) {
            Ok(()) => std::fs::hard_link(&temp, &path).map_err(|e| e.kind()),
            Err(e) => Err(e.kind()),
        };
        let _ = std::fs::remove_file(&temp);
        match linked {
            Ok(()) => return ours(true),
            Err(ErrorKind::AlreadyExists) => return theirs(),
            Err(_) => {}
        }
    }
    // No links: the first to create the pin writes it in place.
    let mut new = std::fs::OpenOptions::new();
    match new.write(true).create_new(true).open(&path) {
        Ok(mut file) => ours(file.write_all(raw).is_ok()),
        Err(e) if e.kind() == ErrorKind::AlreadyExists => theirs(),
        Err(_) => None,
    }
}

#[cfg(test)]
mod tests;
