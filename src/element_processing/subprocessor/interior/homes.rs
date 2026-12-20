//! Homes: a block's storeys split into flats off a corridor, a flat or a house storey
//! into a living room or landing with rooms behind it, each room furnished for its use.
//!
//! Rooms and furniture spots come from the footprint, so tiles building parts of one
//! house agree; the world is only read to check a spot is free or has glass behind it.

use super::canvas::{
    bed, facing, facing_block, hanging_lantern, mix, pick, seat, top_slab, Canvas, Cell, Frame,
    Wood, DIRS,
};
use super::{book_shelf, chest, table_set, FloorCtx};
use crate::block_definitions::*;
use crate::element_processing::buildings::cached_prop_block;
use crate::element_processing::subprocessor::buildings_loot::LootTheme;
use std::collections::{HashMap, HashSet, VecDeque};

/// Least floor a home needs.
const MIN_HOME_CELLS: usize = 20;
/// Least floor of a building that does not say it is a home: smaller is a shed or a
/// garage more often than a home.
const MIN_UNTYPED_HOME_CELLS: usize = 45;
/// Storey footprint from which a block of flats is split into flats off a corridor.
pub(super) const FLATS_MIN_CELLS: usize = 170;
/// Frontage of a flat along the corridor, its party wall included.
const FLAT_LEN: i32 = 11;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Room {
    Kitchen,
    Dining,
    Bedroom,
    Child,
    Bath,
    Study,
}

impl Room {
    /// Width across the strip the room likes, and the least it makes do with.
    fn widths(self) -> (i32, i32) {
        match self {
            Room::Bedroom => (5, 3),
            Room::Kitchen => (5, 3),
            Room::Child | Room::Dining | Room::Study => (4, 3),
            Room::Bath => (3, 2),
        }
    }
}

/// Which rooms a storey of a dwelling holds.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Storey {
    /// Everything on one floor: a flat, a bungalow, a home over a shop.
    Whole,
    /// A house's ground floor: living room, kitchen, toilet, dining room.
    Day,
    /// A house's upper floor: bedrooms and a bathroom off a landing.
    Night,
}

/// The look one dwelling keeps through its rooms.
#[derive(Clone, Copy)]
struct Style {
    wood: Wood,
    /// Stairs the sofa is made of, and the trapdoors at its ends.
    sofa: Block,
    arm: Block,
    rug: Block,
    runner: Block,
    /// Carpets of the bedrooms, one per room in turn.
    carpets: [Block; 3],
    counter: Block,
    bed: Block,
    seed: u64,
}

const SOFAS: [Block; 8] = [
    POLISHED_ANDESITE_STAIRS,
    SMOOTH_SANDSTONE_STAIRS,
    RED_NETHER_BRICK_STAIRS,
    QUARTZ_STAIRS,
    DARK_PRISMARINE_STAIRS,
    MANGROVE_STAIRS,
    BLACKSTONE_STAIRS,
    WARPED_STAIRS,
];
const RUGS: [Block; 6] = [
    RED_CARPET,
    LIGHT_GRAY_CARPET,
    CYAN_CARPET,
    WHITE_CARPET,
    GREEN_CARPET,
    LIGHT_BLUE_CARPET,
];
const POTS: [Block; 4] = [
    POTTED_RED_TULIP,
    POTTED_DANDELION,
    POTTED_BLUE_ORCHID,
    POTTED_ALLIUM,
];

impl Style {
    fn new(ctx: &FloorCtx, key: (i32, i32)) -> Self {
        let h = mix(key.0, key.1, ctx.seed ^ 0x40_4E5);
        let wood = ctx.wood;
        let arm = if wood.planks == SPRUCE_PLANKS {
            SPRUCE_TRAPDOOR
        } else if wood.planks == DARK_OAK_PLANKS {
            DARK_OAK_TRAPDOOR
        } else {
            OAK_TRAPDOOR
        };
        let rug = pick(&RUGS, h >> 8);
        let carpets = [
            pick(&RUGS, h >> 16),
            pick(&RUGS, (h >> 20) + 1),
            pick(&RUGS, (h >> 24) + 2),
        ];
        Self {
            wood,
            sofa: pick(&SOFAS, h),
            arm,
            rug,
            runner: pick(&[RED_CARPET, LIGHT_GRAY_CARPET, GREEN_CARPET], h >> 28),
            carpets,
            counter: pick(
                &[
                    QUARTZ_BLOCK,
                    POLISHED_ANDESITE,
                    wood.planks,
                    SMOOTH_STONE,
                    WHITE_CONCRETE,
                    BIRCH_PLANKS,
                ],
                h >> 32,
            ),
            bed: if (h >> 36).is_multiple_of(3) {
                WHITE_BED
            } else {
                RED_BED_NORTH_HEAD
            },
            seed: h,
        }
    }
}

/// Furnishes one home unit of a storey.
pub(super) fn home(c: &mut Canvas, zone: u16, ctx: &FloorCtx, storey: Storey) {
    let least = if ctx.home_type {
        MIN_HOME_CELLS
    } else {
        MIN_UNTYPED_HOME_CELLS
    };
    if c.area(zone) < least {
        return;
    }
    if ctx.flats && c.area(zone) >= FLATS_MIN_CELLS {
        if let Some(split) = split_flats(c, zone) {
            corridor(c, split.hall, ctx);
            for flat in split.rooms {
                dwelling(c, flat, ctx, Storey::Whole);
            }
            return;
        }
    }
    // Too narrow for a corridor, a long block is homes side by side. Each has all its
    // rooms on every floor, as the one ladder climbs in only one of them.
    if let Some(row) = split_row(c, zone, ctx.single_house) {
        c.claim_entries(&row);
        for house in row {
            dwelling(c, house, ctx, Storey::Whole);
        }
        return;
    }
    dwelling(c, zone, ctx, storey);
}

