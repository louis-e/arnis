//! An entry's part in a run: its drawing fetched, judged and handed to the landmark placer
//! where the world fits it, else its building left to the generator and its values.

use super::list::{self, Entries, Entry, MAX_DRAWING_BYTES};
use crate::args::Args;
use crate::coordinate_system::geographic::LLBBox;
use crate::landmarks::{self, quarter_turns, LandmarkPrescan};
use crate::models_3d::catalogue::client::{
    budget_for, fetch_listed, held, Format, Host, Listed, Miss, Rules, Turns,
};
use crate::models_3d::catalogue::decisions::Decisions;
use crate::models_3d::catalogue::index::shown;
use crate::osm_parser::ProcessedElement;
use colored::Colorize;
use std::collections::{BTreeMap, HashSet};
use std::path::Path;
use std::time::Duration;

type ElementKey = (&'static str, u64);

static HOST: Host = Host::new();
static TURNS: Turns = Turns::new();
/// Least pause between two requests for a drawing.
const GAP: Duration = Duration::from_millis(100);
const SCHEM: Format = Format {
    ext: "schem",
    name: "drawing",
    is: |bytes| bytes.len() > 18 && bytes[..2] == [0x1f, 0x8b],
    max_bytes: MAX_DRAWING_BYTES,
};

/// How a run downloads a drawing of `bytes`.
fn run_rules(bytes: u64) -> Rules<'static> {
    Rules {
        host: &HOST,
        turns: &TURNS,
        source: "the entries' host",
        format: &SCHEM,
        allowed: list::at_home,
        budget: budget_for(bytes),
        head: None,
        gap: GAP,
        end: None,
        tallied: false,
    }
}

/// The drawing's file from the cache or its address, or why it is not to be had. None of the
/// reasons stops a run: the generator builds the building.
fn fetch(
    dir: &Path,
    entry: &Entry,
    drawing: &list::Drawing,
    rules: &Rules,
) -> Result<Vec<u8>, String> {
    let file = Listed {
        what: format!("drawing of {}", shown(&entry.name)),
        url: &drawing.url,
        sha256: &drawing.sha256,
        bytes: drawing.bytes,
    };
    // No test asks the project's host.
    if cfg!(test) && list::published(&drawing.url) && held(dir, &file, rules.format).is_none() {
        return Err("not asked for in a test".to_string());
    }
    fetch_listed(dir, &file, rules).map_err(|miss| match miss {
        Miss::Offline => "it is not in the cache and the run is offline".to_string(),
        Miss::HostDown => "the entries' host failed earlier in this run".to_string(),
        Miss::Changed => "the file at its address is not the one listed".to_string(),
        Miss::OutOfTime(_) => "this run's time for downloads is spent".to_string(),
        Miss::Fetch(e) => e.to_string(),
    })
}

/// Whether this run places drawings: it reads the entries and places landmarks.
pub(super) fn placed(args: &Args) -> bool {
    super::active(args) && landmarks::placed(args) && args.scale == 1.0
}

/// Why a drawing does not go into a world that is no world for it: nothing failed, so a
/// building without values says nothing of it.
const UNFIT: [&str; 3] = [
    "landmarks are off",
    "the world is not at one block a metre",
    "it is drawn for another turn of the world",
];

/// What the entries hold of an area beside the drawings placed.
#[derive(Default)]
pub struct Prescan {
    held: HashSet<ElementKey>,
}

impl Prescan {
    /// Buildings the generator builds from an entry's values: no later source takes them.
    pub fn held(&self) -> &HashSet<ElementKey> {
        &self.held
    }
}

/// The entries with an element among `elements`, in the list's order, each with those elements.
fn present(list: &Entries, elements: &[ProcessedElement]) -> BTreeMap<usize, Vec<ElementKey>> {
    let mut present: BTreeMap<usize, Vec<ElementKey>> = BTreeMap::new();
    for e in elements {
        if let Some(i) = list.entry_for(e.kind(), e.id()) {
            let keys = present.entry(i).or_default();
            if !keys.contains(&(e.kind(), e.id())) {
                keys.push((e.kind(), e.id()));
            }
        }
    }
    present
}

/// Places the fitting drawings of the area's entries and says which buildings go by their values.
pub fn prescan(
    elements: &[ProcessedElement],
    llbbox: LLBBox,
    args: &Args,
    landmarks: &mut LandmarkPrescan,
    ground: &dyn Fn(i32, i32) -> i32,
) -> Prescan {
    if !super::active(args) || elements.is_empty() {
        return Prescan::default();
    }
    let list = list::snapshot();
    if list.entries.is_empty() {
        return Prescan::default();
    }
    let dir = list::cache_root();
    let fetch = |e: &Entry, d: &list::Drawing| fetch(&dir, e, d, &run_rules(d.bytes));
    let world = World {
        elements,
        llbbox,
        args,
        ground,
    };
    prescan_with(&list, &Decisions::of_this_run(), &fetch, &world, landmarks)
}

/// What a drawing is judged against.
struct World<'a> {
    elements: &'a [ProcessedElement],
    llbbox: LLBBox,
    args: &'a Args,
    ground: &'a dyn Fn(i32, i32) -> i32,
}

type Fetch<'a> = &'a dyn Fn(&Entry, &list::Drawing) -> Result<Vec<u8>, String>;

