//! The building entries: published by square of the map and read so that a newer entry never breaks this build.

use super::squares;
use crate::building_values::Record;
use crate::coordinate_system::geographic::LLBBox;
use crate::models_3d::catalogue::client::Turns;
use crate::models_3d::catalogue::index::{shown, static_kind};
use crate::models_3d::published::{now_secs, untimely};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

/// What of the entries this build may use: an entry or a drawing of a higher level is left alone.
pub const LEVEL: u64 = 1;
/// A square's own shape; another shape is published under another name.
const FORMAT: u64 = 1;
// This data is under its own terms, not the code's licence; full text: TERMS.txt at this address.
pub(super) const HOME: &str = "https://tiles.arnisproject.com/entries/v1/";
const TERMS: &str = "TERMS.txt";
const DRAWINGS: &str = "files/";
/// For whoever writes the data: another home to read the squares and their files from, to try
/// them before they are published. Over TLS, or on this machine.
const DEV_HOME_ENV: &str = "ARNIS_BUILDING_ENTRIES_AT";
/// Names the folder where a job pins the squares its pieces read.
pub const HELD_ENV: &str = "ARNIS_BUILDING_ENTRIES";
/// That folder, in the job's own.
const PINS: &str = "building_entries";
/// Entries are 2 to 6 KB: room for 1,400 to 4,000 buildings in one square; the bake refuses more.
pub(super) const MAX_SQUARE_BYTES: u64 = 8 * 1024 * 1024;
const MAX_ENTRIES: usize = 100_000;
const MAX_ID: usize = 64;
const MAX_REPLACED: usize = 64;
const MAX_CREDITS: usize = 16;
/// Largest drawing file taken.
pub const MAX_DRAWING_BYTES: u64 = 8 * 1024 * 1024;
/// Most kinds of block a drawing's entry lists; a longer list is not read.
const MAX_BLOCKS: usize = 1024;