/// A long thin house, such as a terrace mapped as one outline, as houses side by side
/// across its length, each wall missing the doorways and the ladder.
fn split_row(c: &mut Canvas, zone: u16, single_house: bool) -> Option<Vec<u16>> {
    let b = c.bounds(zone)?;
    let g = Frame::new(b, if b.long_x() { (0, 1) } else { (1, 0) });
    let (a0, a1, v0, _) = extent(c, zone, &g)?;
    let across = a1 - a0 + 1;
    // How deep the home is on average; a slanting outline's bounds overstate it.
    let deep = room_floor(c, zone).len() as i32 / across.max(1);
    if across < 18 || across * 2 < deep * 5 {
        return None;
    }
    // A building that says it is one house is one, unless longer than any house is.
    if single_house && across < 32 {
        return None;
    }
    // Every cut crosses the home once, so no courtyard or wing has it pass twice.
    let mut spans: std::collections::HashMap<i32, (i32, i32, i32)> = Default::default();
    for (x, z) in c.cells_any(zone) {
        let (u, v) = g.local(x, z);
        let s = spans.entry(u).or_insert((v, v, 0));
        *s = (s.0.min(v), s.1.max(v), s.2 + 1);
    }
    if spans.values().any(|&(lo, hi, n)| hi - lo + 1 != n) {
        return None;
    }
    let count = ((across + 1) / 11).max(2);
    for shift in [0, 1, -1, 2, -2] {
        let cuts: Vec<i32> = (1..count)
            .map(|k| a0 + k * (across + 1) / count - 1 + shift)
            .collect();
        if let Some(houses) = c.split_strip(zone, &g, v0 - 1, &cuts) {
            return Some(houses);
        }
    }
    None
}

/// Flats off one corridor along the block, or both sides of it in a deep block.
fn split_flats(c: &mut Canvas, zone: u16) -> Option<super::canvas::Corridor> {
    let b = c.bounds(zone)?;
    let span = b.width().min(b.depth());
    // The span counts the outer walls; a flat wants five rows of floor at least.
    let depth = if span >= 2 * (7 + 1) + 2 {
        (span - 2) / 2 - 1
    } else {
        span - 3
    };
    if depth < 6 {
        return None;
    }
    let split = c.split_corridor_with(zone, FLAT_LEN, depth, true)?;
    (!split.rooms.is_empty()).then_some(split)
}

/// The shared corridor of a block of flats: a plant at each end.
fn corridor(c: &mut Canvas, zone: u16, ctx: &FloorCtx) {
    c.focus(zone);
    for (x, z) in corners(c, zone) {
        if mix(x, z, ctx.seed ^ 0xC0).is_multiple_of(2) {
            c.put(x, 1, z, pick(&[AZALEA, FLOWERING_AZALEA], mix(x, z, 5)));
        }
    }
}

/// One dwelling, or one storey of a house: its rooms walled off, then furnished.
fn dwelling(c: &mut Canvas, zone: u16, ctx: &FloorCtx, storey: Storey) {
    c.focus(zone);
    let key = if ctx.flats {
        c.bounds(zone).map_or((0, 0), |b| (b.min_x, b.min_z))
    } else {
        ctx.origin
    };
    let style = Style::new(ctx, key);
    let Some(f) = home_frame(c, zone, ctx) else {
        return;
    };
    let rooms = carve(c, zone, &f, storey, ctx);
    let has = |r: Room| rooms.iter().any(|&(_, t)| t == r);
    let kitchenette = storey != Storey::Night && !has(Room::Kitchen);
    let sleeper = storey == Storey::Whole && !has(Room::Bedroom);
    let mut bedrooms = 0;
    for &(room, kind) in &rooms {
        c.focus(room);
        match kind {
            Room::Kitchen => kitchen(c, room, &style, ctx),
            Room::Bath => bathroom(c, room, &style, ctx),
            Room::Bedroom | Room::Child => {
                bedroom(
                    c,
                    room,
                    &style,
                    ctx,
                    kind == Room::Bedroom,
                    style.carpets[bedrooms % 3],
                );
                bedrooms += 1;
            }
            Room::Dining => dining(c, room, &style),
            Room::Study => study(c, room, &style),
        }
    }
    // Boards on the ground floor of the living rooms, landings and bedrooms.
    if ctx.ground {
        for &(room, kind) in &rooms {
            if matches!(
                kind,
                Room::Bedroom | Room::Child | Room::Dining | Room::Study
            ) {
                c.focus(room);
                for (x, z) in room_floor(c, room) {
                    c.floor(x, z, style.wood.planks);
                }
            }
        }
        c.focus(zone);
        for (x, z) in room_floor(c, zone) {
            c.floor(x, z, style.wood.planks);
        }
    }
    c.focus(zone);
    match storey {
        // A storey too narrow for a bedroom of its own sleeps on the landing.
        Storey::Night if !has(Room::Bedroom) && !has(Room::Child) => {
            bedroom(c, zone, &style, ctx, true, style.carpets[0])
        }
        Storey::Night => hall(c, zone, &style),
        _ => living(c, zone, &style, ctx, kitchenette, sleeper),
    }
    ceiling_lamp(c, zone);
    for &(room, kind) in &rooms {
        if kind != Room::Dining {
            c.focus(room);
            ceiling_lamp(c, room);
        }
    }
    c.focus(zone);
}

/// Front of the dwelling: where its door is, else where the ladder comes up.
fn home_frame(c: &Canvas, zone: u16, ctx: &FloorCtx) -> Option<Frame> {
    let b = c.bounds(zone)?;
    if let Some(e) = c.entry(zone) {
        return Some(Frame::new(b, e.inward));
    }
    if let Some((cell, n)) = ctx.ladder {
        if c.zone_of(cell.0, cell.1) == zone {
            return Some(Frame::new(b, n));
        }
    }
    c.frame(zone)
}

/// Room floor of a unit, from the footprint.
fn room_floor(c: &Canvas, zone: u16) -> Vec<(i32, i32)> {
    c.cells_any(zone)
        .into_iter()
        .filter(|&(x, z)| c.floor_cell(x, z))
        .collect()
}

/// Extent of a unit's floor in a frame: (u0, u1, v0, v1).
fn extent(c: &Canvas, zone: u16, f: &Frame) -> Option<(i32, i32, i32, i32)> {
    let cells = room_floor(c, zone);
    let us = cells.iter().map(|&(x, z)| f.local(x, z).0);
    let vs = cells.iter().map(|&(x, z)| f.local(x, z).1);
    Some((us.clone().min()?, us.max()?, vs.clone().min()?, vs.max()?))
}

