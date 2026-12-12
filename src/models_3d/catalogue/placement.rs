//! Catalogue prescan (match by element, fetch, voxelise, gate, claim) and placement.

use super::client::fetch_glb;
use super::gate::{self, Measures};
use super::index::{Entry, Index, Kind, INDEX};
use super::materials::{material, Material};
use crate::args::Args;
use crate::block_definitions::{Block, STONE_BRICKS};
use crate::block_palette::closest_block;
use crate::coordinate_system::geographic::LLBBox;
use crate::models_3d::voxelize::{voxelize_glb_materials, WorldTransform};
use crate::models_3d::FetchError;
use crate::osm_parser::ProcessedElement;
use crate::world_editor::WorldEditor;
use colored::Colorize;
use rayon::prelude::*;
use std::collections::{BTreeMap, HashMap, HashSet};

/// Recessed panes compete with the reveal round them; this keeps a window a window.
const GLASS_WEIGHT: f32 = 1.5;

type ElementKey = (&'static str, u64);
type Built = Result<Vec<([i32; 3], Block)>, String>;

struct Placement {
    model: usize,
    /// min x, min z, max x, max z of the voxels.
    footprint: [i32; 4],
    /// Voxels with the model's base at y = 0.
    voxels: Vec<([i32; 3], Block)>,
}

#[derive(Default)]
pub struct PrescanResult {
    pub suppressed_ids: HashSet<ElementKey>,
    placements: Vec<Placement>,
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

/// GLB origin at the anchor, +X east and -Z north as authored; only the world's own turn and
/// scale apply, never an OSM `direction`.
fn world_transform(args: &Args, anchor_x: i32, anchor_z: i32) -> WorldTransform {
    WorldTransform::new(
        0.0,
        1.0,
        [0.0; 3],
        args.scale,
        args.rotation,
        anchor_x as f32,
        0.0,
        anchor_z as f32,
    )
}

/// Voxels and blocks of one model, or why it is not placed.
fn build(glb: &[u8], transform: WorldTransform, entry: &Entry) -> Built {
    let (voxels, measures, outline) = convert(glb, transform, entry)?;
    let positions: Vec<[i32; 3]> = voxels.iter().map(|(p, _)| *p).collect();
    gate::check(&positions, &outline, &measures)?;
    Ok(voxels)
}

type Converted = (Vec<([i32; 3], Block)>, Measures, Vec<Vec<[f64; 2]>>);

/// The model's voxels and blocks, what the gate measures of them, and its outline in the world.
fn convert(glb: &[u8], transform: WorldTransform, entry: &Entry) -> Result<Converted, String> {
    let (voxels, materials) = voxelize_glb_materials(glb, transform)?;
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
        needs_openings: entry.kind == Kind::Building,
        ..Default::default()
    };
    let weight = |i: usize, w: f32| match kinds[i] {
        Material::Glass(_) => w * GLASS_WEIGHT,
        _ => w,
    };
    let mut out = Vec::with_capacity(voxels.len());
    let mut glass = Vec::with_capacity(voxels.len());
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
        out.push((pos, block));
    }
    (measures.wall_cells, measures.lit_wall_cells) = wall_openings(&out, &glass, OPENING_REACH);
    let outline: Vec<Vec<[f64; 2]>> = entry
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
        .collect();
    Ok((out, measures, outline))
}

/// How far along and up a wall a pane lights it: a bay and a storey either side.
const OPENING_REACH: (i32, i32) = (4, 2);

/// Wall cells (open air beside them, below their column's top) and those within `reach` of glass.
fn wall_openings(out: &[([i32; 3], Block)], glass: &[bool], reach: (i32, i32)) -> (usize, usize) {
    let filled: HashSet<[i32; 3]> = out.iter().map(|(p, _)| *p).collect();
    let panes: HashSet<[i32; 3]> = out
        .iter()
        .zip(glass)
        .filter(|(_, &g)| g)
        .map(|((p, _), _)| *p)
        .collect();
    let mut tops: HashMap<(i32, i32), i32> = HashMap::new();
    for ([x, y, z], _) in out {
        let t = tops.entry((*x, *z)).or_insert(*y);
        *t = (*t).max(*y);
    }
    let (r, ry) = reach;
    let (mut walls, mut lit) = (0, 0);
    for (p, _) in out {
        let open = [(1, 0), (-1, 0), (0, 1), (0, -1)]
            .iter()
            .any(|(dx, dz)| !filled.contains(&[p[0] + dx, p[1], p[2] + dz]));
        if !open || tops[&(p[0], p[2])] <= p[1] {
            continue;
        }
        walls += 1;
        let near = (-ry..=ry).any(|dy| {
            (-r..=r).any(|dx| (-r..=r).any(|dz| panes.contains(&[p[0] + dx, p[1] + dy, p[2] + dz])))
        });
        lit += usize::from(near);
    }
    (walls, lit)
}

/// Finds the indexed models whose elements are in the area, fetches and voxelises them, and
/// claims the elements of each that passes the gate.
pub fn prescan(
    elements: &[ProcessedElement],
    already_suppressed: &HashSet<ElementKey>,
    llbbox: LLBBox,
    args: &Args,
) -> PrescanResult {
    prescan_with(
        &INDEX,
        elements,
        already_suppressed,
        area_of(llbbox, args),
        |e, transform| {
            let glb = fetch_glb(e, &INDEX.stamp).map_err(|err| {
                if matches!(err, FetchError::Failed(_)) {
                    crate::net::note_uncached("3D models (ImmersiveMap)");
                }
                err.to_string()
            })?;
            build(&glb, transform, e)
        },
        |e| transform_for(e, llbbox, args),
    )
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
    crate::landmarks::world_anchor(entry.lat, entry.lon, llbbox, args)
        .map(|(x, z)| world_transform(args, x, z))
}

/// Whether the model or one of the buildings it replaces reaches into `area` (min x, min z,
/// max x, max z). A piece its buildings reach places it too, so none of them is drawn there; a
/// relation the parser keeps can list a building far outside.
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
    if found.is_empty() {
        return PrescanResult::default();
    }
    let built: Vec<(usize, Vec<ElementKey>, Built)> = found
        .into_par_iter()
        .map(|(m, keys, t)| (m, keys, make(&index.models[m], t)))
        .collect();
    let mut result = PrescanResult::default();
    for (m, keys, made) in built {
        let entry = &index.models[m];
        let voxels = match made {
            Ok(v) => v,
            Err(why) => {
                println!("    Left out catalogue model \"{}\": {why}", entry.title);
                continue;
            }
        };
        let (mut x0, mut z0, mut x1, mut z1) = (i32::MAX, i32::MAX, i32::MIN, i32::MIN);
        for ([x, _, z], _) in &voxels {
            (x0, z0, x1, z1) = (x0.min(*x), z0.min(*z), x1.max(*x), z1.max(*z));
        }
        result.suppressed_ids.extend(keys);
        result.placements.push(Placement {
            model: m,
            footprint: [x0, z0, x1, z1],
            voxels,
        });
    }
    result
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
        let entry = &INDEX.models[p.model];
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
        let credit = if entry.license == "CC0" {
            String::new()
        } else {
            format!(" {}, {}", entry.license_url, entry.credit)
        };
        println!(
            "    ImmersiveMap \"{}\" ({}{credit}) {}",
            entry.title, entry.license, entry.page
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
mod tests;