type ElementKey = (&'static str, u64);

/// A building's drawing as its entry names it.
#[derive(Debug, Clone, PartialEq)]
pub struct Drawing {
    /// The `--rotation` of the world it was made in.
    pub turn: f64,
    /// `"turns": "any"`: it also goes into a world no quarter turn fits, its cells moved to
    /// that turn. Without it, or with any other word, only near a quarter turn from `turn`.
    pub turns_freely: bool,
    pub url: String,
    pub sha256: String,
    pub bytes: u64,
    pub size: [i32; 3],
    pub origin: [i32; 3],
    /// The kinds of block the entry says it uses, where it says so; the file itself is checked.
    pub blocks: Vec<String>,
    /// Whether it stands level on a slope, as a building on its own platform does.
    pub levelled: bool,
}

/// A building's front relief as its entry names it: one file per width it is made in.
#[derive(Debug, Clone, PartialEq)]
pub struct ReliefRef {
    /// The front's chain of outline nodes, left to right as seen from the street: (lat, lon).
    pub front: Vec<(f64, f64)>,
    /// Metres along the front from its left end that the relief's columns cover.
    pub span: Option<(f64, f64)>,
    pub variants: Vec<Variant>,
}

/// One width of a relief: its column count, where the entry gives it, and its file.
#[derive(Debug, Clone, PartialEq)]
pub struct Variant {
    pub columns: Option<usize>,
    pub url: String,
    pub sha256: String,
    pub bytes: u64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Credit {
    pub text: String,
    pub url: Option<String>,
}

/// One entry this build may use.
#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    pub id: String,
    pub name: String,
    pub replaces: Vec<ElementKey>,
    pub lat: f64,
    pub lon: f64,
    /// Building-values records, each for one of the replaced buildings.
    pub values: Vec<Record>,
    /// None also where the drawing is of a higher level or does not hold.
    pub drawing: Option<Drawing>,
    /// Likewise the front relief.
    pub relief: Option<ReliefRef>,
    pub credits: Vec<Credit>,
}

impl Entry {
    /// The credits as a run prints them, empty without any.
    pub fn credits_shown(&self) -> String {
        let one = |c: &Credit| match &c.url {
            Some(url) => format!(
                "{} {}",
                crate::models_3d::catalogue::index::shown_credit(&c.text),
                shown(url)
            ),
            None => crate::models_3d::catalogue::index::shown_credit(&c.text),
        };
        self.credits.iter().map(one).collect::<Vec<_>>().join("; ")
    }
}

/// Entries as read: those this build may use, and what was left out.
#[derive(Default)]
pub struct Entries {
    pub as_of: String,
    pub entries: Vec<Entry>,
    /// What was left out in reading them.
    pub notes: Vec<String>,
    /// Why it is no list, if it is none.
    fault: Option<String>,
    by_element: HashMap<ElementKey, usize>,
    /// Ids found in more than one square, a fault of the data: the first square's copy is read.
    doubled: Vec<String>,
}

fn number(v: &Value, what: &str) -> Result<f64, String> {
    v.as_f64()
        .filter(|n| n.is_finite())
        .ok_or(format!("its {what} is no number"))
}

fn place(lat: &Value, lon: &Value) -> Result<(f64, f64), String> {
    let (lat, lon) = (number(lat, "anchor")?, number(lon, "anchor")?);
    if lat.abs() <= 90.0 && lon.abs() <= 180.0 {
        Ok((lat, lon))
    } else {
        Err("its anchor is no place".to_string())
    }
}

fn whole3(v: &Value, what: &str) -> Result<[i64; 3], String> {
    let read = || {
        let a = v.as_array().filter(|a| a.len() == 3)?;
        Some([a[0].as_i64()?, a[1].as_i64()?, a[2].as_i64()?])
    };
    read().ok_or(format!("its {what} is not three whole numbers"))
}

impl Drawing {
    /// Whether it goes into a world of this rotation.
    pub fn fits(&self, rotation: f64) -> bool {
        self.turns_freely || crate::landmarks::quarter_turns(self.turn, rotation).is_some()
    }

    /// The drawing of an entry, `None` when it is of a higher level than this build's.
    fn read(v: &Value, home: &str) -> Result<Option<Drawing>, String> {
        let level = v["level"].as_u64().ok_or("it has no level")?;
        if level > LEVEL {
            return Ok(None);
        }
        let turn = number(&v["turn"], "turn")?;
        if turn.abs() > 360.0 {
            return Err("its turn is no angle".to_string());
        }
        let hex = |b: u8| b.is_ascii_digit() || (b'a'..=b'f').contains(&b);
        let sha256 = v["sha256"].as_str().unwrap_or_default();
        if sha256.len() != 64 || !sha256.bytes().all(hex) {
            return Err("its checksum is malformed".to_string());
        }
        let bytes = v["bytes"].as_u64().unwrap_or(0);
        if bytes == 0 || bytes > MAX_DRAWING_BYTES {
            return Err("its file has no size or is too large".to_string());
        }
        // A changed drawing is another file: the address holds the checksum.
        let url = v["url"].as_str().unwrap_or_default();
        if url != format!("{home}{DRAWINGS}{sha256}.schem") || !under(home, url) {
            return Err("its file is not at the list's own address".to_string());
        }
        let size = whole3(&v["size"], "size")?;
        let most = crate::landmarks::MAX_DRAWING_SIZE.map(i64::from);
        if !size
            .iter()
            .zip(most)
            .all(|(s, most)| (1..=most).contains(s))
        {
            return Err("its size is not a building's".to_string());
        }
        let origin = whole3(&v["origin"], "origin")?;
        let cellar = i64::from(crate::landmarks::MAX_CELLAR);
        if !origin.iter().zip(size).all(|(o, s)| (0..s).contains(o)) || origin[1] > cellar {
            return Err("its origin lies outside it or too deep in it".to_string());
        }
        let blocks = match &v["blocks"] {
            Value::Array(names) if names.len() <= MAX_BLOCKS => {
                let names = names.iter().filter_map(Value::as_str);
                names.map(str::to_string).collect()
            }
            _ => Vec::new(),
        };
        Ok(Some(Drawing {
            levelled: v["levelled"].as_bool().unwrap_or(false),
            turns_freely: v["turns"].as_str() == Some("any"),
            blocks,
            turn,
            url: url.to_string(),
            sha256: sha256.to_string(),
            bytes,
            size: size.map(|s| s as i32),
            origin: origin.map(|o| o as i32),
        }))
    }
}

/// Most nodes a relief's front runs through, and most widths it is made in.
const MAX_FRONT_NODES: usize = 32;
/// Farthest a front's node may lie from the entry's anchor, and the longest chain, in metres.
const MAX_FRONT_REACH_M: f64 = 500.0;
const MAX_CHAIN_M: f64 = 1100.0;
const MAX_VARIANTS: usize = 64;

/// Checksum, size and address of a file under `home`'s `files/` with the ending `ext`.
fn listed_file(
    v: &Value,
    home: &str,
    ext: &str,
    most: u64,
) -> Result<(String, String, u64), String> {
    let hex = |b: u8| b.is_ascii_digit() || (b'a'..=b'f').contains(&b);
    let sha256 = v["sha256"].as_str().unwrap_or_default();
    if sha256.len() != 64 || !sha256.bytes().all(hex) {
        return Err("its checksum is malformed".to_string());
    }
    let bytes = v["bytes"].as_u64().unwrap_or(0);
    if bytes == 0 || bytes > most {
        return Err("its file has no size or is too large".to_string());
    }
    let url = v["url"].as_str().unwrap_or_default();
    if url != format!("{home}{DRAWINGS}{sha256}.{ext}") || !under(home, url) {
        return Err("its file is not at the list's own address".to_string());
    }
    Ok((url.to_string(), sha256.to_string(), bytes))
}

impl ReliefRef {
    /// The relief of an entry, `None` when it is of a higher level than this build's.
    fn read(v: &Value, home: &str, anchor: (f64, f64)) -> Result<Option<ReliefRef>, String> {
        let level = v["level"].as_u64().ok_or("it has no level")?;
        if level > LEVEL {
            return Ok(None);
        }
        let variant = |v: &Value| -> Result<Variant, String> {
            let (url, sha256, bytes) =
                listed_file(v, home, "relief", super::relief::MAX_RELIEF_BYTES)?;
            let columns = match &v["columns"] {
                Value::Null => None,
                n => match n.as_u64() {
                    Some(n @ 1..=256) => Some(n as usize),
                    _ => return Err("a width of it is no column count".to_string()),
                },
            };
            Ok(Variant {
                columns,
                url,
                sha256,
                bytes,
            })
        };
        let variants = match &v["variants"] {
            Value::Null => vec![variant(v)?],
            Value::Array(listed) if (1..=MAX_VARIANTS).contains(&listed.len()) => {
                let variants = listed.iter().map(variant).collect::<Result<Vec<_>, _>>()?;
                let mut counts: Vec<Option<usize>> = variants.iter().map(|v| v.columns).collect();
                counts.sort_unstable();
                counts.dedup();
                if counts.len() != variants.len() || counts.contains(&None) {
                    return Err("its widths are not each a column count of their own".to_string());
                }
                variants
            }
            _ => return Err("its widths are no list".to_string()),
        };
        let span = match &v["span"] {
            Value::Null => None,
            span => {
                let (a, b) = (number(&span[0], "span")?, number(&span[1], "span")?);
                if !(a < b && a >= -1.0 && b - a <= 1000.0) {
                    return Err("its span is no stretch of its front".to_string());
                }
                Some((a, b))
            }
        };
        if variants.len() > 1 && span.is_none() {
            return Err("it has widths but no span to choose one by".to_string());
        }
        let points = v["front"].as_array().map_or(&[][..], Vec::as_slice);
        if !(2..=MAX_FRONT_NODES).contains(&points.len()) {
            return Err("its front is no chain of nodes".to_string());
        }
        let front = points
            .iter()
            .map(|p| place(&p[0], &p[1]))
            .collect::<Result<Vec<_>, _>>()?;
        if front.windows(2).any(|w| w[0] == w[1]) {
            return Err("its front is no chain of nodes".to_string());
        }
        // Metres between two map points, near enough for a building's front.
        let metres = |a: (f64, f64), b: (f64, f64)| {
            let k = 111_320.0;
            ((a.0 - b.0) * k).hypot((a.1 - b.1) * k * a.0.to_radians().cos())
        };
        let chain: f64 = front.windows(2).map(|w| metres(w[0], w[1])).sum();
        let near = front
            .iter()
            .all(|&p| p.0.abs() <= 85.0 && metres(p, anchor) <= MAX_FRONT_REACH_M);
        if !near || chain > MAX_CHAIN_M {
            return Err("its front is no chain near its anchor".to_string());
        }
        Ok(Some(ReliefRef {
            front,
            span,
            variants,
        }))
    }
}

/// One record of an entry's values, in the form of a building-values file. A field in a form
/// this build does not read is left out as one it does not know is.
fn read_values(
    v: &Value,
    entry: &str,
    replaces: &[ElementKey],
    anchor: (f64, f64),
) -> Option<Record> {
    let mut known = serde_json::Map::new();
    for (key, value) in v.as_object()? {
        let alone: serde_json::Map<String, Value> =
            std::iter::once((key.clone(), value.clone())).collect();
        if serde_json::from_value::<Record>(Value::Object(alone)).is_ok() {
            known.insert(key.clone(), value.clone());
        }
    }
    let mut record: Record = serde_json::from_value(Value::Object(known)).ok()?;
    if !replaces.contains(&record.element()?) {
        return None;
    }
    // Without a point of its own the record goes by the entry's.
    let [lat, lon] = record.anchor.unwrap_or([anchor.0, anchor.1]);
    if !(lat.abs() <= 90.0 && lon.abs() <= 180.0) {
        return None;
    }
    record.anchor = Some([lat, lon]);
    record.entry = Some(entry.to_string());
    record.replaces = replaces.to_vec();
    Some(record)
}

impl Entry {
    /// An entry and what was left out of it; `Ok(None)` when it is of a higher level than this
    /// build's; an error when it does not hold.
    fn read(v: &Value, home: &str) -> Result<Option<(Entry, Vec<String>)>, String> {
        let level = v["level"].as_u64().ok_or("it has no level")?;
        if level > LEVEL {
            return Ok(None);
        }
        let id = v["id"].as_str().unwrap_or_default();
        if !(1..=MAX_ID).contains(&id.len()) || !id.bytes().all(|b| b.is_ascii_graphic()) {
            return Err("its id is not 1 to 64 printable characters".to_string());
        }
        let mut notes = Vec::new();
        // Cleaned here, so that no line of a run prints what the list wrote as it stands.
        let name = match &v["name"] {
            Value::String(name) if !shown(name).trim().is_empty() => shown(name),
            Value::Null => id.to_string(),
            _ => {
                notes.push("its name is left out".to_string());
                id.to_string()
            }
        };
        let listed = v["replaces"].as_array().map_or(&[][..], Vec::as_slice);
        if listed.is_empty() || listed.len() > MAX_REPLACED {
            return Err("it replaces no element or more than a building has".to_string());
        }
        let mut replaces: Vec<ElementKey> = Vec::new();
        for element in listed {
            let kind = element["type"].as_str().and_then(static_kind);
            match (kind, element["id"].as_u64()) {
                (Some(kind @ ("way" | "relation")), Some(id)) if id > 0 => {
                    if !replaces.contains(&(kind, id)) {
                        replaces.push((kind, id));
                    }
                }
                _ => return Err("it replaces what is no way or relation".to_string()),
            }
        }
        let anchor = place(&v["anchor"]["lat"], &v["anchor"]["lon"])?;
        let mut values = Vec::new();
        match &v["values"] {
            Value::Null => {}
            Value::Array(records) if records.len() <= MAX_REPLACED => {
                for record in records {
                    match read_values(record, id, &replaces, anchor) {
                        Some(record) => values.push(record),
                        None => notes.push("values of it are left out".to_string()),
                    }
                }
            }
            _ => notes.push("its values are left out".to_string()),
        }
        let drawing = match &v["drawing"] {
            Value::Null => None,
            drawing => Drawing::read(drawing, home).unwrap_or_else(|why| {
                notes.push(format!("its drawing is left out: {why}"));
                None
            }),
        };
        let relief = match &v["relief"] {
            Value::Null => None,
            relief => ReliefRef::read(relief, home, anchor).unwrap_or_else(|why| {
                notes.push(format!("its relief is left out: {why}"));
                None
            }),
        };
        let mut credits = Vec::new();
        match &v["credits"] {
            Value::Null => {}
            Value::Array(listed) if listed.len() <= MAX_CREDITS => {
                for credit in listed {
                    let text = credit["text"].as_str().map(str::trim).unwrap_or_default();
                    let url = match &credit["url"] {
                        Value::Null => Some(None),
                        Value::String(url) if web_address(url) => Some(Some(url.clone())),
                        _ => None,
                    };
                    match url.filter(|_| !text.is_empty()) {
                        Some(url) => credits.push(Credit {
                            text: text.to_string(),
                            url,
                        }),
                        None => notes.push("a credit of it is left out".to_string()),
                    }
                }
            }
            _ => notes.push("its credits are left out".to_string()),
        }
        // Left empty it would only keep a later entry off its building.
        if values.is_empty() && drawing.is_none() && relief.is_none() {
            return Err("it has neither values nor a drawing this build reads".to_string());
        }
        // One line a cause, however often it comes.
        notes.sort();
        notes.dedup();
        let entry = Entry {
            id: id.to_string(),
            name,
            replaces,
            lat: anchor.0,
            lon: anchor.1,
            values,
            drawing,
            relief,
            credits,
        };
        Ok(Some((entry, notes)))
    }
}

fn web_address(url: &str) -> bool {
    reqwest::Url::parse(url).is_ok_and(|u| matches!(u.scheme(), "https" | "http"))
}

/// Whether `url` lies under `home`: the same host and port, over TLS unless `home` is this
/// machine, nothing but a path.
pub(super) fn under(home: &str, url: &str) -> bool {
    let (Ok(home), Ok(url)) = (reqwest::Url::parse(home), reqwest::Url::parse(url)) else {
        return false;
    };
    let local = matches!(home.host_str(), Some("127.0.0.1" | "localhost"));
    (url.scheme() == "https" || (local && url.scheme() == "http"))
        && url.scheme() == home.scheme()
        && url.host_str() == home.host_str()
        && url.port() == home.port()
        && url.username().is_empty()
        && url.password().is_none()
        && url.query().is_none()
        && url.fragment().is_none()
        && url.path().starts_with(home.path())
}

impl Entries {
    /// Reads a list in whatever state: an entry that does not hold is left out and noted, an
    /// entry or drawing of a higher level is left alone, a field not known is ignored.
    pub fn read(raw: &str, home: &str) -> Entries {
        let mut list = Entries::default();
        let doc = match serde_json::from_str::<Value>(raw) {
            Ok(doc) => doc,
            Err(e) => {
                list.fault = Some(format!("it is not a list ({e})"));
                return list;
            }
        };
        if doc["format"].as_u64() != Some(FORMAT) {
            let format = shown(&doc["format"].to_string());
            list.fault = Some(format!(
                "it is format {format}, and this build reads {FORMAT}"
            ));
            return list;
        }
        let Some(items) = doc["entries"].as_array().filter(|e| e.len() <= MAX_ENTRIES) else {
            list.fault = Some("it holds no entries or more than a list holds".to_string());
            return list;
        };
        list.as_of = doc["as_of"].as_str().unwrap_or_default().to_string();
        let mut ids: HashSet<String> = HashSet::new();
        for item in items {
            let id = shown(item["id"].as_str().unwrap_or("an entry"));
            match Entry::read(item, home) {
                Ok(None) => {}
                Ok(Some((entry, _))) if !ids.insert(entry.id.clone()) => {
                    list.notes.push(format!("{id}: its id is listed twice"));
                }
                // The first to list an element keeps it, so no two entries build one building.
                Ok(Some((entry, _)))
                    if entry
                        .replaces
                        .iter()
                        .any(|k| list.by_element.contains_key(k)) =>
                {
                    list.notes
                        .push(format!("{id}: an earlier entry replaces an element of it"));
                }
                Ok(Some((entry, notes))) => {
                    list.notes
                        .extend(notes.iter().map(|note| format!("{id}: {note}")));
                    for key in &entry.replaces {
                        list.by_element.insert(*key, list.entries.len());
                    }
                    list.entries.push(entry);
                }
                Err(why) => list.notes.push(format!("{id}: {why}")),
            }
        }
        list
    }

    /// A square's entries as read at `now`, or why none of it is taken.
    pub(super) fn square(raw: &str, home: &str, now: u64) -> Result<Entries, String> {
        let list = Entries::read(raw, home);
        match list.fault.clone() {
            Some(why) => Err(why),
            None => match untimely(&list.as_of, now) {
                Some(why) => Err(why.to_string()),
                None => Ok(list),
            },
        }
    }

    /// Several squares' entries as one list, at most `MAX_ENTRIES`; each entry has one square.
    pub(super) fn merged(squares: Vec<Entries>) -> Entries {
        let mut list = Entries::default();
        let mut ids: HashSet<String> = HashSet::new();
        for square in squares {
            list.as_of = list.as_of.max(square.as_of);
            list.notes.extend(square.notes);
            for entry in square.entries {
                if !ids.insert(entry.id.clone()) {
                    list.doubled.push(entry.id);
                    continue;
                }
                if entry
                    .replaces
                    .iter()
                    .any(|k| list.by_element.contains_key(k))
                {
                    list.notes.push(format!(
                        "{}: an earlier entry replaces an element of it",
                        entry.id
                    ));
                    continue;
                }
                if list.entries.len() == MAX_ENTRIES {
                    list.notes
                        .push("more entries than a run reads: the rest are left out".to_string());
                    break;
                }
                for key in &entry.replaces {
                    list.by_element.insert(*key, list.entries.len());
                }
                list.entries.push(entry);
            }
        }
        let mut said = HashSet::new();
        list.notes.retain(|note| said.insert(note.clone()));
        list
    }

    /// The one line a run says about ids in more than one square, if any.
    fn doubled_said(&self) -> Option<String> {
        let first = self.doubled.first()?;
        let n = self.doubled.len();
        Some(format!(
            "Building entries: {n} in more than one square, the first {first}; each is read from the first square"
        ))
    }

    /// The entry that replaces this element.
    pub fn entry_for(&self, kind: &str, id: u64) -> Option<usize> {
        self.by_element.get(&(static_kind(kind)?, id)).copied()
    }

    /// The one line a run says about what `read` left out, if anything.
    fn said(&self) -> Option<String> {
        let first = self.notes.first()?;
        let n = self.notes.len();
        Some(format!("Building entries: {n} left out, the first {first}"))
    }
}

/// Where the squares and their files are read from, and whether that is a developer's own home.
struct Home {
    base: String,
    dev: bool,
}

fn home_of(dev: Option<String>) -> Home {
    let dev = dev.map(|base| match base.ends_with('/') {
        true => base,
        false => format!("{base}/"),
    });
    match dev {
        Some(base) if under(&base, &format!("{base}{TERMS}")) => Home { base, dev: true },
        Some(base) => {
            eprintln!("{DEV_HOME_ENV}={base} is no address over TLS or on this machine: not used");
            home_of(None)
        }
        None => Home {
            base: HOME.to_string(),
            dev: false,
        },
    }
}

fn home() -> &'static Home {
    static AT: OnceLock<Home> = OnceLock::new();
    AT.get_or_init(|| {
        let home = home_of(std::env::var(DEV_HOME_ENV).ok().filter(|v| !v.is_empty()));
        if let Some(line) = home.said() {
            println!("    {line}");
        }
        home
    })
}