/// Walls rooms off the back of the dwelling (or off its side when shallow), leaving
/// the front as the living room or landing. Returns the rooms and their uses.
fn carve(c: &mut Canvas, zone: u16, f: &Frame, storey: Storey, ctx: &FloorCtx) -> Vec<(u16, Room)> {
    let Some((u0, u1, _, _)) = extent(c, zone, f) else {
        return Vec::new();
    };
    let wanted: &[Room] = match storey {
        Storey::Whole => &[Room::Bedroom, Room::Bath, Room::Kitchen, Room::Child],
        Storey::Day => &[Room::Kitchen, Room::Bath, Room::Dining, Room::Study],
        Storey::Night => &[
            Room::Bedroom,
            Room::Bath,
            Room::Child,
            Room::Child,
            Room::Study,
        ],
    };
    let floor = room_floor(c, zone);
    let area = floor.len() as i32;
    // Rooms the floor affords, besides the living room or landing.
    let afford = match storey {
        Storey::Whole => match area {
            0..=27 => 0,
            28..=49 => 2,
            50..=89 => 3,
            _ => 4,
        },
        Storey::Day => match area {
            0..=24 => 0,
            25..=54 => 1,
            55..=99 => 2,
            _ => 3,
        },
        Storey::Night => match area {
            0..=17 => 0,
            18..=39 => 2,
            40..=69 => 3,
            _ => 4,
        },
    };
    if afford == 0 {
        return Vec::new();
    }
    // Plans with the strip along the back or along either side, its wall at a few
    // rows, best first; the first one whose walls miss the doorways is built.
    let Some(b) = c.bounds(zone) else {
        return Vec::new();
    };
    let door_u = c
        .entry(zone)
        .map(|e| f.local(e.cell.0, e.cell.1).0)
        .unwrap_or((u0 + u1) / 2);
    let mut plans: Vec<Plan> = Vec::new();
    for (k, g) in [*f, Frame::new(b, f.dir(-1, 0)), Frame::new(b, f.dir(1, 0))]
        .into_iter()
        .enumerate()
    {
        let Some((a0, a1, b0, b1)) = extent(c, zone, &g) else {
            continue;
        };
        let deep = b1 - b0 + 1;
        let across = a1 - a0 + 1;
        // Rooms that fit across at a comfortable width, or more of them squeezed to the
        // least they make do with; widened in turn with what is left.
        for tight in [false, true] {
            let room_width = |r: Room| {
                let (pref, least) = r.widths();
                if tight {
                    least
                } else {
                    (pref + least + 1) / 2
                }
            };
            let mut rooms: Vec<Room> = Vec::new();
            let mut used = -1;
            for &r in wanted.iter().take(afford) {
                let need = room_width(r) + 1;
                if used + need <= across {
                    rooms.push(r);
                    used += need;
                }
            }
            if rooms.is_empty() {
                continue;
            }
            if rooms.len() >= 3 {
                if let Some(i) = rooms.iter().position(|&r| r == Room::Bath) {
                    let bath = rooms.remove(i);
                    rooms.insert(1, bath);
                }
            }
            let mut widths: Vec<i32> = rooms.iter().map(|r| r.widths().1).collect();
            let mut spare = across - (widths.iter().sum::<i32>() + rooms.len() as i32 - 1);
            while spare > 0 {
                let mut grew = false;
                for (i, r) in rooms.iter().enumerate() {
                    if spare > 0 && widths[i] < r.widths().0 {
                        widths[i] += 1;
                        spare -= 1;
                        grew = true;
                    }
                }
                if !grew {
                    break;
                }
            }
            // A wide strip takes more rooms rather than a few huge ones.
            let filler = if storey == Storey::Day {
                Room::Study
            } else {
                Room::Child
            };
            while rooms.len() < 6 && spare > filler.widths().0 {
                rooms.push(filler);
                widths.push(filler.widths().0);
                spare -= filler.widths().0 + 1;
            }
            // What is left is spread over the rooms, the bathroom aside.
            let wide: Vec<usize> = (0..rooms.len())
                .filter(|&i| rooms[i] != Room::Bath)
                .collect();
            let spread = if wide.is_empty() {
                (0..rooms.len()).collect()
            } else {
                wide
            };
            for i in 0..spare.max(0) as usize {
                widths[spread[i % spread.len()]] += 1;
            }
            let last = widths.len() - 1;
            let mut cuts = Vec::new();
            let mut at = a0;
            for w in &widths[..last] {
                at += w;
                cuts.push(at);
                at += 1;
            }
            // Rows kept at the front: a landing upstairs, else the larger share for living.
            let (hub_want, hub_least, strip_least) = match storey {
                Storey::Night => (if deep >= 8 { 2 } else { 1 }, 1, 3),
                _ => (deep - ((deep * 9 + 10) / 20).clamp(3, 6) - 1, 3, 3),
            };
            for shift in [0, -1, 1, -2, 2] {
                let hub = hub_want + shift;
                let strip = deep - hub - 1;
                if hub < hub_least || strip < strip_least {
                    continue;
                }
                let v_wall = b0 + hub;
                // The way in stays in the living room or landing.
                if c.entry(zone)
                    .is_some_and(|e| g.local(e.cell.0, e.cell.1).1 > v_wall)
                {
                    continue;
                }
                // Every room gets floor of its own, which a slanting outline may deny.
                let mut floor_of = vec![0; cuts.len() + 1];
                for &(x, z) in &floor {
                    let (u, v) = g.local(x, z);
                    if v > v_wall && !cuts.contains(&u) {
                        floor_of[cuts.iter().filter(|&&cut| cut < u).count()] += 1;
                    }
                }
                if floor_of.iter().any(|&n| n < 4) {
                    continue;
                }
                // The side away from the door, then the back, then the other side.
                let side_pref = match k {
                    0 => 1,
                    _ => {
                        let towards = if k == 1 { -1 } else { 1 };
                        if (door_u - (u0 + u1) / 2) * towards <= 0 {
                            2
                        } else {
                            0
                        }
                    }
                };
                // Rooms squeezed below a comfortable width count for less.
                let squeezed = rooms
                    .iter()
                    .zip(&widths)
                    .filter(|&(&r, &w)| w < (r.widths().0 + r.widths().1 + 1) / 2)
                    .count() as i32;
                // A living room only three rows deep across the whole home is a corridor.
                let shallow = storey != Storey::Night && hub < 4 && across > 2 * hub + 2;
                // Upstairs in a house the bedrooms come first.
                let sleepless = storey == Storey::Night
                    && !rooms
                        .iter()
                        .any(|&r| matches!(r, Room::Bedroom | Room::Child));
                let score = rooms.len() as i32 * 100 - squeezed * 40 - shift.abs() * 10
                    + side_pref * 3
                    - (strip - 4).abs()
                    - if shallow { 60 } else { 0 }
                    - if sleepless { 70 } else { 0 };
                plans.push((score, g, v_wall, rooms.clone(), cuts.clone()));
            }
        }
    }
    plans.sort_by_key(|p| std::cmp::Reverse(p.0));
    for (_, g, v_wall, rooms, cuts) in plans {
        if let Some(ids) = c.split_strip(zone, &g, v_wall, &cuts) {
            let mut out: Vec<(u16, Room)> = ids.into_iter().zip(rooms).collect();
            // The ladder climbs where people pass, so never through the bathroom.
            if let Some((cell, _)) = ctx.ladder {
                let at = c.zone_of(cell.0, cell.1);
                if let Some(i) = out.iter().position(|&(id, r)| id == at && r == Room::Bath) {
                    if let Some(j) = out.iter().position(|&(id, r)| id != at && r != Room::Bath) {
                        let (a, b) = (out[i].1, out[j].1);
                        out[i].1 = b;
                        out[j].1 = a;
                    }
                }
            }
            return out;
        }
    }
    Vec::new()
}

