//! Porches, verandas and engawa: a house's wall steps two blocks in along one
//! side, and the strip becomes a deck on posts under the eave or a roof of its own.

use super::*;
use crate::element_processing::building_facade::SegmentFacade;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum PorchKind {
    /// North American front porch: deck, posts, railing.
    Porch,
    /// Australian and New Zealand veranda.
    Veranda,
    /// Japanese engawa on the garden side: deck and posts, no railing.
    Engawa,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Porch {
    pub(super) kind: PorchKind,
    /// Outline edges the porch runs along, by node pair.
    pub(super) edges: Vec<bool>,
}

/// What the porch choice reads off the house before its walls are laid out.
pub(super) struct PorchInputs<'a> {
    pub(super) element: &'a ProcessedWay,
    pub(super) category: BuildingCategory,
    pub(super) era: ArchEra,
    pub(super) materials: MaterialRegion,
    pub(super) facade: &'a FacadePlan,
    pub(super) storeys: f64,
    pub(super) footprint_m2: f64,
    pub(super) attached: bool,
    pub(super) start_year: Option<i32>,
    /// Stands on residential land, where an untyped small building is a house.
    pub(super) residential_land: bool,
    pub(super) roof_type: RoofType,
    /// The house has a storey over the porch, which then takes a roof of its own.
    pub(super) own_roof: bool,
    /// The entrance a label saw.
    pub(super) entrance: Option<EntranceLabel>,
}

/// The node of the main mapped entrance: at ground level, no service or garage door, `main` first.
pub(super) fn main_entrance_node(nodes: &[ProcessedNode]) -> Option<usize> {
    let n = nodes.len().checked_sub(1)?;
    let rank = |k: usize| -> Option<u8> {
        let tags = &nodes[k].tags;
        let entrance = tags.get("entrance").map(String::as_str);
        let door = tags.get("door").map(String::as_str);
        let upper = tags
            .get("level")
            .and_then(|l| l.trim().parse::<f64>().ok())
            .is_some_and(|l| l != 0.0);
        if (entrance.is_none() && door.is_none())
            || upper
            || entrance == Some("no")
            || door == Some("no")
            || matches!(entrance, Some("service" | "garage"))
            || door == Some("garage")
        {
            return None;
        }
        Some(match entrance {
            Some("main") => 0,
            Some("yes" | "home") | None => 1,
            _ => 2,
        })
    };
    Some((0..n).filter_map(|k| rank(k).map(|r| (r, k))).min()?.1)
}

/// The wall of the main mapped entrance, as the door code places it: the longer wall at its node.
fn main_entrance_wall(nodes: &[ProcessedNode]) -> Option<usize> {
    let k = main_entrance_node(nodes)?;
    let len = |j: usize| {
        (nodes[j].x - nodes[j + 1].x)
            .abs()
            .max((nodes[j].z - nodes[j + 1].z).abs())
    };
    // The first node has no wall before it in the door code's walk.
    Some(
        if k > 0 && len(k - 1) > 0 && (len(k - 1) >= len(k) || len(k) == 0) {
            k - 1
        } else {
            k
        },
    )
}

fn is_detached_house(inp: &PorchInputs) -> bool {
    let house_type = match BuildingCategory::building_type(inp.element) {
        "house" | "detached" | "bungalow" | "villa" | "farm" => true,
        "residential" | "yes" => inp.residential_land,
        _ => false,
    };
    let small = (40.0..=450.0).contains(&inp.footprint_m2);
    let party = inp
        .facade
        .segments
        .iter()
        .flatten()
        .any(|s| s.class == FacadeClass::Party);
    let house = (inp.category == BuildingCategory::House && (house_type || inp.residential_land))
        || (house_type
            && matches!(
                inp.category,
                BuildingCategory::Residential | BuildingCategory::Default
            ));
    house && small && !party && !inp.attached && inp.storeys <= 2.5
}

/// Edges in a straight line with `i`, consecutive with it and facing the same way.
fn straight_with(segs: &[Option<SegmentFacade>], i: usize) -> Vec<usize> {
    let Some(normal) = segs[i].as_ref().map(|s| s.normal) else {
        return Vec::new();
    };
    let n = segs.len();
    let same = |j: usize| segs[j].as_ref().is_some_and(|s| s.normal == normal);
    let mut out = vec![i];
    let mut j = i;
    while out.len() < n {
        j = (j + n - 1) % n;
        if !same(j) || out.contains(&j) {
            break;
        }
        out.push(j);
    }
    j = i;
    while out.len() < n {
        j = (j + 1) % n;
        if !same(j) || out.contains(&j) {
            break;
        }
        out.push(j);
    }
    out
}

