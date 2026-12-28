//! An entry's part in a run: its drawing fetched, judged and handed to the landmark placer
//! where the world fits it, else its building left to the generator and its values.

use super::list::{self, Entries, Entry, MAX_DRAWING_BYTES};
use super::relief::{self, Plan, Relief};
use super::whole::{self, Job};
use crate::args::Args;
use crate::coordinate_system::cartesian::XZBBox;
use crate::coordinate_system::geographic::LLBBox;
use crate::landmarks::{self, quarter_turns, LandmarkPrescan};
use crate::models_3d::catalogue::client::{
    budget_for, fetch_listed, held, Format, Host, Listed, Miss, Rules,
};
use crate::models_3d::catalogue::decisions::Decisions;
use crate::models_3d::catalogue::index::shown;
use crate::osm_parser::ProcessedElement;
use crate::structures::schematic::{DrawingPalette, MAX_DRAWN_VOLUME};
use colored::Colorize;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;
use std::sync::Arc;

type ElementKey = (&'static str, u64);

static HOST: Host = Host::new();
const SCHEM: Format = Format {
    ext: "schem",
    name: "drawing",
    is: |bytes| bytes.len() > 18 && bytes[..2] == [0x1f, 0x8b],
    max_bytes: MAX_DRAWING_BYTES,
};
const RELIEF: Format = Format {
    ext: "relief",
    name: "relief",
    is: |bytes| bytes.len() > 18 && bytes[..2] == [0x1f, 0x8b],
    max_bytes: relief::MAX_RELIEF_BYTES,
};

/// How a run downloads a drawing of `bytes`.
fn run_rules(bytes: u64) -> Rules<'static> {
    file_rules(bytes, &SCHEM)
}