/// A way to wall rooms off: its score, frame, dividing row, rooms and the columns
/// between them.
type Plan = (i32, Frame, i32, Vec<Room>, Vec<i32>);

/// A furniture spot: its score, cells along a wall and the direction into the room.
type Spot = (i32, Vec<(i32, i32)>, (i32, i32));

/// Straight stretch of room floor along one wall, with the direction into the room.
struct Run {
    cells: Vec<(i32, i32)>,
    n: (i32, i32),
}

impl Run {
    /// Along the wall, from the first cell to the next.
    fn t(&self) -> (i32, i32) {
        (self.n.1.abs(), self.n.0.abs())
    }
}

/// Every run of a room, cells inside doorways and at the ladder left out.
fn runs(c: &Canvas, zone: u16) -> Vec<Run> {
    let floor = room_floor(c, zone);
    let set: HashSet<(i32, i32)> = floor.iter().copied().collect();
    let mut out = Vec::new();
    for d in DIRS {
        let n = (-d.0, -d.1);
        let along_x = n.0 == 0;
        let mut cells: Vec<(i32, i32)> = floor
            .iter()
            .copied()
            .filter(|&(x, z)| !set.contains(&(x + d.0, z + d.1)) && c.cell(x, z) != Cell::Keep)
            .collect();
        cells.sort_by_key(|&(x, z)| if along_x { (z, x) } else { (x, z) });
        let t = if along_x { (1, 0) } else { (0, 1) };
        let mut cur: Vec<(i32, i32)> = Vec::new();
        for p in cells {
            if let Some(&last) = cur.last() {
                if (p.0 - last.0, p.1 - last.1) != t {
                    out.push(Run {
                        cells: std::mem::take(&mut cur),
                        n,
                    });
                }
            }
            cur.push(p);
        }
        if !cur.is_empty() {
            out.push(Run { cells: cur, n });
        }
    }
    out
}

/// Floor cells with walls on two sides.
fn corners(c: &Canvas, zone: u16) -> Vec<(i32, i32)> {
    let floor = room_floor(c, zone);
    let set: HashSet<(i32, i32)> = floor.iter().copied().collect();
    floor
        .iter()
        .copied()
        .filter(|&(x, z)| {
            let closed: Vec<bool> = DIRS
                .iter()
                .map(|d| !set.contains(&(x + d.0, z + d.1)))
                .collect();
            (0..4).any(|i| closed[i] && closed[(i + 1) % 4])
        })
        .collect()
}

/// Steps from \`from\` along \`d\` that stay on the room's floor.
fn reach(c: &Canvas, zone: u16, from: (i32, i32), d: (i32, i32)) -> i32 {
    let mut k = 0;
    loop {
        let (x, z) = (from.0 + d.0 * (k + 1), from.1 + d.1 * (k + 1));
        if c.zone_of(x, z) != zone || !c.floor_cell(x, z) {
            return k;
        }
        k += 1;
    }
}

/// Distance of each floor cell from the room's walls, 1 against a wall.
fn depth_map(c: &Canvas, zone: u16) -> HashMap<(i32, i32), i32> {
    let floor = room_floor(c, zone);
    let set: HashSet<(i32, i32)> = floor.iter().copied().collect();
    let mut dist: HashMap<(i32, i32), i32> = HashMap::new();
    let mut queue = VecDeque::new();
    for &(x, z) in &floor {
        if DIRS.iter().any(|d| !set.contains(&(x + d.0, z + d.1))) {
            dist.insert((x, z), 1);
            queue.push_back((x, z));
        }
    }
    while let Some((x, z)) = queue.pop_front() {
        let here = dist[&(x, z)];
        for d in DIRS {
            let p = (x + d.0, z + d.1);
            if set.contains(&p) && !dist.contains_key(&p) {
                dist.insert(p, here + 1);
                queue.push_back(p);
            }
        }
    }
    dist
}

/// Glass in the wall behind a cell, \`dy\` rows up.
fn glass_behind(c: &Canvas, x: i32, z: i32, n: (i32, i32), dy: i32) -> bool {
    c.editor
        .get_block_absolute(x - n.0, c.floor_y + dy, z - n.1)
        .is_some_and(|b| {
            let name = b.name();
            name.contains("glass") || name.contains("pane") || name.ends_with("_bars")
        })
}

/// No window anywhere behind the cell up to \`rows\` high.
fn solid_behind(c: &Canvas, x: i32, z: i32, n: (i32, i32), rows: i32) -> bool {
    (1..=rows.min(c.headroom())).all(|dy| !glass_behind(c, x, z, n, dy))
        && c.editor
            .get_block_absolute(x - n.0, c.floor_y + 2, z - n.1)
            .is_some()
}

fn all_free(c: &Canvas, cells: &[(i32, i32)]) -> bool {
    cells.iter().all(|&(x, z)| c.is_free(x, z))
}

fn add(p: (i32, i32), d: (i32, i32), k: i32) -> (i32, i32) {
    (p.0 + d.0 * k, p.1 + d.1 * k)
}

fn bottom_slab(slab: Block) -> BlockWithProperties {
    cached_prop_block(slab, &[("type", "bottom")])
}

/// A trapdoor standing open, its leaf on the side away from \`away\`.
fn open_trapdoor(block: Block, away: (i32, i32)) -> BlockWithProperties {
    cached_prop_block(
        block,
        &[
            ("facing", facing(away)),
            ("half", "bottom"),
            ("open", "true"),
        ],
    )
}

fn candle() -> BlockWithProperties {
    cached_prop_block(CANDLE, &[("candles", "1"), ("lit", "true")])
}

