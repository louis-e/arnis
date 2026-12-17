//! The entries by square of the web map at zoom 8: each square's answer kept on disk and asked
//! for again at most once a day, a square without entries included, one request after another.

use super::list::{self, Entries, MAX_SQUARE_BYTES};
use crate::coordinate_system::geographic::LLBBox;
use crate::elevation::cache::write_atomic;
use crate::models_3d::catalogue::client::Turns;
use crate::models_3d::catalogue::index::shown;
use crate::models_3d::published::{locked, FRESH_SECS, RETRY_SECS};
use crate::models_3d::{read_body, Body};
use reqwest::blocking::Client;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

pub const ZOOM: u8 = 8;
/// Most squares one run reads; a larger area reads none.
pub const MAX_SQUARES: usize = 32;
/// What each square to ask for adds to the time a run gives its squares.
const PER_SQUARE: Duration = Duration::from_millis(500);
const STEP_TIMEOUT: Duration = Duration::from_secs(10);
const NOTE_VERSION: u32 = 1;
/// What a job pins for a square the host has no file for.
const NONE: &[u8] = b"none";
/// How often and how far apart a pin being written is read again.
const READS: u32 = 20;
const READ_GAP: Duration = Duration::from_millis(10);

/// A square's column and row.
pub type Square = (u32, u32);