fn file_rules(bytes: u64, format: &'static Format) -> Rules<'static> {
    Rules {
        host: &HOST,
        turns: &list::TURNS,
        source: "the entries' host",
        format,
        allowed: list::at_home,
        budget: budget_for(bytes),
        head: None,
        gap: list::GAP,
        end: None,
        tallied: false,
        agent: Some(list::agent()),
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
    fetch_file(dir, &file, rules)
}

/// The relief's file from the cache or its address, or why it is not to be had.
fn fetch_relief(
    dir: &Path,
    entry: &Entry,
    relief: &list::Variant,
    rules: &Rules,
) -> Result<Vec<u8>, String> {
    let file = Listed {
        what: format!("relief of {}", shown(&entry.name)),
        url: &relief.url,
        sha256: &relief.sha256,
        bytes: relief.bytes,
    };
    let bytes = fetch_file(dir, &file, rules)?;
    // Later pieces of a job read it from the cache, so it counts only once kept there.
    match held(dir, &file, rules.format) {
        Some(_) => Ok(bytes),
        None => Err("it could not be kept in the cache".to_string()),
    }
}

fn fetch_file(dir: &Path, file: &Listed, rules: &Rules) -> Result<Vec<u8>, String> {
    // No test asks the project's host.
    if cfg!(test) && list::published(file.url) && held(dir, file, rules.format).is_none() {
        return Err("not asked for in a test".to_string());
    }
    fetch_listed(dir, file, rules).map_err(|miss| match miss {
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

/// Why a drawing does not go into a world that is no world for it: nothing failed.
const UNFIT: [&str; 3] = [
    "landmarks are off",
    "the world is not at one block a metre",
    "it is drawn for another turn of the world",
];

/// Why a piece leaves out what its job left out.
const ELSEWHERE: &str = "another piece of this world left it out";

/// Why an entry gives way to one of the app's own landmarks.
const BUILT_IN: &str = "a landmark built into the app stands there";

/// What the entries hold of an area beside the drawings placed.
#[derive(Default)]
pub struct Prescan {
    held: HashSet<ElementKey>,
}

impl Prescan {
    /// What no later source takes: buildings built from values, and models a placed drawing stands for.
    pub fn held(&self) -> &HashSet<ElementKey> {
        &self.held
    }
}

/// The entries with an element among `elements`, in the list's order, each with those elements.
fn present<'a>(
    list: &Entries,
    elements: &'a [ProcessedElement],
) -> BTreeMap<usize, Vec<&'a ProcessedElement>> {
    let mut present: BTreeMap<usize, Vec<&ProcessedElement>> = BTreeMap::new();
    for e in elements {
        if let Some(i) = list.entry_for(e.kind(), e.id()) {
            present.entry(i).or_default().push(e);
        }
    }
    present
}

/// Places the fitting drawings of the area's entries and says which buildings go by their values.
pub fn prescan(
    elements: &[ProcessedElement],
    llbbox: LLBBox,
    xzbbox: &XZBBox,
    outlines: &HashSet<ElementKey>,
    args: &Args,
    landmarks: &mut LandmarkPrescan,
    ground: &dyn Fn(i32, i32) -> i32,
) -> Prescan {
    relief::forget();
    if !super::active(args) || elements.is_empty() {
        return Prescan::default();
    }
    let list = list::snapshot();
    if list.entries.is_empty() {
        return Prescan::default();
    }
    let dir = list::cache_root();
    let fetch = |e: &Entry, d: &list::Drawing| fetch(&dir, e, d, &run_rules(d.bytes));
    let fetch_relief =
        |e: &Entry, r: &list::Variant| fetch_relief(&dir, e, r, &file_rules(r.bytes, &RELIEF));
    let job = whole::take().and_then(|kept| Job::of(kept, args));
    let catalogue = std::cell::LazyCell::new(crate::models_3d::catalogue::listed);
    let world = World {
        elements,
        llbbox,
        xzbbox,
        outlines,
        args,
        ground,
        catalogued: &|kind, id| (*catalogue)(kind, id),
        job: job.as_ref(),
    };
    let fetches = Fetches {
        drawing: &fetch,
        relief: &fetch_relief,
        groups: Default::default(),
        said_alone: Default::default(),
    };
    prescan_with(
        &list,
        &Decisions::of_this_run(),
        &fetches,
        &world,
        landmarks,
    )
}

/// What a drawing is judged against.
struct World<'a> {
    elements: &'a [ProcessedElement],
    llbbox: LLBBox,
    xzbbox: &'a XZBBox,
    /// Outlines built from their parts, not as one building.
    outlines: &'a HashSet<ElementKey>,
    args: &'a Args,
    ground: &'a dyn Fn(i32, i32) -> i32,
    /// Whether a model of the catalogue replaces an element.
    catalogued: &'a dyn Fn(&str, u64) -> bool,
    /// In a piece of a job, the replaced elements as the job's single run holds them.
    job: Option<&'a Job>,
}

/// The elements `entry` replaces, in a piece as its job's single run holds them.
fn replaced_by<'a>(
    entry: &Entry,
    own: &[&'a ProcessedElement],
    world: &World<'a>,
) -> Vec<&'a ProcessedElement> {
    let Some(job) = world.job else {
        return own.to_vec();
    };
    let replaced = |e: &&ProcessedElement| entry.replaces.contains(&(e.kind(), e.id()));
    let unheld = own
        .iter()
        .filter(|e| !job.held.contains(&(e.kind(), e.id())));
    job.views
        .iter()
        .filter(replaced)
        .chain(unheld.copied())
        .collect()
}

type Fetch<'a> = &'a dyn Fn(&Entry, &list::Drawing) -> Result<Vec<u8>, String>;
type FetchRelief<'a> = &'a dyn Fn(&Entry, &list::Variant) -> Result<Vec<u8>, String>;

/// The elements an entry replaces as this run judges it, and those of this run's own.
struct Replaced<'a> {
    all: Vec<&'a ProcessedElement>,
    own: &'a [&'a ProcessedElement],
    /// Whether this run decides it for its job: it can write the entry's blocks.
    decides: bool,
}

/// Where a run's drawings and reliefs come from.
struct Fetches<'a> {
    drawing: Fetch<'a>,
    relief: FetchRelief<'a>,
    /// The files of groups by their first member, or why one is not to be had.
    groups: std::cell::RefCell<HashMap<String, GroupFiles>>,
    /// Whether the run said that some touching drawings turn alone.
    said_alone: std::cell::Cell<bool>,
}

type GroupFiles = Result<Arc<Vec<landmarks::GroupFile>>, String>;

