//! The entries by zoom-8 square of the web map, each square kept on disk and asked for at most daily.

use super::list::{self, Entries, MAX_SQUARE_BYTES};
use crate::coordinate_system::geographic::LLBBox;
use crate::elevation::cache::write_atomic;
use crate::models_3d::catalogue::client::Turns;
use crate::models_3d::catalogue::index::shown;
use crate::models_3d::published::{locked, time_of, LockFault, FRESH_SECS, RETRY_SECS};
use crate::models_3d::{read_body, Body};
use reqwest::blocking::Client;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

pub const ZOOM: u8 = 8;
/// Most squares one run reads; a larger area reads none.
pub const MAX_SQUARES: usize = 32;
/// How far around its area a run reads: a building's anchor lies within this of any part of it.
const REACH_M: f64 = 1000.0;
/// What each square to ask for adds to the time a run gives its squares.
const PER_SQUARE: Duration = Duration::from_millis(500);
const STEP_TIMEOUT: Duration = Duration::from_secs(10);
const NOTE_VERSION: u32 = 1;
/// What a job pins for a square without entries.
const NONE: &[u8] = b"none";
/// How long a pin may stay unreadable before it stands as none there: its writer is gone.
const STALE_PIN: Duration = Duration::from_secs(30);
const READ_GAP: Duration = Duration::from_millis(10);

/// A square's column and row.
pub type Square = (u32, u32);

/// `area` with `REACH_M` around it, within the map.
fn widened(area: &LLBBox) -> LLBBox {
    const M_PER_DEG: f64 = 111_320.0;
    let (lo, hi) = (area.min(), area.max());
    let dlat = REACH_M / M_PER_DEG;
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
    /// The time asking may take, waiting for another process included, before `PER_SQUARE`.
    pub deadline: Duration,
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
}

impl Note {
    /// Never asked, a day after an answer, hours after a failure, or the clock went back.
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
        if self.hidden > 0 {
            lines.push(format!(
                "Building entries: {} squares could not be read, so this job builds them without entries",
                self.hidden
            ));
        }
        lines
    }
}