impl Home {
    /// The line a run says when it reads a developer's home.
    fn said(&self) -> Option<String> {
        self.dev
            .then(|| format!("Building entries from {} ({DEV_HOME_ENV})", self.base))
    }
}

/// Whether a drawing may be asked for at `url`.
pub(super) fn at_home(url: &str) -> bool {
    under(&home().base, url)
}

/// Whether `url` is on the project's own host, which no test asks.
pub(super) fn published(url: &str) -> bool {
    under(HOME, url)
}

/// The cache folder: the squares and the notes about asking for them, and the files by checksum.
pub(crate) fn cache_root() -> PathBuf {
    let name = match home().dev {
        true => "arnis/building_entries_dev",
        false => "arnis/building_entries",
    };
    crate::elevation::cache::user_cache_dir()
        .map(|d| d.join(name))
        .unwrap_or_else(|| PathBuf::from("./.arnis_building_entries_cache"))
}

/// Least pause between two requests to the entries' host, from any process of this machine.
pub(super) const GAP: Duration = Duration::from_millis(300);
pub(super) static TURNS: Turns = Turns::across(pace_file);

fn pace_file() -> PathBuf {
    cache_root().join("pace")
}

/// The User-Agent of every request to the entries' host, which turns away any other.
pub(super) fn agent() -> &'static str {
    static AGENT: OnceLock<String> = OnceLock::new();
    AGENT.get_or_init(crate::retrieve_data::osm_user_agent)
}