/// A pane joined only along \`t\`, so neighbours read as one sheet.
fn pane_along(block: Block, t: (i32, i32), back: bool, front: bool) -> BlockWithProperties {
    let (e, w, s, n) = if t.0 != 0 {
        (front, back, false, false)
    } else {
        (false, false, front, back)
    };
    let b = |v: bool| if v { "true" } else { "false" };
    cached_prop_block(
        block,
        &[
            ("east", b(e)),
            ("west", b(w)),
            ("south", b(s)),
            ("north", b(n)),
            ("waterlogged", "false"),
        ],
    )
}

/// A door leaf standing closed against the wall at \`n\`'s back: a wardrobe front.
fn wardrobe_leaf(n: (i32, i32), upper: bool, hinge: &str) -> BlockWithProperties {
    let (block, half) = if upper {
        (SPRUCE_DOOR_UPPER, "upper")
    } else {
        (SPRUCE_DOOR_LOWER, "lower")
    };
    cached_prop_block(
        block,
        &[
            ("facing", facing(n)),
            ("half", half),
            ("hinge", hinge),
            ("open", "false"),
        ],
    )
}

/// A bush in a free corner, at most \`count\` of them.
fn corner_plants(c: &mut Canvas, zone: u16, seed: u64, count: usize) {
    let mut placed = 0;
    let mut spots = corners(c, zone);
    spots.sort_by_key(|&(x, z)| mix(x, z, seed));
    for (x, z) in spots {
        if placed >= count {
            break;
        }
        if c.is_free(x, z)
            && c.put(
                x,
                1,
                z,
                pick(&[AZALEA, FLOWERING_AZALEA], mix(x, z, seed ^ 7)),
            )
        {
            placed += 1;
        }
    }
}

/// A tap over a basin: a hook on the wall behind, turned into the room.
fn faucet(c: &mut Canvas, x: i32, z: i32, n: (i32, i32)) {
    if c.editor
        .get_block_absolute(x - n.0, c.floor_y + 2, z - n.1)
        .is_none()
    {
        return;
    }
    c.put_with(
        x,
        2,
        z,
        cached_prop_block(
            TRIPWIRE_HOOK,
            &[
                ("facing", facing(n)),
                ("attached", "false"),
                ("powered", "false"),
            ],
        ),
    );
}

/// A lamp hung over the middle of the room.
fn ceiling_lamp(c: &mut Canvas, zone: u16) {
    let floor = room_floor(c, zone);
    if floor.is_empty() {
        return;
    }
    // Summed wide, as far from the origin the coordinates add up past an i32.
    let n = floor.len() as i64;
    let (sx, sz) = floor
        .iter()
        .fold((0i64, 0i64), |a, p| (a.0 + p.0 as i64, a.1 + p.1 as i64));
    let (mx, mz) = (sx * 2 / n, sz * 2 / n);
    let mut spots = floor;
    spots.sort_by_key(|&(x, z)| {
        let (dx, dz) = (2 * x as i64 - mx, 2 * z as i64 - mz);
        (dx * dx + dz * dz, x, z)
    });
    for (x, z) in spots.into_iter().take(4) {
        if c.hang(x, z, hanging_lantern()) {
            return;
        }
    }
}

/// A floor lamp on a free wall cell: a post with a lantern on top.
fn floor_lamp(c: &mut Canvas, x: i32, z: i32, s: &Style) -> bool {
    if !c.is_free(x, z) || c.headroom() < 2 {
        return false;
    }
    c.put(x, 1, z, s.wood.fence);
    c.put(x, 2, z, LANTERN);
    true
}

/// Living room: sofa facing a television over a rug, shelves, plants, and a kitchen
/// corner, a dining table or a bed when the dwelling has no room for them.
fn living(c: &mut Canvas, zone: u16, s: &Style, ctx: &FloorCtx, kitchenette: bool, sleeper: bool) {
    c.focus(zone);
    let area = room_floor(c, zone).len();
    if kitchenette {
        counter(c, zone, s, 5);
    }
    let sat = sofa_corner(c, zone, s);
    if sleeper {
        bed_on_wall(c, zone, s, false);
    }
    if kitchenette || ctx.floor == 0 || area >= 60 {
        dining_table(c, zone, s);
    }
    // A big room takes more shelves and greenery.
    shelves(c, zone, s, (1 + area / 35).min(4));
    corner_plants(c, zone, s.seed, (2 + area / 45).min(5));
    // A reading lamp in a free corner.
    for (x, z) in corners(c, zone) {
        if floor_lamp(c, x, z, s) {
            break;
        }
    }
    if !sat {
        // Too small for a sofa group: an armchair.
        for run in runs(c, zone) {
            let (x, z) = run.cells[run.cells.len() / 2];
            if c.is_free(x, z) && c.put_with(x, 1, z, seat(s.sofa, run.n)) {
                break;
            }
        }
    }
    // Upstairs the floor stays the building's own, so a carpet covers the middle.
    if !ctx.ground {
        let depth = depth_map(c, zone);
        for (&(x, z), &d) in &depth {
            if d >= 2 {
                c.cover(x, z, s.rug);
            }
        }
    }
}