fn prescan_with(
    list: &Entries,
    job: &Decisions,
    fetches: &Fetches,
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
    let built_in = landmarks.suppressed().clone();
    let mut present = present(list, world.elements);
    // A piece may reach an entry none of whose elements reaches its build area.
    for e in world.job.iter().flat_map(|job| &job.views) {
        if let Some(i) = list.entry_for(e.kind(), e.id()) {
            present.entry(i).or_default();
        }
    }
    for (i, own) in present {
        let entry = &list.entries[i];
        let mut keys: Vec<ElementKey> = own.iter().map(|e| (e.kind(), e.id())).collect();
        keys.sort_unstable();
        keys.dedup();
        // A landmark of this run has the building.
        if keys.iter().any(|k| landmarks.suppressed().contains(k)) {
            // The first piece of a job says it for all; an earlier entry's drawing goes unsaid.
            let key = format!("built-in/{}", entry.id);
            if keys.iter().any(|k| built_in.contains(k)) && job.get(&key).is_none() {
                job.settle(&key, false, BUILT_IN);
                let name = shown(&entry.name);
                say(format!(
                    "  Left the building entry of {name} out: {BUILT_IN}"
                ));
            }
            continue;
        }
        let all = replaced_by(entry, &own, world);
        if world
            .job
            .is_some_and(|job| !job.near(&all, whole::ENTRY_REACH))
        {
            out.held.extend(keys);
            if let Some(drawing) = &entry.drawing {
                out.held.extend(models_from_afar(
                    list, entry, drawing, job, fetches, world, &all, landmarks,
                ));
            }
            continue;
        }
        // One nearby that writes none of its blocks follows the job, or judges it for itself alone.
        let decides = world
            .job
            .is_none_or(|job| job.near(&all, whole::ENTRY_BLOCKS));
        let on = Replaced {
            all,
            own: &own,
            decides,
        };
        let drawn = entry
            .drawing
            .as_ref()
            .map(|d| draw(list, entry, d, job, fetches, world, &on, landmarks));
        let why = match drawn {
            Some(Ok(models)) => {
                out.held.extend(models);
                continue;
            }
            Some(Err(why)) => Some(why),
            None => None,
        };
        let name = shown(&entry.name);
        // Never a drawing and a relief at once: the relief only where the drawing is not placed.
        let relieved = entry
            .relief
            .as_ref()
            .map(|r| lay_relief(entry, r, job, fetches.relief, world, &on));
        // Its line is said when the generator lays it, not for a building it does not build.
        if let Some(Ok(())) = &relieved {
            // Why the relief stands in for the drawing, unless this world is none for it.
            let why = why.filter(|w| !UNFIT.contains(&w.as_str()) && w != ELSEWHERE);
            if let Some(why) = why {
                say(format!("  Left the drawing of {name} out: {}", shown(&why)));
            }
            out.held.extend(keys);
            continue;
        }
        let not_laid = match relieved {
            Some(Err(why)) if !UNFIT.contains(&why.as_str()) => {
                format!("; no front relief: {}", shown(&why))
            }
            _ => String::new(),
        };
        if valued.contains(entry.id.as_str()) {
            out.held.extend(keys);
            say(format!(
                "  Built {} from the values of its building entry{}{}",
                name.bright_white().bold(),
                match why {
                    Some(why) => format!(" (no drawing: {}{not_laid})", shown(&why)),
                    None if !not_laid.is_empty() => format!(" ({})", &not_laid[2..]),
                    None => String::new(),
                },
                credits(entry)
            ));
        } else if let Some(why) = why.filter(|_| landmarks::placed(world.args)) {
            // Landmarks turned off leave every drawing out, at any scale; that goes unsaid.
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

/// Blocks between the boxes of two drawings that count as touching, and most turned as one.
const TOUCHING: f64 = 2.0;
const MOST_TOGETHER: usize = 6;

/// A drawing of the list and where its anchor lies in the world it was made in.
struct Member<'a> {
    entry: &'a Entry,
    drawing: &'a list::Drawing,
    at: (f64, f64),
}

impl Member<'_> {
    /// The least and the most of its box along x and z.
    fn bounds(&self) -> [(f64, f64); 2] {
        let (size, origin) = (self.drawing.size, self.drawing.origin);
        [(self.at.0, 0), (self.at.1, 2)].map(|(at, i)| {
            let low = at - f64::from(origin[i]);
            (low, low + f64::from(size[i]))
        })
    }

    fn touches(&self, other: &Member) -> bool {
        let (a, b) = (self.bounds(), other.bounds());
        (0..2).all(|i| (a[i].0 - b[i].1).max(b[i].0 - a[i].1) <= TOUCHING)
    }
}

/// The drawings turned as one with `entry`'s, by the list alone; none if they are too many.
fn group_of<'a>(
    list: &'a Entries,
    entry: &'a Entry,
    drawing: &'a list::Drawing,
    llbbox: LLBBox,
    args: &Args,
) -> Option<Vec<Member<'a>>> {
    let member = |entry: &'a Entry, drawing: &'a list::Drawing| {
        let at = landmarks::drawn_at(entry.lat, entry.lon, llbbox, args, drawing.turn)?;
        Some(Member { entry, drawing, at })
    };
    let Some(own) = member(entry, drawing) else {
        return Some(Vec::new());
    };
    let near = |e: &&Entry| (e.lat - entry.lat).abs() < 0.02 && (e.lon - entry.lon).abs() < 0.05;
    let mut others: Vec<Member> = list
        .entries
        .iter()
        .filter(near)
        .filter_map(|e| Some((e, e.drawing.as_ref()?)))
        .filter(|(e, d)| d.turns_freely && d.turn == drawing.turn && e.id != entry.id)
        .filter_map(|(e, d)| member(e, d))
        .collect();
    let mut group = vec![own];
    while let Some(next) = others
        .iter()
        .position(|other| group.iter().any(|m| m.touches(other)))
    {
        group.push(others.swap_remove(next));
        if group.len() > MOST_TOGETHER {
            return None;
        }
    }
    if group.len() < 2 {
        return Some(Vec::new());
    }
    let span = |i: usize| {
        let low = group.iter().map(|m| m.bounds()[i].0);
        let high = group.iter().map(|m| m.bounds()[i].1);
        high.fold(f64::MIN, f64::max) - low.fold(f64::MAX, f64::min)
    };
    let most = f64::from(landmarks::MAX_DRAWING_SIZE[0]);
    let above = group
        .iter()
        .map(|m| m.drawing.size[1] - m.drawing.origin[1]);
    let below = group.iter().map(|m| m.drawing.origin[1]).max();
    let height = f64::from(above.max().unwrap_or(0) + below.unwrap_or(0));
    let volume = span(0) * span(1) * height;
    if span(0).max(span(1)) > most || volume > MAX_DRAWN_VOLUME as f64 {
        return None;
    }
    let blocks = |m: &Member| {
        m.drawing
            .size
            .iter()
            .map(|&s| i64::from(s))
            .product::<i64>()
    };
    group.sort_by(|a, b| (blocks(b), &a.entry.id).cmp(&(blocks(a), &b.entry.id)));
    Some(group)
}