/// The squares `area` touches, column by column; `None` past `MAX_SQUARES`.
pub fn of(area: &LLBBox) -> Option<Vec<Square>> {
    let (x0, x1, y0, y1) = crate::overture::pmtiles::tile_range(area, ZOOM);
    let count = (x1 - x0 + 1) as usize * (y1 - y0 + 1) as usize;
    (count <= MAX_SQUARES).then(|| {
        (x0..=x1)
            .flat_map(|x| (y0..=y1).map(move |y| (x, y)))
            .collect()
    })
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

/// What a run took of its squares, and how asking for them went.
pub(super) struct Taken {
    /// The squares' entries as one list.
    pub list: Entries,
    pub asked: usize,
    /// Why asking stopped or a square was not kept, the first time.
    pub failed: Option<String>,
}

impl Taken {
    /// The one line a run says about asking, if it asked.
    pub fn said(&self) -> Option<String> {
        if let Some(why) = &self.failed {
            return Some(format!(
                "Building entries not refreshed ({}): using what is cached",
                shown(why)
            ));
        }
        if self.asked == 0 {
            return None;
        }
        Some(match self.list.entries.len() {
            0 => "Building entries read: none in this area".to_string(),
            n => format!(
                "Building entries read: {n} in this area as of {}",
                shown(&self.list.as_of)
            ),
        })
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

    /// The square as this machine holds it: its text, none there, or nothing known.
    fn held(&self, square: Square) -> Option<Option<String>> {
        if self.note(square).none {
            return Some(None);
        }
        let raw = std::fs::read(self.file(square)).ok()?;
        Some(Some(String::from_utf8(raw).ok()?))
    }

    /// One conditional request for a square; an error is the host's failing.
    fn ask(&self, square: Square, etag: &str, deadline: Instant) -> Result<Answer, String> {
        let url = self.url(square);
        // No test asks the project's host.
        if cfg!(test) && list::published(&url) {
            return Err("not asked for in a test".into());
        }
        let client = client()?;
        let left = || deadline.saturating_duration_since(Instant::now());
        let _turn = self.turns.take(self.gap, deadline).ok_or("out of time")?;
        let _permit = crate::net::request_permit_within(left()).ok_or("no free request slot")?;
        if left().is_zero() {
            return Err("out of time".into());
        }
        let mut request = client.get(&url).timeout(left());
        if !etag.is_empty() {
            request = request.header(reqwest::header::IF_NONE_MATCH, etag);
        }
        let resp = request.send().map_err(|e| crate::net::failure_kind(&e))?;
        match resp.status() {
            reqwest::StatusCode::NOT_MODIFIED => return Ok(Answer::Same),
            reqwest::StatusCode::NOT_FOUND => return Ok(Answer::Gone),
            s if !s.is_success() => return Err(format!("HTTP {}", s.as_u16())),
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
            Ok(Body::TooSlow) => Err("too slow".into()),
            Err(_) if left().is_zero() => Err("too slow".into()),
            Err(_) => Err("broken off".into()),
        }
    }

    /// Asks for the squares still due, one after another, while no other process does; stops
    /// at the host's first failure. How many were asked, and the first reason one was not kept.
    fn ask_due(&self, due: &[Square]) -> (usize, Option<String>) {
        let lock = self.cache.join("squares").join("asking.lock");
        let _ = std::fs::create_dir_all(self.cache.join("squares"));
        // Another process may be asking: it is waited for as long as it may take.
        let longest = Instant::now() + self.deadline + PER_SQUARE * MAX_SQUARES as u32;
        let Some(_lock) = locked(&lock, longest) else {
            return (0, Some("another process held the squares too long".into()));
        };
        let deadline = Instant::now() + self.deadline + PER_SQUARE * due.len() as u32;
        let (mut asked, mut failed) = (0, None);
        for &square in due {
            let mut note = self.note(square);
            if !note.due(self.now) {
                continue;
            }
            let held = self.file(square);
            // Without the square on disk its tag would only hide it.
            let etag = match !note.none && held.exists() {
                true => note.etag.clone(),
                false => String::new(),
            };
            (note.version, note.tried_at, note.failed) = (NOTE_VERSION, self.now, true);
            asked += 1;
            let why = match self.ask(square, &etag, deadline) {
                Ok(Answer::Same) => None,
                Ok(Answer::Gone) => {
                    let _ = std::fs::remove_file(&held);
                    (note.none, note.etag) = (true, String::new());
                    None
                }
                Ok(Answer::New { text, etag }) => {
                    match Entries::square(&text, self.home, self.now) {
                        Err(why) => Some(why),
                        Ok(_) if !write_atomic(&held, text.as_bytes()) => {
                            Some("it could not be kept".into())
                        }
                        Ok(_) => {
                            (note.none, note.etag) = (false, etag);
                            None
                        }
                    }
                }
                Ok(Answer::Unfit(why)) => Some(why),
                Err(why) => {
                    self.keep(square, &note);
                    return (asked, failed.or(Some(why)));
                }
            };
            note.failed = why.is_some();
            failed = failed.or(why);
            self.keep(square, &note);
        }
        (asked, failed)
    }
}

/// The squares' entries as one list, each square from the job's pins where `pins` holds them,
/// else from the cache after asking for those due. The first piece of a job to read a square
/// pins what it holds of it, nothing included, so that every piece reads the same.
pub(super) fn take(at: &Asker, pins: Option<&Path>, squares: &[Square]) -> Taken {
    let pinned: Vec<Option<Option<String>>> = squares
        .iter()
        .map(|&sq| pins.and_then(|p| pinned(p, sq)))
        .collect();
    let due: Vec<Square> = squares
        .iter()
        .zip(&pinned)
        .filter(|&(&sq, p)| p.is_none() && at.online && at.note(sq).due(at.now))
        .map(|(&sq, _)| sq)
        .collect();
    let (asked, failed) = match due.is_empty() {
        true => (0, None),
        false => at.ask_due(&due),
    };
    let read = |text: &str| Entries::square(text, at.home, at.now).ok();
    let mut taken = Vec::new();
    for (&square, pinned) in squares.iter().zip(pinned) {
        let text = match pinned {
            Some(text) => text,
            None => {
                let held = at.held(square).flatten().filter(|t| read(t).is_some());
                match pins {
                    Some(pins) => pin(pins, square, held.as_deref()).unwrap_or(held),
                    None => held,
                }
            }
        };
        taken.extend(text.as_deref().and_then(read));
    }
    Taken {
        list: Entries::merged(taken),
        asked,
        failed,
    }
}

fn pin_path(pins: &Path, (x, y): Square) -> PathBuf {
    pins.join(format!("{ZOOM}_{x}_{y}.json"))
}

/// The square as the job pinned it, if a piece has: its text, or none there.
fn pinned(pins: &Path, square: Square) -> Option<Option<String>> {
    let path = pin_path(pins, square);
    // A pin not yet whole is one being written where the disk has no links.
    for _ in 0..READS {
        let raw = std::fs::read(&path).ok()?;
        if raw == NONE {
            return Some(None);
        }
        if let Ok(text) = String::from_utf8(raw) {
            if serde_json::from_str::<serde::de::IgnoredAny>(&text).is_ok() {
                return Some(Some(text));
            }
        }
        std::thread::sleep(READ_GAP);
    }
    None
}

/// Pins `text` (`None`: no entries there) unless a piece pinned the square first; what stands.
fn pin(pins: &Path, square: Square, text: Option<&str>) -> Option<Option<String>> {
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
    let first = match linked {
        Ok(()) => true,
        Err(ErrorKind::AlreadyExists) => false,
        Err(_) => {
            let mut new = std::fs::OpenOptions::new();
            let made = new.write(true).create_new(true).open(&path);
            made.is_ok_and(|mut f| f.write_all(raw).is_ok())
        }
    };
    match first {
        true => Some(text.map(str::to_string)),
        false => pinned(pins, square),
    }
}

#[cfg(test)]
mod tests;