/// A sofa against the wall with the most room before it, a low table and a rug, and a
/// television on the wall it faces.
fn sofa_corner(c: &mut Canvas, zone: u16, s: &Style) -> bool {
    let mut best: Option<Spot> = None;
    for run in runs(c, zone) {
        if run.cells.len() < 2 {
            continue;
        }
        let len = run.cells.len().min(3);
        let start = (run.cells.len() - len) / 2;
        let cells: Vec<(i32, i32)> = run.cells[start..start + len].to_vec();
        if !all_free(c, &cells) {
            continue;
        }
        let mid = cells[len / 2];
        let room = reach(c, zone, mid, run.n);
        if room < 2 {
            continue;
        }
        // A television needs the facing wall near and solid.
        let far = add(mid, run.n, room);
        let tv = (3..=7).contains(&room)
            && c.is_free(far.0, far.1)
            && solid_behind(c, far.0, far.1, (-run.n.0, -run.n.1), 2);
        let score = len as i32 * 10 + room.min(6) * 2 + if tv { 25 } else { 0 };
        let key = (score, -(mid.0 * 7 + mid.1 * 13));
        if best.as_ref().is_none_or(|(b, cells_b, _)| {
            key > (
                *b,
                -(cells_b[cells_b.len() / 2].0 * 7 + cells_b[cells_b.len() / 2].1 * 13),
            )
        }) {
            best = Some((score, cells, run.n));
        }
    }
    let Some((_, cells, n)) = best else {
        return false;
    };
    let t = (n.1.abs(), n.0.abs());
    for &(x, z) in &cells {
        c.put_with(x, 1, z, seat(s.sofa, n));
    }
    // Arms at both ends, where the floor goes on along the wall.
    let first = cells[0];
    let last = cells[cells.len() - 1];
    for (end, away) in [(add(first, t, -1), (-t.0, -t.1)), (add(last, t, 1), t)] {
        if c.zone_of(end.0, end.1) == zone && c.floor_cell(end.0, end.1) && c.is_free(end.0, end.1)
        {
            c.put_with(end.0, 1, end.1, open_trapdoor(s.arm, away));
        }
    }
    let mid = cells[cells.len() / 2];
    let room = reach(c, zone, mid, n);
    // Television on the far wall, if it is close and solid.
    let mut tv_cells = Vec::new();
    if (3..=8).contains(&room) {
        let far = add(mid, n, room);
        let back = (-n.0, -n.1);
        let beside = add(far, t, if cells.len() >= 2 { -1 } else { 1 });
        let mut screen = vec![far];
        if c.zone_of(beside.0, beside.1) == zone
            && c.floor_cell(beside.0, beside.1)
            && reach(c, zone, beside, n) == 0
            && c.is_free(beside.0, beside.1)
            && solid_behind(c, beside.0, beside.1, back, 2)
        {
            screen.push(beside);
        }
        if c.is_free(far.0, far.1) && solid_behind(c, far.0, far.1, back, 2) {
            screen.sort_by_key(|&(x, z)| x * t.0 + z * t.1);
            for (i, &(x, z)) in screen.iter().enumerate() {
                c.put_with(x, 1, z, top_slab(s.wood.slab));
                if c.headroom() >= 2 {
                    let lone = screen.len() == 1;
                    c.put_with(
                        x,
                        2,
                        z,
                        pane_along(BLACK_STAINED_GLASS_PANE, t, lone || i > 0, lone || i == 0),
                    );
                }
                tv_cells.push((x, z));
            }
        }
    }
    // A low table before the sofa, a rug round it.
    let table = if room >= 4 {
        Some(add(mid, n, 2))
    } else if room == 3 && tv_cells.is_empty() {
        Some(add(mid, n, 1))
    } else {
        None
    };
    let rug_rows = room.min(4) - 1;
    for &cell in &cells {
        for k in 1..=rug_rows.max(1) {
            let p = add(cell, n, k);
            if Some(p) == table || tv_cells.contains(&p) {
                continue;
            }
            if c.zone_of(p.0, p.1) == zone && c.floor_cell(p.0, p.1) {
                c.cover(p.0, p.1, s.rug);
            }
        }
    }
    // A low table, left bare: anything on a lower slab floats half a block above it.
    if let Some((x, z)) = table {
        c.put_with(x, 1, z, bottom_slab(s.wood.slab));
    }
    true
}

/// Shelves of books, two high where the wall has no window, on up to \`count\` walls.
fn shelves(c: &mut Canvas, zone: u16, s: &Style, count: usize) {
    let mut placed = 0;
    let mut runs = runs(c, zone);
    runs.sort_by_key(|r| {
        (
            std::cmp::Reverse(r.cells.len()),
            mix(r.cells[0].0, r.cells[0].1, s.seed),
        )
    });
    for run in runs {
        if placed >= count {
            break;
        }
        let len = run.cells.len();
        if len < 2 {
            continue;
        }
        let start = (len - 2) / 2;
        let cells = &run.cells[start..start + 2];
        if !all_free(c, cells) || !cells.iter().all(|&(x, z)| solid_behind(c, x, z, run.n, 2)) {
            continue;
        }
        // Keep the way past the shelves open.
        if cells.iter().any(|&p| reach(c, zone, p, run.n) < 2) {
            continue;
        }
        for &(x, z) in cells {
            let h = mix(x, z, s.seed);
            c.put_with(x, 1, z, book_shelf(run.n, h));
            if c.headroom() >= 3 {
                c.put_with(x, 2, z, book_shelf(run.n, h >> 8));
            }
        }
        placed += 1;
    }
}

/// A table for two to four in the open middle of the room.
fn dining_table(c: &mut Canvas, zone: u16, s: &Style) -> bool {
    let depth = depth_map(c, zone);
    let Some(f) = c.frame(zone) else {
        return false;
    };
    let mut spots: Vec<(i32, i32)> = depth
        .iter()
        .filter(|&(_, &d)| d >= 3)
        .map(|(&p, _)| p)
        .collect();
    spots.sort_by_key(|&(x, z)| (std::cmp::Reverse(depth[&(x, z)].min(4)), mix(x, z, s.seed)));
    for (x, z) in spots {
        let (u, v) = f.local(x, z);
        let (x2, z2) = f.world(u, v + 1);
        let long = depth.get(&(x2, z2)).copied().unwrap_or(0) >= 3 && c.is_free(x2, z2);
        if long {
            if table_set(c, &f, u, v, s.wood, &[(-1, 0), (1, 0)]) {
                table_set(c, &f, u, v + 1, s.wood, &[(-1, 0), (1, 0)]);
                return true;
            }
        } else if table_set(c, &f, u, v, s.wood, &[(-1, 0), (1, 0), (0, -1)]) {
            return true;
        }
    }
    // No room in the middle: a table for two against a wall, a chair at each end.
    for run in runs(c, zone) {
        let t = run.t();
        for i in 1..run.cells.len().saturating_sub(1) {
            let p = run.cells[i];
            let (a, b) = (run.cells[i - 1], run.cells[i + 1]);
            if !all_free(c, &[a, p, b]) || [a, p, b].iter().any(|&q| reach(c, zone, q, run.n) < 2) {
                continue;
            }
            if glass_behind(c, p.0, p.1, run.n, 2) && mix(p.0, p.1, s.seed).is_multiple_of(2) {
                continue;
            }
            c.put_with(p.0, 1, p.1, top_slab(s.wood.slab));
            c.put_with(a.0, 1, a.1, seat(s.wood.stairs, t));
            c.put_with(b.0, 1, b.1, seat(s.wood.stairs, (-t.0, -t.1)));
            c.put(p.0, 2, p.1, pick(&POTS, mix(p.0, p.1, s.seed ^ 3)));
            return true;
        }
    }
    false
}