/// The files of `members`, read once a run; the error of one keeps every drawing of them out.
fn files_of(members: &[Member], fetches: &Fetches) -> GroupFiles {
    let first = &members[0];
    let mut groups = fetches.groups.borrow_mut();
    if let Some(files) = groups.get(&first.entry.id) {
        return files.clone();
    }
    let file = |m: &Member| {
        let schem = (fetches.drawing)(m.entry, m.drawing).map_err(|why| {
            format!(
                "a drawing it is turned with is not to be had ({}): {why}",
                m.entry.name
            )
        })?;
        Ok(landmarks::GroupFile {
            schem,
            sha256: m.drawing.sha256.clone(),
            size: m.drawing.size,
            origin: m.drawing.origin,
            at: (m.at.0 - first.at.0, m.at.1 - first.at.1),
        })
    };
    let files: Result<Vec<_>, String> = members.iter().map(file).collect();
    let files = files.map(Arc::new);
    groups.insert(first.entry.id.clone(), files.clone());
    files
}

/// Says how far a drawing was turned to go into this world.
fn turned_by(degrees: f64) -> String {
    let degrees = degrees - 360.0 * (degrees / 360.0).round();
    format!(", turned {} degrees", (degrees * 10.0).round() / 10.0)
}

/// Whether a downloaded 3D model may stand for `e`.
fn modelled(e: &ProcessedElement, world: &World) -> bool {
    crate::models_3d::may_replace(e.tags()) || (world.catalogued)(e.kind(), e.id())
}