/// Four corners filling most of the smallest rectangle round them: no wing or valley.
fn near_rectangle(nodes: &[ProcessedNode]) -> bool {
    let n = nodes.len().saturating_sub(1);
    if n < 4 {
        return false;
    }
    let at = |i: usize| (f64::from(nodes[i % n].x), f64::from(nodes[i % n].z));
    let corners = (0..n)
        .filter(|&i| {
            let (p, v, q) = (at(i + n - 1), at(i), at(i + 1));
            let (ax, az) = (v.0 - p.0, v.1 - p.1);
            let (bx, bz) = (q.0 - v.0, q.1 - v.1);
            let (la, lb) = (ax.hypot(az), bx.hypot(bz));
            la > 0.0 && lb > 0.0 && (ax * bx + az * bz) / (la * lb) < 0.9
        })
        .count();
    if corners != 4 {
        return false;
    }
    let area = ring_area_blocks(nodes);
    let box_area = (0..n)
        .filter_map(|i| {
            let (p, q) = (at(i), at(i + 1));
            let len = (q.0 - p.0).hypot(q.1 - p.1);
            (len > 0.0).then(|| {
                let (ux, uz) = ((q.0 - p.0) / len, (q.1 - p.1) / len);
                let (mut u, mut v) = ((f64::MAX, f64::MIN), (f64::MAX, f64::MIN));
                for k in 0..n {
                    let (x, z) = at(k);
                    let (a, b) = (x * ux + z * uz, z * ux - x * uz);
                    u = (u.0.min(a), u.1.max(a));
                    v = (v.0.min(b), v.1.max(b));
                }
                (u.1 - u.0) * (v.1 - v.0)
            })
        })
        .fold(f64::MAX, f64::min);
    area >= 0.85 * box_area
}

/// Whether the run of edges ends on convex corners both ways, a whole side
/// of the house, not the leg of an L meeting the other wing.
fn convex_ends(element: &ProcessedWay, run: &[usize]) -> bool {
    let nodes = &element.nodes;
    let n = nodes.len() - 1;
    if n < 3 {
        return false;
    }
    let outward = outward_side(nodes);
    let at = |i: usize| (nodes[i % n].x, nodes[i % n].z);
    let convex = |v: usize| {
        let p = at(v + n - 1);
        let q = at(v + 1);
        corner_is_convex(p, at(v), q, outward)
    };
    run.iter().all(|&j| {
        let starts = !run.contains(&((j + n - 1) % n));
        let ends = !run.contains(&((j + 1) % n));
        (!starts || convex(j)) && (!ends || convex(j + 1))
    })
}