/// A kitchen run: fridge, worktops, sink under a window where there is one, a stove
/// with its hood, cupboards above where the wall is solid.
fn counter(c: &mut Canvas, zone: u16, s: &Style, max_len: usize) -> bool {
    let mut best: Option<(i32, Run)> = None;
    for run in runs(c, zone) {
        if run.cells.len() < 2 || !all_free(c, &run.cells[..run.cells.len().min(max_len)]) {
            continue;
        }
        let len = run.cells.len().min(max_len) as i32;
        let window = run
            .cells
            .iter()
            .take(max_len)
            .any(|&(x, z)| glass_behind(c, x, z, run.n, 2));
        let room = reach(c, zone, run.cells[0], run.n);
        if room < 2 {
            continue;
        }
        let score = len * 10 + if window { 3 } else { 0 }
            - mix(run.cells[0].0, run.cells[0].1, s.seed) as i32 % 3;
        if best.as_ref().is_none_or(|(b, _)| score > *b) {
            best = Some((score, run));
        }
    }
    let Some((_, run)) = best else {
        return false;
    };
    let cells: Vec<(i32, i32)> = run.cells.iter().copied().take(max_len).collect();
    let n = run.n;
    let len = cells.len();
    let tall = c.headroom() >= 3;
    let fridge = (len >= 3 && solid_behind(c, cells[0].0, cells[0].1, n, 2)).then_some(0);
    let sink = (0..len)
        .filter(|&i| Some(i) != fridge)
        .find(|&i| glass_behind(c, cells[i].0, cells[i].1, n, 2))
        .unwrap_or(if fridge.is_some() {
            len.div_ceil(2)
        } else {
            len / 2
        });
    let stove = [
        sink + 2,
        sink.wrapping_sub(2),
        sink + 1,
        sink.wrapping_sub(1),
    ]
    .into_iter()
    .find(|&i| i < len && Some(i) != fridge && i != sink);
    for (i, &(x, z)) in cells.iter().enumerate() {
        let solid = solid_behind(c, x, z, n, 3);
        if Some(i) == fridge {
            c.put(x, 1, z, IRON_BLOCK);
            c.put(x, 2, z, IRON_BLOCK);
            continue;
        }
        if i == sink {
            c.put(x, 1, z, WATER_CAULDRON);
            if !glass_behind(c, x, z, n, 2) {
                faucet(c, x, z, n);
            }
        } else if Some(i) == stove {
            c.put_with(x, 1, z, facing_block(SMOKER, n));
            if tall && solid {
                c.put(x, 3, z, HOPPER);
            }
            continue;
        } else {
            c.put(x, 1, z, s.counter);
            let h = mix(x, z, s.seed ^ 0xC1);
            if h.is_multiple_of(4) {
                c.put(
                    x,
                    2,
                    z,
                    pick(&[FLOWER_POT, POTTED_RED_TULIP, CAKE, BREWING_STAND], h >> 8),
                );
            }
        }
        if tall && solid {
            c.put_with(x, 3, z, facing_block(BARREL, n));
        }
    }
    true
}

fn kitchen(c: &mut Canvas, zone: u16, s: &Style, ctx: &FloorCtx) {
    if ctx.ground {
        for (x, z) in room_floor(c, zone) {
            let tile = if (x + z).rem_euclid(2) == 0 {
                WHITE_CONCRETE
            } else {
                LIGHT_GRAY_CONCRETE
            };
            c.floor(x, z, tile);
        }
    }
    counter(c, zone, s, 6);
    if !dining_table(c, zone, s) {
        // A pantry in place of the table.
        for run in runs(c, zone) {
            let (x, z) = run.cells[run.cells.len() / 2];
            if c.is_free(x, z) && reach(c, zone, (x, z), run.n) >= 2 {
                chest(c, x, z, LootTheme::Food, ctx.salt);
                break;
            }
        }
    }
}

/// Tub along a wall, a toilet and a basin with its tap.
fn bathroom(c: &mut Canvas, zone: u16, s: &Style, ctx: &FloorCtx) {
    if ctx.ground {
        for (x, z) in room_floor(c, zone) {
            let tile = if (x + z).rem_euclid(2) == 0 {
                SMOOTH_QUARTZ
            } else {
                WHITE_CONCRETE
            };
            c.floor(x, z, tile);
        }
    }
    let mut runs = runs(c, zone);
    runs.sort_by_key(|r| {
        (
            std::cmp::Reverse(r.cells.len()),
            mix(r.cells[0].0, r.cells[0].1, s.seed),
        )
    });
    // Tub in the longest wall's corner.
    let mut tub = false;
    for run in &runs {
        if run.cells.len() < 2 {
            continue;
        }
        let cells = &run.cells[..2];
        if all_free(c, cells) && reach(c, zone, cells[0], run.n) >= 1 {
            for &(x, z) in cells {
                c.put(x, 1, z, WATER_CAULDRON);
            }
            tub = true;
            break;
        }
    }
    let mut toilet = false;
    let mut basin = false;
    for run in &runs {
        for &(x, z) in run.cells.iter().rev() {
            if !c.is_free(x, z) || reach(c, zone, (x, z), run.n) < 1 {
                continue;
            }
            if !toilet {
                toilet = c.put_with(x, 1, z, seat(QUARTZ_STAIRS, run.n));
            } else if !basin {
                basin = c.put_with(x, 1, z, top_slab(SMOOTH_QUARTZ_SLAB));
                if basin && !glass_behind(c, x, z, run.n, 2) {
                    faucet(c, x, z, run.n);
                }
            }
        }
        if toilet && basin {
            break;
        }
    }
    if !tub {
        // A shower in place of the tub.
        for (x, z) in corners(c, zone) {
            if c.put(x, 1, z, CAULDRON) {
                break;
            }
        }
    }
}

/// Bed with its head to the wall facing the door, bedside tables, a wardrobe, a desk
/// under a window and carpet over the rest.
fn bedroom(c: &mut Canvas, zone: u16, s: &Style, ctx: &FloorCtx, double: bool, carpet: Block) {
    bed_on_wall(c, zone, s, double);
    wardrobe(c, zone, s);
    desk(c, zone, s);
    if !double {
        for run in runs(c, zone) {
            let (x, z) = run.cells[0];
            if c.is_free(x, z)
                && reach(c, zone, (x, z), run.n) >= 2
                && mix(x, z, s.seed).is_multiple_of(2)
            {
                chest(c, x, z, LootTheme::Mixed, ctx.salt);
                break;
            }
        }
    }
    for (x, z) in room_floor(c, zone) {
        if c.cell(x, z) == Cell::Free || c.cell(x, z) == Cell::Keep {
            c.cover(x, z, carpet);
        }
    }
}