/// Fetches `drawing` and judges it for this world, on `ground` unless another piece did; turned
/// as one with `members`, if any.
#[allow(clippy::too_many_arguments)]
fn judge(
    entry: &Entry,
    drawing: &list::Drawing,
    members: &[Member],
    fetches: &Fetches,
    world: &World,
    all: &[&ProcessedElement],
    landmarks: &LandmarkPrescan,
    ground: Option<&dyn Fn(i32, i32) -> i32>,
) -> Result<landmarks::ReadyDrawing, String> {
    let args = world.args;
    let schem = (fetches.drawing)(entry, drawing)?;
    let which = members.iter().position(|m| m.entry.id == entry.id);
    let files = which.map(|_| files_of(members, fetches));
    let group = match which.zip(files) {
        Some((which, Ok(files))) => Some(landmarks::Group {
            files,
            which,
            first: (members[0].entry.lat, members[0].entry.lon),
        }),
        // Placed elsewhere in the job: whole on its own is better than half of it.
        Some((_, Err(why))) if ground.is_some() => return Err(why),
        _ => None,
    };
    let moved = match quarter_turns(drawing.turn, args.rotation) {
        Some(_) => String::new(),
        None => turned_by(args.rotation - drawing.turn),
    };
    let credits = format!(" from its building entry{moved}{}", credits(entry));
    let drawing = landmarks::Drawing {
        id: &entry.id,
        modelled: &|e| modelled(e, world),
        name: &entry.name,
        credits: &credits,
        replaces: &entry.replaces,
        outlines: world.job.map(|_| all),
        lat: entry.lat,
        lon: entry.lon,
        turn: drawing.turn,
        turns_freely: drawing.turns_freely,
        group: group.as_ref(),
        size: drawing.size,
        origin: drawing.origin,
        schem: &schem,
        sha256: &drawing.sha256,
        levelled: drawing.levelled,
    };
    landmarks.judge_drawing(&drawing, world.elements, world.llbbox, args, ground)
}

/// In a piece out of the drawing's reach, whose ground it cannot read: the elements it stands for.
#[allow(clippy::too_many_arguments)]
fn models_from_afar(
    list: &Entries,
    entry: &Entry,
    drawing: &list::Drawing,
    job: &Decisions,
    fetches: &Fetches,
    world: &World,
    all: &[&ProcessedElement],
    landmarks: &LandmarkPrescan,
) -> HashSet<ElementKey> {
    let mut others = world
        .elements
        .iter()
        .filter(|e| modelled(e, world) && !entry.replaces.contains(&(e.kind(), e.id())));
    let decided = job.get(&format!("entry/{}", entry.id));
    if others.next().is_none()
        || !placed(world.args)
        || !drawing.fits(world.args.rotation)
        || decided == Some(false)
    {
        return HashSet::new();
    }
    let members = match quarter_turns(drawing.turn, world.args.rotation) {
        Some(_) => Vec::new(),
        None => group_of(list, entry, drawing, world.llbbox, world.args).unwrap_or_default(),
    };
    // The piece that decides it will leave it out for a file of its group that is not to be had.
    if decided.is_none() && !members.is_empty() && files_of(&members, fetches).is_err() {
        return HashSet::new();
    }
    judge(
        entry, drawing, &members, fetches, world, all, landmarks, None,
    )
    .map_or_else(|_| HashSet::new(), landmarks::ReadyDrawing::models)
}