/// A porch for a share of the detached houses where porches are the habit.
pub(super) fn pick(inp: &PorchInputs) -> Option<Porch> {
    use MaterialRegion as M;
    if !is_detached_house(inp) || inp.element.tags.contains_key("building:part") {
        return None;
    }
    let old = matches!(
        inp.era,
        ArchEra::HistoricOrnate | ArchEra::TraditionalPreWar
    ) || inp.start_year.is_some_and(|y| y < 1950);
    let modern = matches!(inp.era, ArchEra::PostWarPanel | ArchEra::Contemporary);
    let (kind, chance) = match inp.materials {
        M::NorthAmerica | M::Canada => (
            PorchKind::Porch,
            if old {
                0.7
            } else if modern {
                0.1
            } else {
                0.4
            },
        ),
        // The Sunbelt's suburbs are post-war ranch houses, a front porch the exception.
        M::NorthAmericaSunbelt => (
            PorchKind::Porch,
            if old {
                0.5
            } else if modern {
                0.05
            } else {
                0.1
            },
        ),
        M::Australasia => (
            PorchKind::Veranda,
            if old {
                0.75
            } else if modern {
                0.1
            } else {
                0.45
            },
        ),
        M::Japan if !modern => (PorchKind::Engawa, if old { 0.5 } else { 0.15 }),
        _ => return None,
    };
    // A label saw the street door; an engawa faces the garden.
    let seen = match (inp.entrance, kind) {
        (_, PorchKind::Engawa) | (None | Some(EntranceLabel::Steps), _) => None,
        (Some(EntranceLabel::Level), _) => Some(false),
        (Some(EntranceLabel::Porch), _) => Some(true),
    };
    if seen == Some(false) {
        return None;
    }
    let segs = &inp.facade.segments;
    let len_of = |edges: &[usize]| -> i32 {
        edges
            .iter()
            .filter_map(|&j| segs[j].as_ref())
            .map(|s| s.len)
            .sum()
    };
    // The front, or for an engawa the garden side: away from the street, the sunny one first.
    let side = match kind {
        PorchKind::Engawa => segs
            .iter()
            .enumerate()
            .filter_map(|(i, s)| s.as_ref().map(|s| (i, s)))
            .filter(|(_, s)| s.class != FacadeClass::Street && s.class != FacadeClass::Party)
            .max_by_key(|(i, s)| (s.normal == (0, 1), len_of(&straight_with(segs, *i))))
            .map(|(i, _)| i),
        // Where the door goes: a mapped entrance, the front, else the longest free wall.
        _ => main_entrance_wall(&inp.element.nodes)
            .or(inp.facade.front_segment)
            .or_else(|| longest_free_segment(inp.facade)),
    }?;
    let run = straight_with(segs, side);
    // A run off the grid jogs every few blocks, and its porch roof with it;
    // a single jog along the run reads as straight.
    let nodes = &inp.element.nodes;
    let on_grid = run.iter().all(|&j| {
        nodes
            .get(j)
            .zip(nodes.get(j + 1))
            .is_some_and(|(a, b)| (a.x - b.x).abs().min((a.z - b.z).abs()) <= 1)
    });
    if len_of(&run) < 7 || !on_grid || !convex_ends(inp.element, &run) || !near_rectangle(nodes) {
        return None;
    }
    // Under a storey the porch roofs itself. Else it sits under a straight
    // eave: any side of a hip, the long side of a gable (ridge along the longer side).
    let (nx, nz) = segs[side].as_ref().map_or((0, 0), |s| s.normal);
    let depth = {
        let along = nodes.iter().map(|p| p.x * nx + p.z * nz);
        along.clone().max().unwrap_or(0) - along.min().unwrap_or(0) + 1
    };
    let tagged_ridge = ["roof:direction", "roof:orientation"]
        .iter()
        .any(|k| inp.element.tags.contains_key(*k));
    let eave_side = inp.own_roof
        || match inp.roof_type {
            RoofType::Hipped | RoofType::Pyramidal => true,
            RoofType::Gabled => len_of(&run) >= depth && !tagged_ridge,
            _ => false,
        };
    if !eave_side {
        return None;
    }
    let mut rng = element_rng(inp.element.id ^ 0x9020_C400_0000_0001);
    if !seen.unwrap_or_else(|| rng.random_bool(chance)) {
        return None;
    }
    let mut edges = vec![false; segs.len()];
    for &j in &run {
        edges[j] = true;
    }
    Some(Porch { kind, edges })
}

/// Whether the house's door lands on the porch: a mapped entrance on the porch
/// run, or else the door the stepped walls' plan places, on the porch side.
pub(super) fn door_on_porch(
    outline: &ProcessedWay,
    porch: &Porch,
    stepped: &ProcessedWay,
    plan: &FacadePlan,
) -> bool {
    let nodes = &outline.nodes;
    let mapped = nodes.iter().any(|p| {
        [p.tags.get("entrance"), p.tags.get("door")]
            .iter()
            .flatten()
            .any(|v| v.as_str() != "no")
    });
    if mapped {
        return main_entrance_wall(nodes).is_some_and(|w| porch.edges.get(w) == Some(&true));
    }
    let Some(j) = porch.edges.iter().position(|&e| e) else {
        return false;
    };
    let outward = outward_side(nodes);
    let normal = compute_outward_normal(
        nodes[j].x,
        nodes[j].z,
        nodes[j + 1].x,
        nodes[j + 1].z,
        outward,
    );
    // As plan_synthetic_entrance: the front, else the longest free wall, passing over one too short.
    let too_short = |i: usize| {
        let span = match (stepped.nodes.get(i), stepped.nodes.get(i + 1)) {
            (Some(a), Some(b)) => (a.x - b.x).abs().max((a.z - b.z).abs()) + 1,
            _ => 0,
        };
        plan.segments
            .get(i)
            .and_then(|s| s.as_ref())
            .is_none_or(|s| s.len < 4)
            || span < 5
    };
    let door = plan.front_segment.or_else(|| longest_free_segment(plan));
    let door = match door {
        Some(i) if too_short(i) => longest_free_segment(plan).filter(|&i| !too_short(i)),
        d => d,
    };
    door.and_then(|i| plan.segments.get(i)?.as_ref())
        .is_some_and(|s| s.normal == normal)
}