/// A bed, double or single, with its head against the wall farthest from the door.
fn bed_on_wall(c: &mut Canvas, zone: u16, s: &Style, double: bool) -> bool {
    let door = c.entry(zone).map(|e| e.cell);
    let width = if double { 2 } else { 1 };
    let mut options: Vec<Spot> = Vec::new();
    for run in runs(c, zone) {
        let len = run.cells.len();
        if len < width {
            continue;
        }
        let t = run.t();
        for start in 0..=len - width {
            let heads: Vec<(i32, i32)> = run.cells[start..start + width].to_vec();
            let feet: Vec<(i32, i32)> = heads.iter().map(|&p| add(p, run.n, 1)).collect();
            if !all_free(c, &heads) || !all_free(c, &feet) {
                continue;
            }
            if heads.iter().any(|&p| reach(c, zone, p, run.n) < 2) {
                continue;
            }
            // Centred on the wall, far from the door, room for bedside tables.
            let centre = (start as i32 * 2 + width as i32 - len as i32).abs();
            let far = door.map_or(0, |d| (heads[0].0 - d.0).abs() + (heads[0].1 - d.1).abs());
            let sides = [add(heads[0], t, -1), add(heads[width - 1], t, 1)]
                .iter()
                .filter(|&&p| c.zone_of(p.0, p.1) == zone && c.floor_cell(p.0, p.1))
                .count() as i32;
            let score = far * 4 - centre * 3 + sides * 5 + len.min(6) as i32;
            options.push((score, heads, run.n));
        }
    }
    options.sort_by_key(|(score, heads, _)| (std::cmp::Reverse(*score), heads[0]));
    let Some((_, heads, n)) = options.into_iter().next() else {
        return false;
    };
    let toward_head = (-n.0, -n.1);
    for &h in &heads {
        bed(c, add(h, n, 1), toward_head, s.bed);
    }
    let t = (n.1.abs(), n.0.abs());
    for (i, side) in [add(heads[0], t, -1), add(heads[heads.len() - 1], t, 1)]
        .into_iter()
        .enumerate()
    {
        if c.zone_of(side.0, side.1) != zone || !c.floor_cell(side.0, side.1) {
            continue;
        }
        if c.put_with(side.0, 1, side.1, top_slab(s.wood.slab)) {
            let lamp = if i == 0 {
                BlockWithProperties::simple(LANTERN)
            } else {
                candle()
            };
            c.put_with(side.0, 2, side.1, lamp);
        }
    }
    true
}

/// A built-in wardrobe: two door leaves closed against a solid wall.
fn wardrobe(c: &mut Canvas, zone: u16, s: &Style) -> bool {
    if c.headroom() < 3 {
        return false;
    }
    let mut runs = runs(c, zone);
    runs.sort_by_key(|r| {
        (
            std::cmp::Reverse(r.cells.len()),
            mix(r.cells[0].0, r.cells[0].1, s.seed ^ 0xA7),
        )
    });
    for run in runs {
        let len = run.cells.len();
        if len < 2 {
            continue;
        }
        for start in 0..=len - 2 {
            let cells = &run.cells[start..start + 2];
            if !all_free(c, cells)
                || !cells.iter().all(|&(x, z)| solid_behind(c, x, z, run.n, 2))
                || cells.iter().any(|&p| reach(c, zone, p, run.n) < 2)
            {
                continue;
            }
            // Hinges at the outer edges, so the pair opens from the middle.
            let t = run.t();
            let left_first =
                (t.0 == 1 && run.n == (0, -1)) || (t.0 == 1 && run.n == (0, 1)) || t.1 == 1;
            let hinges = if left_first {
                ["right", "left"]
            } else {
                ["left", "right"]
            };
            for (i, &(x, z)) in cells.iter().enumerate() {
                c.put_with(x, 1, z, wardrobe_leaf(run.n, false, hinges[i]));
                c.put_with(x, 2, z, wardrobe_leaf(run.n, true, hinges[i]));
            }
            return true;
        }
    }
    false
}

/// A desk with a chair and a candle, under a window where there is one.
fn desk(c: &mut Canvas, zone: u16, s: &Style) -> bool {
    let mut cells: Vec<((i32, i32), (i32, i32))> = Vec::new();
    for run in runs(c, zone) {
        for &p in &run.cells {
            cells.push((p, run.n));
        }
    }
    cells.sort_by_key(|&((x, z), n)| (!glass_behind(c, x, z, n, 2), mix(x, z, s.seed ^ 0xDE)));
    for ((x, z), n) in cells {
        let chair = add((x, z), n, 1);
        if !c.is_free(x, z) || !c.is_free(chair.0, chair.1) || reach(c, zone, (x, z), n) < 3 {
            continue;
        }
        c.put_with(x, 1, z, top_slab(s.wood.slab));
        c.put_with(chair.0, 1, chair.1, seat(s.wood.stairs, (-n.0, -n.1)));
        c.put_with(x, 2, z, candle());
        return true;
    }
    false
}

/// A long table with chairs down both sides and a lamp over it, a sideboard by the wall.
fn dining(c: &mut Canvas, zone: u16, s: &Style) {
    let Some(f) = c.long_frame(zone) else {
        return;
    };
    let Some((u0, u1, v0, v1)) = extent(c, zone, &f) else {
        return;
    };
    let mid = (u0 + u1) / 2;
    let mut set = Vec::new();
    for v in v0 + 1..v1 {
        if table_set(c, &f, mid, v, s.wood, &[(-1, 0), (1, 0)]) {
            set.push(f.world(mid, v));
        }
    }
    if let Some(&(x, z)) = set.get(set.len() / 2) {
        c.hang(x, z, hanging_lantern());
    }
    for run in runs(c, zone) {
        let cells: Vec<(i32, i32)> = run
            .cells
            .iter()
            .copied()
            .filter(|&(x, z)| c.is_free(x, z))
            .take(2)
            .collect();
        if cells.len() == 2 && cells.iter().all(|&p| reach(c, zone, p, run.n) >= 2) {
            for &(x, z) in &cells {
                c.put_with(x, 1, z, top_slab(s.wood.slab));
            }
            c.put(cells[0].0, 2, cells[0].1, pick(&POTS, s.seed));
            break;
        }
    }
}

/// Desk and bookshelves.
fn study(c: &mut Canvas, zone: u16, s: &Style) {
    desk(c, zone, s);
    shelves(c, zone, s, 2);
    corner_plants(c, zone, s.seed, 1);
}

/// Landing upstairs: a runner over its floor and a plant.
fn hall(c: &mut Canvas, zone: u16, s: &Style) {
    corner_plants(c, zone, s.seed, 1);
    for (x, z) in room_floor(c, zone) {
        c.cover(x, z, s.runner);
    }
}