/// Fetches and judges `drawing` and, if the job agrees, adds it to `landmarks`; else why not.
/// Returns the elements whose downloaded model it stands for.
#[allow(clippy::too_many_arguments)]
fn draw(
    list: &Entries,
    entry: &Entry,
    drawing: &list::Drawing,
    job: &Decisions,
    fetches: &Fetches,
    world: &World,
    on: &Replaced,
    landmarks: &mut LandmarkPrescan,
) -> Result<HashSet<ElementKey>, String> {
    let args = world.args;
    // Before anything is fetched: a world the drawing cannot go into asks for nothing.
    if !placed(args) {
        return Err(match args.scale == 1.0 {
            true => UNFIT[0].to_string(),
            false => UNFIT[1].to_string(),
        });
    }
    if !drawing.fits(args.rotation) {
        return Err(UNFIT[2].to_string());
    }
    // What the list says of its blocks spares the download; the file is checked all the same.
    let available = landmarks::drawing_palette(args);
    for name in &drawing.blocks {
        if crate::structures::schematic::drawing_block_listed(name)? > available {
            return Err(landmarks::BEYOND_TABLE.to_string());
        }
    }
    let key = format!("entry/{}", entry.id);
    let decided = job.get_with_base(&key);
    if decided.is_some_and(|d| !d.0) {
        return Err(ELSEWHERE.to_string());
    }
    let members = match quarter_turns(drawing.turn, args.rotation) {
        Some(_) => Vec::new(),
        None => group_of(list, entry, drawing, world.llbbox, args).unwrap_or_else(|| {
            if !fetches.said_alone.replace(true) {
                say(format!(
                    "  {} and the drawings it touches are too many or too large to turn as one: each turns alone",
                    shown(&entry.name)
                ));
            }
            Vec::new()
        }),
    };
    let judge = |landmarks: &LandmarkPrescan, ground: Option<&dyn Fn(i32, i32) -> i32>| {
        judge(
            entry, drawing, &members, fetches, world, &on.all, landmarks, ground,
        )
    };
    // Once the job says "placed" every piece places it, or a building would be half generated.
    let mut ready = judge(landmarks, decided.is_none().then_some(world.ground));
    let mut base = decided.and_then(|d| d.1);
    if decided.is_none() {
        let why = ready.as_ref().err().map_or("placed", String::as_str);
        let own = ready.as_ref().ok().map(|r| r.base_on(world.ground, args));
        let (placed, stood) = match on.decides {
            true => job.settle_with_base(&key, ready.is_ok(), why, own),
            false => (ready.is_ok(), own),
        };
        base = stood;
        match (placed, ready.is_ok()) {
            (true, false) => ready = judge(landmarks, None),
            (false, true) => return Err(ELSEWHERE.to_string()),
            _ => {}
        }
    }
    // Every piece of a job stands it on the layer the deciding piece read, or a seam would step.
    ready.map(|mut ready| {
        ready.base = base.filter(|_| world.job.is_some());
        if ready.cut > 0 {
            say(format!(
                "  The ceiling at Y {} cuts {} layer{} off the top of {}",
                crate::world_editor::world_max_y(),
                ready.cut,
                if ready.cut == 1 { "" } else { "s" },
                shown(&entry.name)
            ));
        }
        landmarks.add_drawing(ready)
    })
}

/// A ring the generator builds, under its id; none where a piece builds nothing of it.
type Ring = (Option<u64>, Vec<(i32, i32)>);