/// A porch edge's outer row of cells and its outward normal.
type PorchRow = (Vec<(i32, i32)>, (i32, i32));

/// The strip cells of a porch: the outline's row of each porch edge, which
/// carries the posts and rail, and the row inside it.
fn porch_rows(
    outline: &[ProcessedNode],
    porch: &Porch,
    strip: &FnvHashSet<(i32, i32)>,
) -> Vec<PorchRow> {
    let outward = outward_side(outline);
    let mut rows = Vec::new();
    for (i, w) in outline.windows(2).enumerate() {
        if !porch.edges.get(i).copied().unwrap_or(false) {
            continue;
        }
        let normal = compute_outward_normal(w[0].x, w[0].z, w[1].x, w[1].z, outward);
        if normal == (0, 0) {
            continue;
        }
        let line: Vec<(i32, i32)> = bresenham_line(w[0].x, 0, w[0].z, w[1].x, 0, w[1].z)
            .into_iter()
            .map(|(x, _, z)| (x, z))
            .filter(|c| strip.contains(c))
            .collect();
        rows.push((line, normal));
    }
    rows
}

/// Whether the porch takes a roof of its own at the ground-storey ceiling:
/// a house with a storey over it, where the main eave is a storey too high.
pub(super) fn own_roof(config: &BuildingConfig) -> bool {
    config.building_height - config.grammar_anchor() >= 2 * config.floor_cycle
}

/// The outer row of the porch, which the main roof keeps its second eave
/// ring off where the porch takes a roof of its own.
pub(super) fn outer_cells(
    outline: &[ProcessedNode],
    porch: &Porch,
    strip: &FnvHashSet<(i32, i32)>,
) -> Vec<(i32, i32)> {
    porch_rows(outline, porch, strip)
        .into_iter()
        .flat_map(|(line, _)| line)
        .collect()
}