/// How this run asks for squares.
fn asker<'a>(cache: &'a Path, home: &'a str) -> squares::Asker<'a> {
    squares::Asker {
        home,
        cache,
        turns: &TURNS,
        gap: GAP,
        deadline: crate::models_3d::published::DEADLINE,
        step: squares::STEP_TIMEOUT,
        now: now_secs(),
        online: !crate::net::offline_mode(),
    }
}

/// The area whose entries a run reads, by run.
static AREA: Mutex<Option<(u64, LLBBox)>> = Mutex::new(None);

/// The entries of this run: read once, at the first call, and the same to the run's end.
pub fn snapshot() -> Arc<Entries> {
    static TAKEN: Mutex<Option<(u64, Arc<Entries>)>> = Mutex::new(None);
    let mut taken = TAKEN.lock().unwrap_or_else(|e| e.into_inner());
    let run = crate::net::run_number();
    if let Some((_, list)) = taken.as_ref().filter(|(of, _)| *of == run) {
        return list.clone();
    }
    let area = *AREA.lock().unwrap_or_else(|e| e.into_inner());
    let area = area.filter(|(of, _)| *of == run).map(|(_, area)| area);
    let list = Arc::new(area.map(|area| of_area(&area)).unwrap_or_default());
    *taken = Some((run, list.clone()));
    list
}