/// The client of the entries' host: no redirect is followed and every request says it is Arnis.
fn client() -> Result<&'static Client, String> {
    static CLIENT: OnceLock<Result<Client, String>> = OnceLock::new();
    CLIENT
        .get_or_init(|| {
            Client::builder()
                .timeout(STEP_TIMEOUT)
                .connect_timeout(STEP_TIMEOUT)
                .user_agent(list::agent())
                .redirect(reqwest::redirect::Policy::none())
                .build()
                .map_err(|e| e.to_string())
        })
        .as_ref()
        .map_err(Clone::clone)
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
        let text = String::from_utf8(std::fs::read(self.file(square)).ok()?).ok()?;
        self.read(&text).map(|_| Some(text))
    }

    /// One conditional request for a square.
    fn ask(&self, square: Square, etag: &str, deadline: Instant) -> Result<Answer, Fault> {
        let url = self.url(square);
        // No test asks the project's host.
        if cfg!(test) && list::published(&url) {
            return Err(Fault::Local("not asked for in a test".into()));
        }
        let client = client().map_err(Fault::Local)?;
        let left = || deadline.saturating_duration_since(Instant::now());
        let out_of_time = || Fault::Local("out of time".into());
        let _turn = self
            .turns
            .take(self.gap, deadline)
            .ok_or_else(out_of_time)?;
        let _permit = crate::net::request_permit_within(left())
            .ok_or_else(|| Fault::Local("no free request slot".into()))?;
        if left().is_zero() {
            return Err(out_of_time());
        }
        let mut request = client.get(&url).timeout(left());
        if !etag.is_empty() {
            request = request.header(reqwest::header::IF_NONE_MATCH, etag);
        }
        let host = |why: String| Fault::Host(why);
        let resp = request
            .send()
            .map_err(|e| host(crate::net::failure_kind(&e)))?;
        match resp.status() {
            reqwest::StatusCode::NOT_MODIFIED => return Ok(Answer::Same),
            reqwest::StatusCode::NOT_FOUND => return Ok(Answer::Gone),
            s if !s.is_success() => return Err(host(format!("HTTP {}", s.as_u16()))),
            _ => {}
        }
        let tag = resp.headers().get(reqwest::header::ETAG);
        let etag = tag.and_then(|v| v.to_str().ok()).unwrap_or_default();
        let etag = etag.to_string();
        match read_body(resp, MAX_SQUARE_BYTES, Some(deadline)) {
            Ok(Body::Whole(bytes)) => Ok(match String::from_utf8(bytes) {
                Ok(text) => Answer::New { text, etag },
                Err(_) => Answer::Unfit("not text".into()),
            }),
            Ok(Body::TooLong) => Ok(Answer::Unfit("too long".into())),
            Ok(Body::TooSlow) => Err(host("too slow".into())),
            Err(_) if left().is_zero() => Err(host("too slow".into())),
            Err(_) => Err(host("broken off".into())),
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
            let etag = match cached.is_some() {
                true => note.etag.clone(),
                false => String::new(),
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
                    (note.none, note.etag) = (true, String::new());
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
                        Ok(new) if older(&new) => Some("it is older than the one cached".into()),
                        Ok(_) if !write_atomic(&held, text.as_bytes()) => {
                            Some("it could not be kept".into())
                        }
                        Ok(_) => {
                            (note.none, note.etag) = (false, etag);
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
                        let unknown = held.is_none();
                        let held = held.flatten();
                        match pin(d, square, held.as_deref()) {
                            Some((stands, true)) => {
                                hidden += usize::from(unknown);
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

fn pin_path(pins: &Path, (x, y): Square) -> PathBuf {
    pins.join(format!("{ZOOM}_{x}_{y}.json"))
}

/// The square as the job pinned it, if a piece has: its text, or none there.
fn pinned(pins: &Path, square: Square) -> Option<Option<String>> {
    let path = pin_path(pins, square);
    let started = Instant::now();
    loop {
        let raw = std::fs::read(&path).ok()?;
        if raw == NONE {
            return Some(None);
        }
        if let Ok(text) = String::from_utf8(raw) {
            if serde_json::from_str::<serde::de::IgnoredAny>(&text).is_ok() {
                return Some(Some(text));
            }
        }
        // A pin a gone writer left half written stands as none there, for every piece alike.
        let modified = std::fs::metadata(&path).and_then(|m| m.modified());
        let age = modified.ok().and_then(|t| t.elapsed().ok());
        if age.is_some_and(|a| a >= STALE_PIN) || started.elapsed() >= STALE_PIN {
            return Some(None);
        }
        std::thread::sleep(READ_GAP);
    }
}

/// Pins `text` (`None`: none there) unless a piece pinned the square first; what stands, and if ours.
fn pin(pins: &Path, square: Square, text: Option<&str>) -> Option<(Option<String>, bool)> {
    use std::io::{ErrorKind, Write};
    let path = pin_path(pins, square);
    let raw = text.map_or(NONE, str::as_bytes);
    let temp = path.with_extension(format!("{}.tmp", std::process::id()));
    let written = std::fs::create_dir_all(pins).is_ok() && std::fs::write(&temp, raw).is_ok();
    // A link is made whole or not at all, and never over a pin that is there.
    let linked = match written {
        true => std::fs::hard_link(&temp, &path).map_err(|e| e.kind()),
        false => Err(ErrorKind::Unsupported),
    };
    let _ = std::fs::remove_file(&temp);
    match linked {
        Ok(()) => Some((text.map(str::to_string), true)),
        Err(ErrorKind::AlreadyExists) => pinned(pins, square).map(|stands| (stands, false)),
        // No links on this disk: the first to create the file pins; one it leaves half written reads as none.
        Err(_) => {
            let mut new = std::fs::OpenOptions::new();
            match new.write(true).create_new(true).open(&path) {
                Ok(mut f) => match f.write_all(raw) {
                    Ok(()) => Some((text.map(str::to_string), true)),
                    Err(_) => Some((None, true)),
                },
                Err(_) => pinned(pins, square).map(|stands| (stands, false)),
            }
        }
    }
}

#[cfg(test)]
mod tests;