/// The rings the generator builds the replaced elements from; in a piece, the job's rings.
fn rings_of(on: &Replaced, world: &World) -> Vec<Ring> {
    use crate::element_processing::buildings::relation_outer_rings;
    let xz = |n: &crate::osm_parser::ProcessedNode| (n.x, n.z);
    let mut rings = Vec::new();
    let built = |e: &&&ProcessedElement| !world.outlines.contains(&(e.kind(), e.id()));
    for e in on.all.iter().filter(built) {
        match e {
            ProcessedElement::Way(w) => rings.push((Some(w.id), w.nodes.iter().map(xz).collect())),
            ProcessedElement::Relation(r) => {
                // Clipped as generation clips them, so the plan's ring is the one it builds.
                let clip = crate::projection::ProjectionSpec::from_args(world.args)
                    .clip_bbox(world.xzbbox);
                let Some(job) = world.job else {
                    let outer = relation_outer_rings(r, &clip);
                    rings.extend(
                        outer
                            .into_iter()
                            .map(|(id, ring)| (Some(id), ring.iter().map(xz).collect())),
                    );
                    continue;
                };
                // Keyed by the piece's ring sharing most cut corners, each the other's best.
                let own = on.own.iter().find_map(|e| match e {
                    ProcessedElement::Relation(own) if own.id == r.id => Some(own),
                    _ => None,
                });
                let here = own.map_or_else(Vec::new, |own| relation_outer_rings(own, &clip));
                let corners = |ring: &[crate::osm_parser::ProcessedNode]| -> HashSet<(i32, i32)> {
                    ring.iter().map(xz).collect()
                };
                let theirs: Vec<_> = here.iter().map(|(_, ring)| corners(ring)).collect();
                let job_rings = relation_outer_rings(r, &job.clip);
                let cut = |ring| corners(&crate::clipping::clip_way_to_bbox(ring, &clip));
                let mine: Vec<_> = job_rings.iter().map(|(_, ring)| cut(ring)).collect();
                let shared = |j: usize, i: usize| mine[j].intersection(&theirs[i]).count();
                for (j, (_, ring)) in job_rings.iter().enumerate() {
                    let i = best_of((0..theirs.len()).map(|i| shared(j, i)));
                    let i =
                        i.filter(|&i| best_of((0..mine.len()).map(|k| shared(k, i))) == Some(j));
                    rings.push((i.map(|i| here[i].0), ring.iter().map(xz).collect()));
                }
            }
            ProcessedElement::Node(_) => {}
        }
    }
    rings
}

/// The place of the one largest count above none, if one is largest.
fn best_of(counts: impl Iterator<Item = usize>) -> Option<usize> {
    let mut best: Option<(usize, usize)> = None;
    let mut tied = false;
    for (i, n) in counts.enumerate().filter(|c| c.1 > 0) {
        match best {
            Some((_, b)) if n < b => {}
            Some((_, b)) if n == b => tied = true,
            _ => (best, tied) = (Some((i, n)), false),
        }
    }
    best.filter(|_| !tied).map(|b| b.0)
}