/// Builds the deck, posts, rail and, where it needs one, the porch roof,
/// once the house and its roof stand.
#[allow(clippy::too_many_arguments)]
pub(super) fn generate(
    editor: &mut WorldEditor,
    args: &Args,
    outline: &[ProcessedNode],
    porch: &Porch,
    config: &BuildingConfig,
    facade: &FacadePlan,
    strip: &FnvHashSet<(i32, i32)>,
    road: &CoordinateBitmap,
    footprints: &CoordinateBitmap,
) {
    let abs = config.abs_terrain_offset;
    let s = config.start_y_offset;
    let force = Some(&[][..]);
    let (deck, fence) = match porch.kind {
        PorchKind::Porch | PorchKind::Veranda => (SPRUCE_SLAB, BIRCH_FENCE),
        PorchKind::Engawa => (DARK_OAK_SLAB, DARK_OAK_FENCE),
    };
    let plinth = base_course_for_wall(config.wall_block);
    let rows = porch_rows(outline, porch, strip);
    if rows.iter().all(|(line, _)| line.is_empty()) {
        return;
    }
    let own = own_roof(config);
    // The ground-storey ceiling, or for a single storey the top of the wall.
    let roof_y = (config.ground_floor_top() + 1).min(s + config.building_height);
    let top_scan = s + config.building_height + 3;
    // Every cell of the porch that carries rail or post, so rows meeting at a bend or a
    // corner join each other.
    let mut rail_cells: FnvHashSet<(i32, i32)> = FnvHashSet::default();
    for (line, (nx, nz)) in rows.iter().filter(|(line, _)| line.len() >= 3) {
        let n = line.len();
        let door = |c: (i32, i32)| facade.is_door(c.0 - nx, c.1 - nz);
        for i in 0..n {
            if porch.kind != PorchKind::Engawa
                && !(i.saturating_sub(1)..=(i + 1).min(n - 1)).any(|j| door(line[j]))
            {
                rail_cells.insert(line[i]);
            }
        }
    }
    let joined = |(x, z): (i32, i32)| {
        let has = |c: (i32, i32)| rail_cells.contains(&c);
        (
            has((x, z - 1)),
            has((x, z + 1)),
            has((x + 1, z)),
            has((x - 1, z)),
        )
    };
    for (line, normal) in &rows {
        let (nx, nz) = *normal;
        let inner = |c: (i32, i32)| (c.0 - nx, c.1 - nz);
        let n = line.len();
        if n < 3 {
            continue;
        }
        // The deck over both rows, its edge down to the ground.
        for &c in line {
            for cell in [c, inner(c)] {
                if !strip.contains(&cell) {
                    continue;
                }
                editor.set_block_with_properties_absolute(
                    make_top_slab(deck),
                    cell.0,
                    s + abs,
                    cell.1,
                    None,
                    force,
                );
                if args.terrain() {
                    let ground = editor
                        .terrain_level(cell.0, cell.1)
                        .unwrap_or(args.ground_level);
                    for y in ground..s {
                        editor.set_block_absolute(plinth, cell.0, y + abs, cell.1, None, force);
                    }
                }
            }
        }
        // Posts evenly along the outer row, the ends included.
        let spans = (((n - 1) as f64) / 3.0).round().max(1.0) as usize;
        let door = |c: (i32, i32)| facade.is_door(inner(c).0, inner(c).1);
        let gap: Vec<bool> = (0..n)
            .map(|i| (i.saturating_sub(1)..=(i + 1).min(n - 1)).any(|j| door(line[j])))
            .collect();
        // A post in the door's gap moves to the nearest cell beside it not next to another.
        let mut posts: Vec<usize> = Vec::new();
        for i in 0..=spans {
            let at = (i * (n - 1) + spans / 2) / spans;
            let free = (0..n)
                .filter(|&k| !gap[k] && posts.iter().all(|p| p.abs_diff(k) > 1))
                .min_by_key(|&k| k.abs_diff(at));
            if let Some(k) = free {
                posts.push(k);
            }
        }
        // The main eave over each cell of the outer row, before the posts go up.
        let eave: Vec<Option<i32>> = line
            .iter()
            .map(|c| {
                (s + 2..=top_scan).find(|&y| {
                    editor
                        .get_block_absolute(c.0, y + abs, c.1)
                        .is_some_and(|b| b != AIR)
                })
            })
            .collect();
        // Where the main eave covers part of the row, the rest is roofed level
        // with it, so the two read as one eave rather than a roof on a roof.
        let level = if own {
            roof_y
        } else {
            eave.iter().flatten().copied().min().unwrap_or(roof_y)
        };
        let railed = |j: usize| !gap[j] && rail_cells.contains(&line[j]);
        for (i, &c) in line.iter().enumerate() {
            let post = posts.contains(&i);
            if post {
                // Up to whatever roof hangs over it, the porch's own or the main eave.
                let hit = eave[i];
                let to = if own {
                    roof_y - 1
                } else {
                    hit.unwrap_or(level) - 1
                };
                for y in s + 1..=to {
                    let (n, so, e, w) = if y == s + 1 && railed(i) {
                        joined(c)
                    } else {
                        (false, false, false, false)
                    };
                    editor.set_block_with_properties_absolute(
                        crate::element_processing::connected_blocks::connected_fence(
                            fence, n, so, e, w,
                        ),
                        c.0,
                        y + abs,
                        c.1,
                        None,
                        force,
                    );
                }
            } else if railed(i) {
                let (n, so, e, w) = joined(c);
                editor.set_block_with_properties_absolute(
                    crate::element_processing::connected_blocks::connected_fence(
                        fence, n, so, e, w,
                    ),
                    c.0,
                    s + 1 + abs,
                    c.1,
                    None,
                    force,
                );
            }
            // Steps down to the path before the door.
            if gap[i] && porch.kind != PorchKind::Engawa && args.terrain() {
                for d in 1..=3 {
                    let (sx, sz) = (c.0 + nx * d, c.1 + nz * d);
                    let ground = editor.terrain_level(sx, sz).unwrap_or(args.ground_level);
                    let y = s + 1 - d;
                    if ground >= y || road.contains(sx, sz) || footprints.contains(sx, sz) {
                        break;
                    }
                    let facing = match facing_for_normal(-nx, -nz) {
                        "north" => StairFacing::North,
                        "south" => StairFacing::South,
                        "east" => StairFacing::East,
                        _ => StairFacing::West,
                    };
                    editor.set_block_with_properties_absolute(
                        create_stair_with_properties(
                            STONE_BRICK_STAIRS,
                            facing,
                            StairShape::Straight,
                        ),
                        sx,
                        y + abs,
                        sz,
                        None,
                        force,
                    );
                    for fy in ground..y {
                        editor.set_block_absolute(plinth, sx, fy + abs, sz, None, force);
                    }
                }
            }
        }
        // A shed roof of its own in the main roof's material: a flat inner row
        // against the wall, the outer row stepping down.
        let (slab, stair) = roof_material(editor, line, *normal, s + config.building_height, abs);
        let outer_facing = match facing_for_normal(-nx, -nz) {
            "north" => StairFacing::North,
            "south" => StairFacing::South,
            "east" => StairFacing::East,
            _ => StairFacing::West,
        };
        let outer = match stair {
            Some(st) => create_stair_with_properties(st, outer_facing, StairShape::Straight),
            None => BlockWithProperties::simple(slab),
        };
        // Under a storey the porch roof takes the place of the sills along it.
        let (white, black): (Option<&[Block]>, Option<&[Block]>) = if own {
            (None, Some(&[]))
        } else {
            (Some(&[AIR]), None)
        };
        for (i, &c) in line.iter().enumerate() {
            if !own && eave[i].is_some() {
                continue;
            }
            let ic = inner(c);
            if strip.contains(&ic) {
                editor.set_block_with_properties_absolute(
                    make_top_slab(slab),
                    ic.0,
                    level + abs,
                    ic.1,
                    white,
                    black,
                );
            }
            editor.set_block_with_properties_absolute(
                outer.clone(),
                c.0,
                level + abs,
                c.1,
                white,
                black,
            );
        }
    }
}

