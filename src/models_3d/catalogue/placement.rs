//! Catalogue prescan (match by element, judge, fetch, voxelise, gate, claim) and placement.

use super::client::{cache_root, fetch_glb_in, Miss};
use super::decisions::Decisions;
use super::gate::{self, Fronts, Measures, Scale};
use super::index::{license_name, shown, shown_credit, Entry, Facts, Index, Record};
use super::list::List;
use super::materials::{material, unlisted_to_report, Material};
use super::rules::{self, Seen, Verdict};
use super::verdicts;
use crate::args::Args;
use crate::block_definitions::*;
use crate::block_palette::closest_block;
use crate::coordinate_system::geographic::{LLBBox, LLPoint};
use crate::coordinate_system::transformation::geo_distance;
use crate::models_3d::voxelize::{glb_model_bbox, voxelize_glb_materials, Work, WorldTransform};
use crate::models_3d::FetchError;
use crate::osm_parser::{OsmData, ProcessedElement};
use crate::world_editor::WorldEditor;
use colored::Colorize;
use rayon::prelude::*;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

/// Recessed panes compete with the reveal round them; this keeps a window a window.
const GLASS_WEIGHT: f32 = 1.5;

/// How far a model may reach past the bounds it was measured with, in metres.
const BOUNDS_MARGIN_M: f32 = 3.0;
/// How far past the buildings it replaces a model not yet measured is taken to reach, in metres.
const UNMEASURED_REACH_M: f64 = 30.0;
/// Most blocks a model may span along any axis.
const MAX_GRID_BLOCKS: f32 = 1024.0;
/// How far below its origin a model may reach, in metres.
const MAX_DEPTH_M: f32 = 10.0;