/// Judges `relief` for this world and, if the job agrees, keeps its plan for the generator.
fn lay_relief(
    entry: &Entry,
    relief: &list::ReliefRef,
    job: &Decisions,
    fetch: FetchRelief,
    world: &World,
    on: &Replaced,
) -> Result<(), String> {
    let args = world.args;
    // Relief files have their own palette reader. Only modern Java takes
    // unrestricted names there.
    let named = landmarks::drawing_palette(args) == DrawingPalette::Java;
    // Where the job placed the entry's drawing, no piece lays its relief.
    if job.get(&format!("entry/{}", entry.id)) == Some(true) {
        return Err("its drawing stands in another piece of this world".to_string());
    }
    // Before anything is fetched: a world the relief cannot go into asks for nothing.
    if !placed(args) {
        return Err(match args.scale == 1.0 {
            true => UNFIT[0].to_string(),
            false => "it is laid only at one block a metre".to_string(),
        });
    }
    let points = relief.front.iter();
    let front: Vec<((f64, f64), (i32, i32))> = points
        .map(|&(lat, lon)| landmarks::world_point(lat, lon, world.llbbox, args))
        .collect::<Option<_>>()
        .ok_or("its front is no place in this world")?;
    let floats: Vec<(f64, f64)> = front.iter().map(|p| p.0).collect();
    let nodes: Vec<(i32, i32)> = front.iter().map(|p| p.1).collect();
    let at = landmarks::world_point(entry.lat, entry.lon, world.llbbox, args)
        .ok_or("its anchor is no place")?;
    relief::front_holds(&floats, at.0)?;
    // The width the wall has here, else the nearest wider; never one narrower than the wall.
    let wall = relief.span.map(|span| relief::wall_columns(&floats, span));
    let fits = |v: &&list::Variant| match (v.columns, wall) {
        (Some(c), Some(n)) => c >= n,
        _ => true,
    };
    let variant = relief
        .variants
        .iter()
        .filter(fits)
        .min_by_key(|v| v.columns);
    let off = relief::off_grid(floats[0], floats[floats.len() - 1]);
    if off > relief::MAX_ANGLE_DEG {
        return Err(format!(
            "its front runs {off:.0} degrees off the block grid"
        ));
    }
    // Past the world's own checks the first piece to judge decides for every piece.
    let key = format!("relief/{}", entry.id);
    let decided = job.get(&key);
    if decided == Some(false) {
        return Err(ELSEWHERE.to_string());
    }
    let rings = rings_of(on, world);
    let judge = |ground: Option<&dyn Fn(i32, i32) -> i32>| -> Result<(Option<u64>, Plan), String> {
        let variant = variant.ok_or("it is made in no width as wide as its wall here")?;
        let found = rings.iter().find(|(_, ring)| relief::on_ring(ring, &nodes));
        let in_parts = || entry.replaces.iter().any(|k| world.outlines.contains(k));
        let (ring_id, ring) = match found {
            Some(found) => (found.0, &found.1),
            None if in_parts() => return Err("its outline is built from its parts".to_string()),
            None => return Err("its front is not on the building's outline".to_string()),
        };
        let file = fetch(entry, variant)?;
        let mut read = Relief::read(&file, named)?;
        if variant.columns.is_some_and(|c| c != read.columns) {
            return Err("its file is not of the width the list gives it".to_string());
        }
        if let Some(span) = relief.span {
            read.span = span;
        }
        let read = std::sync::Arc::new(read);
        let plan = std::panic::catch_unwind(|| Plan::new(read, &floats, &nodes, ring))
            .map_err(|_| "it could not be laid here".to_string())??;
        if let Some(ground) = ground {
            plan.ground_holds(ground)?;
        }
        Ok((ring_id, plan))
    };
    let mut ready = judge(decided.is_none().then_some(world.ground));
    let mut laid_by_job = decided == Some(true);
    if decided.is_none() {
        let why = ready.as_ref().err().map_or("placed", String::as_str);
        let placed = match on.decides {
            true => job.settle(&key, ready.is_ok(), why),
            false => ready.is_ok(),
        };
        match (placed, ready.is_ok()) {
            (true, false) => {
                laid_by_job = true;
                ready = judge(None);
            }
            (false, true) => return Err(ELSEWHERE.to_string()),
            _ => {}
        }
    }
    let said = |laid: &str| {
        format!(
            "  Built {} from the values and the front relief of its building entry ({laid}){}",
            shown(&entry.name).bright_white().bold(),
            credits(entry)
        )
    };
    let (ring_id, plan) = match ready {
        Ok(ready) => ready,
        // The job laid it and this piece holds no front of it: the same shell, no front.
        Err(why) if laid_by_job => {
            let variant = variant.ok_or(why)?;
            let mut read = Relief::read(&fetch(entry, variant)?, named)?;
            if let Some(span) = relief.span {
                read.span = span;
            }
            let found = rings.iter().find(|(_, ring)| relief::on_ring(ring, &nodes));
            if let Some(id) = found.and_then(|r| r.0) {
                let line = said("its front in another piece of this world");
                relief::keep(id, Plan::shell(Arc::new(read)).with_line(line));
            }
            return Ok(());
        }
        Err(why) => return Err(why),
    };
    let t = &plan.tally;
    let laid = match t.exact {
        true => format!("{} columns one to one, {} steps", t.shown, t.steps),
        false => format!(
            "{} of {} columns shown, {} steps",
            t.shown, t.columns, t.steps
        ),
    };
    if let Some(id) = ring_id {
        relief::keep(id, plan.with_line(said(&laid)));
    }
    Ok(())
}

/// Prints `line` once in a run, however often its cause comes up; whether it printed.
pub(crate) fn say(line: String) -> bool {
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
        if args.align_to_streets || drawing.fits(args.rotation) {
            let _ = fetch(&dir, entry, drawing, &run_rules(drawing.bytes));
        }
        // Turned freely it wants those it touches too, in the area or not.
        let square = !args.align_to_streets && quarter_turns(drawing.turn, args.rotation).is_some();
        let Some(llbbox) = args.bbox.filter(|_| drawing.turns_freely && !square) else {
            continue;
        };
        for m in group_of(&list, entry, drawing, llbbox, args).unwrap_or_default() {
            let _ = fetch(&dir, m.entry, m.drawing, &run_rules(m.drawing.bytes));
        }
    }
}

#[cfg(test)]
mod tests;