/// The slab, and the stair if it is laid in stairs, of the main roof's eave
/// over the porch, to roof the porch in.
fn roof_material(
    editor: &WorldEditor,
    line: &[(i32, i32)],
    (nx, nz): (i32, i32),
    wall_top: i32,
    abs: i32,
) -> (Block, Option<Block>) {
    for &(x, z) in line {
        for c in [(x - nx, z - nz), (x - 2 * nx, z - 2 * nz)] {
            for y in wall_top - 1..=wall_top + 8 {
                let Some(b) = editor.get_block_absolute(c.0, y + abs, c.1) else {
                    continue;
                };
                if b.name().ends_with("_stairs") {
                    return (roof_slab_for_stair(b).unwrap_or(SPRUCE_SLAB), Some(b));
                }
                if b.name().ends_with("_slab") {
                    return (b, None);
                }
            }
        }
    }
    (SPRUCE_SLAB, Some(SPRUCE_STAIRS))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A closed ring of `points`, with an `entrance` tag on the nodes listed in `entrances`.
    fn ring(points: &[(i32, i32)], entrances: &[(usize, &str)]) -> Vec<ProcessedNode> {
        let mut nodes: Vec<ProcessedNode> = points
            .iter()
            .enumerate()
            .map(|(i, &(x, z))| ProcessedNode {
                id: i as u64,
                tags: entrances
                    .iter()
                    .filter(|(k, _)| *k == i)
                    .map(|(_, v)| ("entrance".to_string(), v.to_string()))
                    .collect(),
                x,
                z,
            })
            .collect();
        nodes.push(nodes[0].clone());
        nodes
    }

    #[test]
    fn the_main_entrance_wins_over_a_service_door_listed_first() {
        let nodes = ring(
            &[(10, 0), (10, 8), (5, 8), (0, 8), (0, 0), (5, 0)],
            &[(2, "service"), (5, "main")],
        );
        let wall = main_entrance_wall(&nodes).expect("a main entrance");
        assert!(
            nodes[wall].z == 0 && nodes[wall + 1].z == 0,
            "the door wall is the front, not edge {wall}"
        );
    }

    #[test]
    fn a_corner_door_belongs_to_the_longer_wall() {
        let nodes = ring(&[(0, 0), (10, 0), (10, 4), (0, 4)], &[(1, "yes")]);
        assert_eq!(main_entrance_wall(&nodes), Some(0));
    }
}