type ElementKey = (&'static str, u64);
/// A model's voxels, or why it is not placed (`None` when there is nothing to say).
type Built = Result<Vec<([i32; 3], Block)>, Option<String>>;

struct Placement {
    entry: Entry,
    /// min x, min z, max x, max z of the voxels.
    footprint: [i32; 4],
    /// Voxels with the model's base at y = 0.
    voxels: Vec<([i32; 3], Block)>,
}

#[derive(Default)]
pub struct PrescanResult {
    pub suppressed_ids: HashSet<ElementKey>,
    placements: Vec<Placement>,
    /// Models that stand in this area and are not placed for a reason another area may not have.
    missed: Vec<(String, &'static str)>,
}

impl PrescanResult {
    pub fn placement_count(&self) -> usize {
        self.placements.len()
    }

    /// Regions each placement writes to, from its exact footprint.
    pub fn placement_regions(&self) -> Vec<Vec<(i32, i32)>> {
        self.placements
            .iter()
            .map(|p| {
                let [x0, z0, x1, z1] = p.footprint;
                let r = (x1 - x0).max(z1 - z0) / 2 + 1;
                crate::models_3d::region_keys_around((x0 + x1) / 2, (z0 + z1) / 2, r)
            })
            .collect()
    }
}

/// Indexed models with a replaced element in the area, each with the elements present. A model
/// any of whose elements is already claimed, by another source or an earlier model, is dropped.
fn candidates(
    index: &Index,
    elements: &[ProcessedElement],
    claimed: &HashSet<ElementKey>,
) -> Vec<(usize, Vec<ElementKey>)> {
    let mut present: BTreeMap<usize, Vec<ElementKey>> = BTreeMap::new();
    for e in elements {
        for &m in index.models_for(e.kind(), e.id()) {
            let keys = present.entry(m).or_default();
            if !keys.contains(&(e.kind(), e.id())) {
                keys.push((e.kind(), e.id()));
            }
        }
    }
    let mut taken: HashSet<ElementKey> = HashSet::new();
    present
        .into_iter()
        .filter(|(_, keys)| {
            let free = !keys
                .iter()
                .any(|k| claimed.contains(k) || taken.contains(k));
            if free {
                taken.extend(keys.iter().copied());
            }
            free
        })
        .collect()
}

/// GLB origin at the anchor, +X east, -Z north; `across` is the map's blocks per metre there.
fn world_transform(args: &Args, anchor_x: i32, anchor_z: i32, across: f64) -> WorldTransform {
    let across = across as f32;
    WorldTransform::with_world_scale_xyz(
        0.0,
        1.0,
        [0.0; 3],
        [across, args.scale as f32, across],
        args.rotation,
        anchor_x as f32,
        0.0,
        anchor_z as f32,
    )
}

/// Blocks per metre across and up under `transform`.
fn scale_of(transform: &WorldTransform) -> Scale {
    let o = transform.apply([0.0; 3]);
    let east = transform.apply([1.0, 0.0, 0.0]);
    let up = transform.apply([0.0, 1.0, 0.0]);
    Scale {
        across: (east[0] - o[0]).hypot(east[2] - o[2]),
        up: up[1] - o[1],
    }
}

/// How far the GLB's own geometry reaches past the bounds it was measured with, in metres.
fn overreach(glb: &[u8], entry: &Entry, work: &Work) -> Result<f32, String> {
    let (min, max) = glb_model_bbox(glb, work)?;
    let b = entry.bounds.map(|v| v as f32);
    let (lo, hi) = ([b[0], b[2], -b[4]], [b[3], b[5], -b[1]]);
    Ok((0..3)
        .map(|i| (lo[i] - min[i]).max(max[i] - hi[i]))
        .fold(0.0, f32::max))
}

/// Refuses a model that is not the one that was measured or too big to build, before it is
/// voxelised.
fn fits(glb: &[u8], entry: &Entry, scale: Scale, work: &Work) -> Result<(), String> {
    let over = overreach(glb, entry, work)?;
    if over > BOUNDS_MARGIN_M {
        return Err(format!("it reaches {over:.0} m past its indexed bounds"));
    }
    let b = entry.bounds.map(|v| v as f32);
    if -b[2] > MAX_DEPTH_M {
        return Err(format!("it reaches {:.0} m below its origin", -b[2]));
    }
    let span = [
        (b[3] - b[0]) * scale.across,
        (b[5] - b[2].min(0.0)) * scale.up,
        (b[4] - b[1]) * scale.across,
    ];
    // Written so that a bound that is no number is refused too.
    if !span
        .iter()
        .all(|&s| s + 2.0 * BOUNDS_MARGIN_M * scale.across <= MAX_GRID_BLOCKS)
    {
        return Err("it is too big for the world".into());
    }
    Ok(())
}

/// One model's blocks, or why not: its look is the verdict's, the conversion is checked here.
fn build(
    glb: &[u8],
    transform: WorldTransform,
    entry: &Entry,
) -> Result<Vec<([i32; 3], Block)>, String> {
    let scale = scale_of(&transform);
    // What the verdict's pass could do at one block a metre, a pass here can at this scale.
    let work = || Work::at_scale(scale.across.max(scale.up));
    let building = work();
    fits(glb, entry, scale, &building)?;
    // The verdict was reached at one block a metre.
    if scale.up != 1.0 {
        gate_unturned(glb, entry, scale.up, &work())?;
    }
    let (voxels, _, outline) = convert(glb, transform, entry, &building)?;
    let positions: Vec<[i32; 3]> = voxels.iter().map(|(p, _)| *p).collect();
    gate::check_built(&positions, &outline, scale)?;
    Ok(voxels)
}

/// The bake's last rule, which a run applies to a model it measures itself: converted at one
/// block a metre, unturned, the model must pass the gate.
pub(super) fn gate_at_one(glb: &[u8], entry: &Entry, work: &Work) -> Result<(), String> {
    gate_unturned(glb, entry, 1.0, work)
}

/// The gate on the model unturned at the origin, `scale` blocks a metre: one answer per scale.
fn gate_unturned(glb: &[u8], entry: &Entry, scale: f32, work: &Work) -> Result<(), String> {
    let s = Scale {
        across: scale,
        up: scale,
    };
    fits(glb, entry, s, work)?;
    let unturned = WorldTransform::new(0.0, 1.0, [0.0; 3], f64::from(scale), 0.0, 0.0, 0.0, 0.0);
    let (voxels, measures, outline) = convert(glb, unturned, entry, work)?;
    let positions: Vec<[i32; 3]> = voxels.iter().map(|(p, _)| *p).collect();
    gate::check(&positions, &outline, &measures, s)
}

type Converted = (Vec<([i32; 3], Block)>, Measures, Vec<Vec<[f64; 2]>>);

/// The model's voxels and blocks, what the gate measures of them, and its outline in the world.
fn convert(
    glb: &[u8],
    transform: WorldTransform,
    entry: &Entry,
    work: &Work,
) -> Result<Converted, String> {
    let (voxels, materials) = voxelize_glb_materials(glb, transform, work)?;
    if voxels.is_empty() {
        return Err("no voxels".into());
    }
    let kinds: Vec<Material> = materials
        .iter()
        .map(|m| m.name.as_deref().map_or(Material::Unknown, material))
        .collect();
    let mut totals = vec![0.0f32; kinds.len()];
    for (_, votes) in &voxels {
        for &(i, w) in votes {
            if let Some(t) = totals.get_mut(i as usize) {
                *t += w;
            }
        }
    }
    // A voxel the rim alone reaches takes the model's main wall material.
    let wall = (0..kinds.len())
        .filter(|&i| matches!(kinds[i], Material::Block(_) | Material::Paint))
        .max_by(|&a, &b| totals[a].total_cmp(&totals[b]).then(b.cmp(&a)));
    let mut measures = Measures {
        glass_in_model: kinds
            .iter()
            .zip(&totals)
            .any(|(k, &t)| matches!(k, Material::Glass(_)) && t > 0.0),
        kind: entry.kind,
        ..Default::default()
    };
    let weight = |i: usize, w: f32| match kinds[i] {
        Material::Glass(_) => w * GLASS_WEIGHT,
        _ => w,
    };
    let mut out = Vec::with_capacity(voxels.len());
    let mut glass = Vec::with_capacity(voxels.len());
    let mut painted = Vec::with_capacity(voxels.len());
    for (pos, votes) in voxels {
        let pick = votes
            .iter()
            .map(|&(i, w)| (i as usize, w))
            .filter(|&(i, _)| kinds.get(i).is_some_and(|k| *k != Material::Rim))
            .max_by(|a, b| {
                weight(a.0, a.1)
                    .total_cmp(&weight(b.0, b.1))
                    .then(b.0.cmp(&a.0))
            })
            .map(|(i, _)| i)
            .or(wall);
        let block = match pick {
            Some(i) => kinds[i].block(materials[i].factor).unwrap_or_else(|| {
                measures.unmapped += 1;
                closest_block(materials[i].factor)
            }),
            None => {
                measures.unmapped += 1;
                STONE_BRICKS
            }
        };
        let is_glass = pick.is_some_and(|i| matches!(kinds[i], Material::Glass(_)));
        measures.glass_blocks += usize::from(is_glass);
        glass.push(is_glass);
        painted.push(pick.is_some_and(|i| matches!(kinds[i], Material::Paint | Material::Unknown)));
        out.push((pos, block));
    }
    let scale = scale_of(&transform);
    let reach = (
        scale.across_blocks(OPENING_REACH.0),
        scale.up_blocks(OPENING_REACH.1),
    );
    (measures.wall_cells, measures.lit_wall_cells) = wall_openings(&out, &glass, reach);
    measures.fronts = fronts(&out, &glass, &painted);
    let ys = out.iter().map(|(p, _)| p[1]);
    measures.height = (ys.clone().max().unwrap_or(0) - ys.min().unwrap_or(0) + 1) as usize;
    Ok((out, measures, world_outline(entry, &transform)))
}

/// The rings of the buildings the model replaces, in world blocks.
fn world_outline(entry: &Entry, transform: &WorldTransform) -> Vec<Vec<[f64; 2]>> {
    entry
        .outline
        .iter()
        .map(|ring| {
            ring.iter()
                .map(|&[e, n]| {
                    let p = transform.apply([e as f32, 0.0, -n as f32]);
                    [f64::from(p[0]), f64::from(p[2])]
                })
                .collect()
        })
        .collect()
}

/// How far along and up a wall a pane lights it at scale 1: a bay and a storey either side.
const OPENING_REACH: (f32, f32) = (4.0, 2.0);

/// Blocks that read as grey stone or concrete whatever they stand for.
const GREYS: &[Block] = &[
    STONE_BRICKS,
    CRACKED_STONE_BRICKS,
    CHISELED_STONE_BRICKS,
    STONE,
    COBBLESTONE,
    ANDESITE,
    POLISHED_ANDESITE,
    SMOOTH_STONE,
    LIGHT_GRAY_CONCRETE,
    GRAY_CONCRETE,
    GRAY_CONCRETE_POWDER,
    CYAN_TERRACOTTA,
    DEEPSLATE,
    DEEPSLATE_BRICKS,
    POLISHED_DEEPSLATE,
    COBBLED_DEEPSLATE,
];

/// What the model's fronts are made of (see [`Fronts`]).
fn fronts(out: &[([i32; 3], Block)], glass: &[bool], painted: &[bool]) -> Fronts {
    let at: HashMap<[i32; 3], usize> = out.iter().enumerate().map(|(i, (p, _))| (*p, i)).collect();
    let mut tops: HashMap<(i32, i32), i32> = HashMap::new();
    for ([x, y, z], _) in out {
        let t = tops.entry((*x, *z)).or_insert(*y);
        *t = (*t).max(*y);
    }
    let sides = [(1, 0), (-1, 0), (0, 1), (0, -1)];
    let front = |p: &[i32; 3]| {
        tops[&(p[0], p[2])] > p[1]
            && sides
                .iter()
                .any(|(dx, dz)| !at.contains_key(&[p[0] + dx, p[1], p[2] + dz]))
    };
    let mut f = Fronts::default();
    let mut walls: HashMap<Block, usize> = HashMap::new();
    for (i, (p, block)) in out.iter().enumerate() {
        if !front(p) {
            continue;
        }
        f.cells += 1;
        let beside = |dx: i32, dz: i32| at.get(&[p[0] + dx, p[1], p[2] + dz]).copied();
        if glass[i] {
            f.glass += 1;
            let wide = sides
                .iter()
                .any(|&(dx, dz)| beside(dx, dz).is_some_and(|j| glass[j] && front(&out[j].0)));
            f.wide_glass += usize::from(wide);
            continue;
        }
        *walls.entry(*block).or_default() += 1;
        f.painted += usize::from(painted[i]);
        f.grey += usize::from(GREYS.contains(block));
        for (dx, dz) in [(1, 0), (0, 1)] {
            if let Some(j) = beside(dx, dz).filter(|&j| !glass[j] && front(&out[j].0)) {
                f.pairs += 1;
                f.unlike += usize::from(out[j].1 != *block);
            }
        }
    }
    let low = out.iter().map(|(p, _)| p[1]).min().unwrap_or(0);
    let high = tops.values().copied().max().unwrap_or(low);
    f.columns = tops.len();
    f.high_columns = tops
        .values()
        .filter(|&&t| 3 * (t - low + 1) > 2 * (high - low + 1))
        .count();
    let wall_cells: usize = walls.values().sum();
    f.top_wall = walls.values().copied().max().unwrap_or(0);
    f.wall_kinds = walls
        .values()
        .filter(|&&n| n * 100 >= wall_cells * 3)
        .count();
    f
}

/// Wall cells (open air beside them, below their column's top) and those within `reach` of glass.
fn wall_openings(out: &[([i32; 3], Block)], glass: &[bool], reach: (i32, i32)) -> (usize, usize) {
    let filled: HashSet<[i32; 3]> = out.iter().map(|(p, _)| *p).collect();
    let (r, ry) = reach;
    // By row, the spans of x within reach of a pane: a wall cell asks a row once, not cell by cell.
    let mut rows: HashMap<(i32, i32), Vec<i32>> = HashMap::new();
    for ((p, _), _) in out.iter().zip(glass).filter(|(_, &g)| g) {
        rows.entry((p[1], p[2])).or_default().push(p[0]);
    }
    let rows: HashMap<(i32, i32), Vec<[i32; 2]>> = rows
        .into_iter()
        .map(|(row, mut xs)| {
            xs.sort_unstable();
            let mut spans: Vec<[i32; 2]> = Vec::new();
            for x in xs {
                match spans.last_mut() {
                    Some(last) if x - r <= last[1] + 1 => last[1] = x + r,
                    _ => spans.push([x - r, x + r]),
                }
            }
            (row, spans)
        })
        .collect();
    let lit_in = |row: (i32, i32), x: i32| {
        rows.get(&row).is_some_and(|spans| {
            let at = spans.partition_point(|s| s[1] < x);
            spans.get(at).is_some_and(|s| s[0] <= x)
        })
    };
    let mut tops: HashMap<(i32, i32), i32> = HashMap::new();
    for ([x, y, z], _) in out {
        let t = tops.entry((*x, *z)).or_insert(*y);
        *t = (*t).max(*y);
    }
    let (mut walls, mut lit) = (0, 0);
    for (p, _) in out {
        let open = [(1, 0), (-1, 0), (0, 1), (0, -1)]
            .iter()
            .any(|(dx, dz)| !filled.contains(&[p[0] + dx, p[1], p[2] + dz]));
        if !open || tops[&(p[0], p[2])] <= p[1] {
            continue;
        }
        walls += 1;
        let near = !rows.is_empty()
            && (-ry..=ry).any(|dy| (-r..=r).any(|dz| lit_in((p[1] + dy, p[2] + dz), p[0])));
        lit += usize::from(near);
    }
    (walls, lit)
}

type Survey = Arc<HashMap<String, Seen>>;

/// What the map data of this run holds of the elements the listed models replace, by model.
static SEEN: Mutex<Option<(u64, Survey)>> = Mutex::new(None);

/// Reads from a run's map data, as fetched, what the rules need of the elements the listed
/// models replace. Called before the data is parsed; the first call of a run takes its list.
pub fn look_at(data: &OsmData) {
    let list = super::list::snapshot();
    let seen = Arc::new(rules::survey(data, list.records.iter()));
    *SEEN.lock().unwrap_or_else(|e| e.into_inner()) = Some((crate::net::run_number(), seen));
}

fn seen_in_this_run() -> Survey {
    let seen = SEEN.lock().unwrap_or_else(|e| e.into_inner());
    seen.as_ref()
        .filter(|(run, _)| *run == crate::net::run_number())
        .map(|(_, seen)| seen.clone())
        .unwrap_or_default()
}

/// Judges the listed models in the area, builds those that pass and claims their elements.
pub fn prescan(
    elements: &[ProcessedElement],
    already_suppressed: &HashSet<ElementKey>,
    llbbox: LLBBox,
    args: &Args,
) -> PrescanResult {
    // A run without map data has nothing to replace.
    if elements.is_empty() {
        return PrescanResult::default();
    }
    let list = super::list::snapshot();
    let seen = seen_in_this_run();
    let dir = cache_root();
    let job = Decisions::of_this_run();
    let pass = || {
        prescan_cached(
            &dir,
            &list,
            &seen,
            &job,
            elements,
            already_suppressed,
            llbbox,
            args,
        )
    };
    let result = agreed(&job, pass);
    let t = super::client::tally();
    if t.requests > 0 {
        let mb = |bytes: u64| bytes as f64 / 1_048_576.0;
        println!(
            "    Catalogue: {} request{} to immersivemap.dev ({:.1} MB); {} model file{} from the cache ({:.1} MB)",
            t.requests,
            if t.requests == 1 { "" } else { "s" },
            mb(t.bytes),
            t.cached,
            if t.cached == 1 { "" } else { "s" },
            mb(t.cached_bytes)
        );
    }
    result
}

/// Why a model is left out while another run holds its file's marker.
const BEING_JUDGED: &str = "being judged by another run";

/// What `pass` places under the job's decisions; made again for every model another piece
/// decided otherwise, or was still judging, while this one was at work.
fn agreed(job: &Decisions, pass: impl Fn() -> PrescanResult) -> PrescanResult {
    let mut result = pass();
    let (mut retried, mut awaited) = (HashSet::new(), HashSet::new());
    loop {
        let mut again = false;
        for p in &result.placements {
            again |= !job.settle(&p.entry.id, true, "placed");
        }
        for (id, why) in &result.missed {
            // Another piece may be judging it: undecided until this one has looked once more.
            if *why == BEING_JUDGED && job.of_a_job() && awaited.insert(id.clone()) {
                again = true;
                continue;
            }
            // The job places it: its verdict and file are in the shared cache by now.
            let placed = job.get(id).unwrap_or_else(|| job.settle(id, false, why));
            again |= placed && retried.insert(id.clone());
        }
        if !again {
            return result;
        }
        result = pass();
    }
}

#[allow(clippy::too_many_arguments)]
fn prescan_cached(
    dir: &Path,
    list: &List,
    seen: &HashMap<String, Seen>,
    job: &Decisions,
    elements: &[ProcessedElement],
    already_suppressed: &HashSet<ElementKey>,
    llbbox: LLBBox,
    args: &Args,
) -> PrescanResult {
    let area = area_of(llbbox, args);
    let near = |e: &Entry| transform_for(e, llbbox, args).is_some_and(|t| reaches(e, &t, area));
    let fetch = |e: &Entry| fetch_glb_in(dir, e);
    let missed = Mutex::new(Vec::new());
    let index = judged(
        dir,
        list,
        seen,
        job,
        elements,
        already_suppressed,
        near,
        fetch,
        &missed,
    );
    let mut result = prescan_with(
        &index,
        elements,
        already_suppressed,
        area,
        |e, transform| {
            let glb = fetch_glb_in(dir, e).map_err(said)?;
            build(&glb, transform, e).map_err(Some)
        },
        |e| transform_for(e, llbbox, args),
    );
    result
        .missed
        .extend(missed.into_inner().unwrap_or_else(|e| e.into_inner()));
    result
}

/// The record with the measures of a model not yet measured: the buildings it replaces and
/// some way round them.
fn unmeasured(record: &Record, seen: &Seen) -> Entry {
    let m = UNMEASURED_REACH_M;
    let mut b = [-m, -m, 0.0, m, m, 0.0];
    for [e, n] in seen.rings.iter().flat_map(|(_, r)| r.iter()) {
        b = [
            b[0].min(e - m),
            b[1].min(n - m),
            0.0,
            b[3].max(e + m),
            b[4].max(n + m),
            0.0,
        ];
    }
    let facts = Facts {
        bounds: b,
        outline: seen.outline.clone(),
        kind: Default::default(),
    };
    Entry::new(record, &facts)
}

/// The listed models in the area that pass: by a known verdict, or judged now if held whole.
#[allow(clippy::too_many_arguments)]
fn judged(
    dir: &Path,
    list: &List,
    seen: &HashMap<String, Seen>,
    job: &Decisions,
    elements: &[ProcessedElement],
    claimed: &HashSet<ElementKey>,
    near: impl Fn(&Entry) -> bool + Sync,
    fetch: impl Fn(&Entry) -> Result<Vec<u8>, Miss> + Sync,
    missed: &Mutex<Vec<(String, &'static str)>>,
) -> Index {
    let mut free: BTreeMap<usize, bool> = BTreeMap::new();
    for e in elements {
        let key = (e.kind(), e.id());
        for &m in list.models_for(key.0, key.1) {
            *free.entry(m).or_insert(true) &= !claimed.contains(&key);
        }
    }
    let wanted: Vec<&Record> = free
        .into_iter()
        .filter_map(|(m, free)| free.then_some(&list.records[m]))
        .collect();
    let [cut, measured, refused, left, busy] = [(); 5].map(|_| AtomicUsize::new(0));
    let miss = |record: &Record, why| {
        let mut missed = missed.lock().unwrap_or_else(|e| e.into_inner());
        missed.push((record.id.clone(), why));
    };
    let decide = |record: &Record| -> Option<Verdict> {
        let seen = seen.get(&record.id);
        let stand_in = seen.map(|seen| unmeasured(record, seen));
        let (Some(seen), Some(stand_in)) = (seen.filter(|s| s.whole), &stand_in) else {
            // Counted when it stands in the area as far as its buildings show.
            if stand_in.as_ref().is_none_or(&near) {
                cut.fetch_add(1, Ordering::Relaxed);
                miss(record, "cut by the area's edge");
            }
            return None;
        };
        if !rules::early(seen, record).is_empty() || !near(stand_in) {
            return None;
        }
        let glb = match fetch(stand_in) {
            Ok(glb) => glb,
            Err(lost) => {
                if let Some(why) = said(lost) {
                    let title = shown(&record.title);
                    println!("    Left out catalogue model \"{title}\": {why}");
                }
                miss(record, "not downloaded");
                return None;
            }
        };
        let judging = match verdicts::begin(dir, record) {
            Ok(judging) => judging,
            Err(Some(verdict)) => {
                if verdict == Verdict::Refused(verdicts::UNFINISHED.into()) {
                    let title = shown(&record.title);
                    println!("    Left out catalogue model \"{title}\": an earlier run did not finish judging it");
                }
                return Some(verdict);
            }
            Err(None) => {
                busy.fetch_add(1, Ordering::Relaxed);
                miss(record, BEING_JUDGED);
                return None;
            }
        };
        // Whatever a model does to the measuring, the run goes on without it.
        let judge = || rules::verdict(record, seen, &glb);
        let verdict = std::panic::catch_unwind(std::panic::AssertUnwindSafe(judge))
            .unwrap_or_else(|_| Verdict::Refused("it could not be measured".into()));
        judging.keep(dir, record, &verdict);
        measured.fetch_add(1, Ordering::Relaxed);
        refused.fetch_add(
            usize::from(matches!(verdict, Verdict::Refused(_))),
            Ordering::Relaxed,
        );
        Some(verdict)
    };
    let passed: Vec<Entry> = wanted
        .into_par_iter()
        .filter_map(|record| {
            // Another piece of the job stands in it too and could not place it.
            if job.get(&record.id) == Some(false) {
                left.fetch_add(1, Ordering::Relaxed);
                return None;
            }
            match verdicts::known(dir, record).or_else(|| decide(record))? {
                Verdict::Pass(facts) => Some(Entry::new(record, &facts)),
                Verdict::Refused(_) => None,
            }
        })
        .collect();
    let [cut, measured, refused, left, busy] =
        [cut, measured, refused, left, busy].map(AtomicUsize::into_inner);
    if busy > 0 {
        println!("    Catalogue: {busy} models left out, another run is judging them");
    }
    if left > 0 {
        println!("    Catalogue: {left} models left out as in another piece of this job");
    }
    if measured > 0 {
        println!("    Catalogue: {measured} models measured for the first time, {refused} of them refused");
    }
    if cut > 0 {
        println!(
            "    Catalogue: {cut} models not judged, the area holds only a part of their buildings"
        );
    }
    Index::of(passed)
}

/// What a run says about a model it could not get: nothing offline, where the buildings are
/// simply built as mapped, and nothing once the host has failed in this run and said so.
fn said(miss: Miss) -> Option<String> {
    match miss {
        Miss::Offline => None,
        Miss::HostDown => {
            crate::net::note_uncached("3D models (ImmersiveMap)");
            None
        }
        Miss::Changed => Some("its file is not the one the list names".into()),
        Miss::OutOfTime(first) => {
            crate::net::note_uncached("3D models (ImmersiveMap)");
            first.then(|| {
                "this run's downloads took their time; what is missing is left to a later run"
                    .into()
            })
        }
        Miss::Fetch(e) => {
            if matches!(e, FetchError::Failed(_)) {
                crate::net::note_uncached("3D models (ImmersiveMap)");
            }
            Some(e.to_string())
        }
    }
}

/// The area in world blocks: min x, min z, max x, max z.
fn area_of(llbbox: LLBBox, args: &Args) -> [f64; 4] {
    let (lo, hi) = (llbbox.min(), llbbox.max());
    let corners = [
        (lo.lat(), lo.lng()),
        (lo.lat(), hi.lng()),
        (hi.lat(), lo.lng()),
        (hi.lat(), hi.lng()),
    ];
    let mut area = [f64::MAX, f64::MAX, f64::MIN, f64::MIN];
    for (lat, lon) in corners {
        if let Some((x, z)) = crate::landmarks::world_anchor(lat, lon, llbbox, args) {
            let (x, z) = (f64::from(x), f64::from(z));
            area = [
                area[0].min(x),
                area[1].min(z),
                area[2].max(x),
                area[3].max(z),
            ];
        }
    }
    area
}

/// The model's place from its own coordinates, so every area and every One World piece puts it
/// in the same spot whatever part of its buildings they keep.
fn transform_for(entry: &Entry, llbbox: LLBBox, args: &Args) -> Option<WorldTransform> {
    let (x, z) = crate::landmarks::world_anchor(entry.lat, entry.lon, llbbox, args)?;
    let across = map_scale_at(entry.lat, entry.lon, llbbox, args)?;
    Some(world_transform(args, x, z, across))
}

/// Blocks per metre the map's outlines get at a point, from the projection itself.
fn map_scale_at(lat: f64, lon: f64, llbbox: LLBBox, args: &Args) -> Option<f64> {
    const STEP: f64 = 0.001;
    let (t, _) = crate::projection::ProjectionSpec::from_args(args)
        .transformer(&llbbox)
        .ok()?;
    let here = LLPoint::new(lat, lon).ok()?;
    let (east, north) = (
        LLPoint::new(lat, lon + STEP).ok()?,
        LLPoint::new(lat + STEP, lon).ok()?,
    );
    let (x0, z0) = t.transform_point_f64(here);
    let (x1, _) = t.transform_point_f64(east);
    let (_, z1) = t.transform_point_f64(north);
    let (_, east_m) = geo_distance(here, east);
    let (north_m, _) = geo_distance(here, north);
    Some(((x1 - x0).abs() / east_m + (z1 - z0).abs() / north_m) / 2.0)
}

/// Whether the model or a building it replaces reaches into `area` (min x, min z, max x, max z).
fn reaches(entry: &Entry, transform: &WorldTransform, area: [f64; 4]) -> bool {
    let b = entry.bounds;
    let corners = [(b[0], b[1]), (b[3], b[1]), (b[0], b[4]), (b[3], b[4])];
    let rings = entry.outline.iter().flatten().map(|&[e, n]| (e, n));
    let (mut x0, mut z0, mut x1, mut z1) = (f64::MAX, f64::MAX, f64::MIN, f64::MIN);
    for (e, n) in corners.into_iter().chain(rings) {
        let p = transform.apply([e as f32, 0.0, -n as f32]);
        let (x, z) = (f64::from(p[0]), f64::from(p[2]));
        (x0, z0, x1, z1) = (x0.min(x), z0.min(z), x1.max(x), z1.max(z));
    }
    x1 >= area[0] && x0 <= area[2] && z1 >= area[1] && z0 <= area[3]
}

fn prescan_with(
    index: &Index,
    elements: &[ProcessedElement],
    already_suppressed: &HashSet<ElementKey>,
    area: [f64; 4],
    make: impl Fn(&Entry, WorldTransform) -> Built + Sync,
    transform_of: impl Fn(&Entry) -> Option<WorldTransform>,
) -> PrescanResult {
    let found: Vec<(usize, Vec<ElementKey>, WorldTransform)> =
        candidates(index, elements, already_suppressed)
            .into_iter()
            .filter_map(|(m, keys)| {
                let t = transform_of(&index.models[m])?;
                reaches(&index.models[m], &t, area).then_some((m, keys, t))
            })
            .collect();
    // Present and in reach, yet not placed below: taken by an earlier model, or not built.
    let mut missed: HashSet<usize> = elements
        .iter()
        .flat_map(|e| index.models_for(e.kind(), e.id()).iter().copied())
        .filter(|&m| {
            transform_of(&index.models[m]).is_some_and(|t| reaches(&index.models[m], &t, area))
        })
        .collect();
    let missed_of = |missed: HashSet<usize>| {
        let ids = missed.into_iter().map(|m| index.models[m].id.clone());
        let mut ids: Vec<(String, &'static str)> = ids.map(|id| (id, "not built")).collect();
        ids.sort();
        ids
    };
    if found.is_empty() {
        return PrescanResult {
            missed: missed_of(missed),
            ..PrescanResult::default()
        };
    }
    let built: Vec<(usize, Vec<ElementKey>, WorldTransform, Built)> = found
        .into_par_iter()
        .map(|(m, keys, t)| {
            // Whatever a model does to the fetch or the converter, the run goes on without it.
            let made = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                make(&index.models[m], t)
            }));
            let made = made.unwrap_or_else(|_| Err(Some("it could not be converted".into())));
            (m, keys, t, made)
        })
        .collect();
    let unlisted = unlisted_to_report();
    if !unlisted.is_empty() {
        println!(
            "    Catalogue materials not in the table, painted by their colour: {}",
            unlisted.join(", ")
        );
    }
    let mut result = PrescanResult::default();
    for (m, keys, t, made) in built {
        let entry = &index.models[m];
        let voxels = match made {
            Ok(v) => v,
            Err(why) => {
                if let Some(why) = why {
                    let (title, why) = (shown(&entry.title), shown(&why));
                    println!("    Left out catalogue model \"{title}\": {why}");
                }
                continue;
            }
        };
        let (mut x0, mut z0, mut x1, mut z1) = (i32::MAX, i32::MAX, i32::MIN, i32::MIN);
        for ([x, _, z], _) in &voxels {
            (x0, z0, x1, z1) = (x0.min(*x), z0.min(*z), x1.max(*x), z1.max(*z));
        }
        missed.remove(&m);
        result.suppressed_ids.extend(keys);
        let rings = world_outline(entry, &t);
        result
            .suppressed_ids
            .extend(beneath(elements, already_suppressed, &rings));
        result.placements.push(Placement {
            entry: entry.clone(),
            footprint: [x0, z0, x1, z1],
            voxels,
        });
    }
    result.missed = missed_of(missed);
    result
}

/// Unclaimed buildings and parts anchored in the model's outline; without outline, none.
fn beneath(
    elements: &[ProcessedElement],
    claimed: &HashSet<ElementKey>,
    rings: &[Vec<[f64; 2]>],
) -> Vec<ElementKey> {
    let rings: Vec<&Vec<[f64; 2]>> = rings.iter().filter(|r| r.len() >= 3).collect();
    // The rings are outer ones, some inside others: within any of them is under the model.
    let inside = |x: f64, z: f64| rings.iter().any(|r| gate::contains(r, [x, z]));
    elements
        .iter()
        .filter(|e| !claimed.contains(&(e.kind(), e.id())))
        .filter(|e| crate::models_3d::may_be_hidden(e.tags()))
        .filter(|e| {
            crate::models_3d::element_anchor(e)
                .is_some_and(|(x, z)| inside(f64::from(x) + 0.5, f64::from(z) + 0.5))
        })
        .map(|e| (e.kind(), e.id()))
        .collect()
}

/// Places `indices` (into the prescan's placements, ascending) on the ground the way the
/// Wikidata models stand.
pub fn place_catalogue_models(
    editor: &mut WorldEditor,
    prescan: &PrescanResult,
    indices: &[usize],
) {
    if indices.is_empty() {
        return;
    }
    println!(
        "{} Placing {} catalogue model{}...",
        "  [+]".bold(),
        indices.len(),
        if indices.len() == 1 { "" } else { "s" }
    );
    let mut total = 0usize;
    for p in indices.iter().map(|&i| &prescan.placements[i]) {
        let entry = &p.entry;
        let [x0, z0, x1, z1] = p.footprint;
        let ground_y = crate::models_3d::lowest_ground_in_bbox(editor, x0, z0, x1, z1);
        let mut voxels = p.voxels.clone();
        let min_y = voxels.iter().map(|(v, _)| v[1]).min().unwrap_or(0);
        let base_y = crate::models_3d::footprint_ground(editor, &voxels, min_y).unwrap_or(ground_y);
        for (v, _) in voxels.iter_mut() {
            v[1] += base_y - min_y;
        }
        let foundation = crate::models_3d::foundation_under(editor, &voxels, base_y);
        crate::models_3d::stamp_voxels(editor, &voxels);
        for &([x, y, z], block) in &foundation {
            editor.set_block_absolute(block, x, y, z, None, Some(&[]));
        }
        total += voxels.len();
        let credit = if entry.asks_credit() {
            format!(
                " {}, {}",
                shown(&entry.license_url),
                shown_credit(&entry.credit)
            )
        } else {
            String::new()
        };
        println!(
            "    ImmersiveMap \"{}\" ({}{credit}) {}",
            shown(&entry.title),
            license_name(&entry.license_url),
            shown(&entry.page)
        );
    }
    println!(
        "  Placed {} catalogue model{} ({} blocks)",
        indices.len().to_string().bright_white().bold(),
        if indices.len() == 1 { "" } else { "s" },
        total
    );
}

#[cfg(test)]
pub(super) fn numbers() -> String {
    let fit = (BOUNDS_MARGIN_M, MAX_GRID_BLOCKS, MAX_DEPTH_M);
    format!("{:?}", (GLASS_WEIGHT, fit, OPENING_REACH, GREYS.len()))
}

#[cfg(test)]
pub(super) mod tests;