fn prescan_with(
    list: &Entries,
    job: &Decisions,
    fetch: Fetch,
    world: &World,
    landmarks: &mut LandmarkPrescan,
) -> Prescan {
    let valued: HashSet<&str> = world
        .elements
        .iter()
        .filter_map(|e| e.tags().get(crate::building_values::ENTRY))
        .map(String::as_str)
        .collect();
    let mut out = Prescan::default();
    for (i, keys) in present(list, world.elements) {
        let entry = &list.entries[i];
        // A landmark of this run has the building.
        if keys.iter().any(|k| landmarks.suppressed().contains(k)) {
            continue;
        }
        let drawn = entry
            .drawing
            .as_ref()
            .map(|d| draw(entry, d, job, fetch, world, landmarks));
        let why = match drawn {
            Some(Ok(())) => continue,
            Some(Err(why)) => Some(why),
            None => None,
        };
        let name = shown(&entry.name);
        if valued.contains(entry.id.as_str()) {
            out.held.extend(keys);
            say(format!(
                "  Built {} from the values of its building entry{}{}",
                name.bright_white().bold(),
                why.map_or(String::new(), |why| format!(
                    " (no drawing: {})",
                    shown(&why)
                )),
                credits(entry)
            ));
        } else if let Some(why) = why.filter(|why| !UNFIT.contains(&why.as_str())) {
            say(format!("  Left the drawing of {name} out: {}", shown(&why)));
        }
    }
    out
}

/// The entry's credits as they follow a line that names it.
fn credits(entry: &Entry) -> String {
    match entry.credits_shown() {
        credits if credits.is_empty() => String::new(),
        credits => format!(": {credits}"),
    }
}

/// Fetches and judges `drawing` and, if the job agrees, adds it to `landmarks`; else why not.
fn draw(
    entry: &Entry,
    drawing: &list::Drawing,
    job: &Decisions,
    fetch: Fetch,
    world: &World,
    landmarks: &mut LandmarkPrescan,
) -> Result<(), String> {
    let args = world.args;
    // Before anything is fetched: a world the drawing cannot go into asks for nothing.
    if !placed(args) {
        return Err(match args.scale == 1.0 {
            true => UNFIT[0].to_string(),
            false => UNFIT[1].to_string(),
        });
    }
    if quarter_turns(drawing.turn, args.rotation).is_none() {
        return Err(UNFIT[2].to_string());
    }
    // What the list says of its blocks spares the download; the file is checked all the same.
    let takes_beyond = landmarks::takes_blocks_beyond_table(args);
    for name in &drawing.blocks {
        let beyond = crate::structures::schematic::drawing_block_listed(name)?;
        if beyond && !takes_beyond {
            return Err(landmarks::BEYOND_TABLE.to_string());
        }
    }
    let elsewhere = "another piece of this world left it out";
    let key = format!("entry/{}", entry.id);
    let decided = job.get(&key);
    if decided == Some(false) {
        return Err(elsewhere.to_string());
    }
    let credits = format!(" from its building entry{}", credits(entry));
    let judge = |landmarks: &LandmarkPrescan, ground: Option<&dyn Fn(i32, i32) -> i32>| {
        let schem = fetch(entry, drawing)?;
        let drawing = landmarks::Drawing {
            name: &entry.name,
            credits: &credits,
            replaces: &entry.replaces,
            lat: entry.lat,
            lon: entry.lon,
            turn: drawing.turn,
            size: drawing.size,
            origin: drawing.origin,
            schem: &schem,
            sha256: &drawing.sha256,
        };
        landmarks.judge_drawing(&drawing, world.elements, world.llbbox, args, ground)
    };
    // Once the job says "placed" every piece places it, or a building would be half generated.
    let mut ready = judge(landmarks, decided.is_none().then_some(world.ground));
    if decided.is_none() {
        let why = ready.as_ref().err().map_or("placed", String::as_str);
        match (job.settle(&key, ready.is_ok(), why), ready.is_ok()) {
            (true, false) => ready = judge(landmarks, None),
            (false, true) => return Err(elsewhere.to_string()),
            _ => {}
        }
    }
    ready.map(|ready| landmarks.add_drawing(ready))
}

/// Prints `line` once in a run, however often its cause comes up; whether it printed.
fn say(line: String) -> bool {
    static SAID: std::sync::Mutex<(u64, Vec<String>)> = std::sync::Mutex::new((0, Vec::new()));
    let mut said = SAID.lock().unwrap_or_else(|e| e.into_inner());
    let run = crate::net::run_number();
    if said.0 != run {
        *said = (run, Vec::new());
    }
    let new = !said.1.contains(&line);
    if new {
        println!("{line}");
        said.1.push(line);
    }
    new
}

/// Fetches the drawings a run of this area would ask for, for a run that only fills the caches.
pub fn prewarm(elements: &[ProcessedElement], args: &Args) {
    if !placed(args) || elements.is_empty() {
        return;
    }
    let list = list::snapshot();
    let dir = list::cache_root();
    for (i, _) in present(&list, elements) {
        let entry = &list.entries[i];
        let Some(drawing) = &entry.drawing else {
            continue;
        };
        // Align to Streets settles the turn later, so then every drawing is fetched.
        if args.align_to_streets || quarter_turns(drawing.turn, args.rotation).is_some() {
            let _ = fetch(&dir, entry, drawing, &run_rules(drawing.bytes));
        }
    }
}

#[cfg(test)]
mod tests;