/// The entries of `area`, square by square; a piece of a job reads the squares the job pinned.
fn of_area(area: &LLBBox) -> Entries {
    let squares = match squares::of(area) {
        Ok(squares) => squares,
        Err(line) => {
            println!("    {line}");
            return Entries::default();
        }
    };
    let pins = std::env::var_os(HELD_ENV).filter(|v| !v.is_empty());
    // No test asks the host or reads this machine's cache.
    if cfg!(test) && pins.is_none() {
        return Entries::default();
    }
    let cache = cache_root();
    let pins = pins.map(PathBuf::from);
    let pins = match &pins {
        Some(dir) => squares::Pins::Piece(dir),
        None => squares::Pins::Off,
    };
    let taken = squares::take(&asker(&cache, &home().base), pins, &squares);
    let mut lines = taken.said();
    let list = taken.list;
    lines.extend(list.doubled_said().into_iter().chain(list.said()));
    for line in lines {
        println!("    {line}");
    }
    list
}

/// Takes this run's entries of `area` on a thread of its own, while the map data downloads.
pub fn read_list_meanwhile(area: LLBBox) {
    *AREA.lock().unwrap_or_else(|e| e.into_inner()) = Some((crate::net::run_number(), area));
    std::thread::spawn(snapshot);
}

/// Makes the job's folder of pins and pins the squares of `area` known now; the variable to hand the pieces.
pub fn hold_for_pieces(job_dir: &Path, area: &LLBBox) -> Option<(&'static str, String)> {
    let cache = cache_root();
    // No test asks the host or reads this machine's cache.
    let at = (!cfg!(test)).then(|| asker(&cache, &home().base));
    hold(job_dir, area, at.as_ref())
}

/// `hold_for_pieces`, asking by `at`, if given.
pub(super) fn hold(
    job_dir: &Path,
    area: &LLBBox,
    at: Option<&squares::Asker>,
) -> Option<(&'static str, String)> {
    let pins = job_dir.join(PINS);
    std::fs::create_dir_all(&pins).ok()?;
    // Where the job spans too many squares, each piece pins its own.
    if let (Some(at), Ok(squares)) = (at, squares::of(area)) {
        let taken = squares::take(at, squares::Pins::Start(&pins), &squares);
        for line in taken.said() {
            println!("    {line}");
        }
    }
    Some((HELD_ENV, pins.to_string_lossy().into_owned()))
}

#[cfg(test)]
mod tests;
