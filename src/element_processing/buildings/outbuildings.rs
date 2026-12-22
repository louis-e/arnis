//! Barns, sheds, garages and the gates of halls: timber over a stone base, posts at the
//! corners, and a door the width of what goes through it.

use super::*;

/// How the walls of a barn or shed are put together.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct TimberKit {
    /// Logs at the corners, or the wall's own masonry.
    pub(super) post: Block,
    /// Masonry under the boards, and its rows.
    pub(super) base: Option<(Block, i32)>,
    /// First and last row of the small windows, over the floor.
    pub(super) windows: Option<(i32, i32)>,
}

const BOARDS: [Block; 3] = [SPRUCE_PLANKS, DARK_OAK_PLANKS, OAK_PLANKS];

/// Log that goes with a board wall, a shade off it.
fn post_for(wall: Block) -> Block {
    match wall {
        SPRUCE_PLANKS => DARK_OAK_LOG,
        DARK_OAK_PLANKS => SPRUCE_LOG,
        MANGROVE_PLANKS => DARK_OAK_LOG,
        _ => SPRUCE_LOG,
    }
}

/// Walls of a barn or stable: where nobody mapped them, boards over a stone base on most, red
/// boards in the north and in North America. The windows are a low band whatever the walls.
pub(super) fn barn_walls(
    wall: Block,
    mapped: bool,
    height: i32,
    materials: MaterialRegion,
    seed: u64,
) -> (Block, TimberKit) {
    let mut rng = element_rng(seed ^ 0xBA24_0000_0000_0001);
    let red_share = match materials {
        MaterialRegion::Nordic => 0.6,
        MaterialRegion::NorthAmerica | MaterialRegion::Canada => 0.45,
        _ => 0.0,
    };
    let red = rng.random_bool(red_share);
    let boarded = rng.random_bool(0.6);
    let boards = BOARDS[rng.random_range(0..BOARDS.len())];
    let stones = [COBBLESTONE, STONE_BRICKS, ANDESITE];
    let stone = stones[rng.random_range(0..stones.len())];
    let rows = if height >= 6 { 2 } else { 1 };
    let (wall, base) = match wall {
        _ if red && !mapped => (MANGROVE_PLANKS, Some(stone)),
        _ if is_timber(wall) => (wall, (!mapped).then_some(stone)),
        _ if boarded && !mapped => (boards, Some(wall)),
        _ => (wall, None),
    };
    let kit = TimberKit {
        post: if is_timber(wall) {
            post_for(wall)
        } else {
            wall
        },
        base: base.map(|b| (b, rows)),
        windows: (height >= 4).then_some((rows + 1, rows + 1 + i32::from(height >= 7))),
    };
    (wall, kit)
}

pub(super) fn shed_kit(wall: Block) -> Option<TimberKit> {
    is_timber(wall).then(|| TimberKit {
        post: post_for(wall),
        base: None,
        windows: None,
    })
}

/// Boards or roofing of a shed's roof, never lighter than its walls.
pub(super) fn shed_roof(wall: Block, seed: u64) -> Block {
    let options: &[Block] = match wall {
        OAK_LOG | OAK_PLANKS | SPRUCE_PLANKS | BIRCH_PLANKS => {
            &[SPRUCE_PLANKS, DARK_OAK_PLANKS, DEEPSLATE_TILES]
        }
        _ => &[DARK_OAK_PLANKS, DEEPSLATE_TILES],
    };
    options[element_rng(seed ^ 0x54ED_0000_0000_0002).random_range(0..options.len())]
}

/// The wall block of a timber outbuilding at row `h`.
pub(super) fn timber_block(
    h: i32,
    config: &BuildingConfig,
    col: ColumnFacade,
    kit: TimberKit,
) -> Block {
    let row = h - config.start_y_offset;
    if let Some((base, rows)) = kit.base {
        if row <= rows {
            return base;
        }
    }
    if config.party_at(h, col) {
        return config.wall_block;
    }
    if col.corner {
        return kit.post;
    }
    let glazed = config.has_windows
        && config.slot_of(col).is_window()
        && kit.windows.is_some_and(|(a, b)| (a..=b).contains(&row));
    if glazed {
        config.window_block
    } else {
        config.wall_block
    }
}

/// Doors laid out along a wall.
struct Doors {
    /// Columns of a door, fewest it may have where the wall is short, and of the wall between two.
    width: i32,
    least: i32,
    pier: i32,
    most: i32,
    /// Rows of the opening.
    rows: i32,
    leaf: Block,
    /// Jambs and lintel, where they are not the wall's own.
    frame: Option<Block>,
}

/// The walls of a building and what may not be cut through in them.
struct Site<'a> {
    config: &'a BuildingConfig,
    facade: &'a FacadePlan,
    passages: &'a CoordinateBitmap,
    /// Every wall column, so no leaf is set back into a wall.
    walls: FnvHashSet<(i32, i32)>,
}

impl<'a> Site<'a> {
    fn new(
        config: &'a BuildingConfig,
        facade: &'a FacadePlan,
        passages: &'a CoordinateBitmap,
        columns: &[WallColumn],
    ) -> Self {
        Self {
            config,
            facade,
            passages,
            walls: columns.iter().map(|c| (c.x, c.z)).collect(),
        }
    }

    fn free(&self, wc: &WallColumn) -> bool {
        !self.facade.is_party(wc.x, wc.z)
            && !self.passages.contains(wc.x, wc.z)
            && !self.config.is_flat_column(wc.x, wc.z)
    }
}

/// Straight runs of the walls that stand mostly free, each column once.
fn free_runs(columns: &[WallColumn], site: &Site) -> Vec<Vec<WallColumn>> {
    let mut runs: Vec<Vec<WallColumn>> = Vec::new();
    let mut by_run: FnvHashMap<usize, usize> = FnvHashMap::default();
    for wc in columns.iter().filter(|wc| wc.normal != (0, 0)) {
        let at = *by_run.entry(wc.run).or_insert_with(|| {
            runs.push(Vec::new());
            runs.len() - 1
        });
        runs[at].push(*wc);
    }
    for run in &mut runs {
        run.sort_by_key(|wc| wc.pos);
        run.dedup_by_key(|wc| wc.pos);
    }
    runs.retain(|run| 2 * run.iter().filter(|wc| site.free(wc)).count() > run.len());
    runs
}

/// Blocks to the road or drive a run looks onto.
fn way_dist(facade: &FacadePlan, run: &[WallColumn]) -> i32 {
    facade
        .segments
        .get(run[run.len() / 2].seg)
        .and_then(|s| s.as_ref())
        .and_then(|s| s.road_dist.or(s.way_dist))
        .unwrap_or(i32::MAX)
}

/// The parts of a run that stand in one line of blocks, as ranges of its columns.
fn straight_parts(run: &[WallColumn]) -> Vec<std::ops::Range<i32>> {
    let depth = |wc: &WallColumn| (wc.normal, wc.x * wc.normal.0 + wc.z * wc.normal.1);
    let mut parts = Vec::new();
    let mut from = 0;
    for i in 1..=run.len() {
        if i == run.len() || depth(&run[i]) != depth(&run[i - 1]) {
            parts.push(from as i32..i as i32);
            from = i;
        }
    }
    parts
}

/// Where the doors of a run start, and how wide they are. Each lies in one line of blocks: where
/// the wall steps, the steps are the piers.
fn lay_out(run: &[WallColumn], doors: &Doors) -> (i32, Vec<i32>) {
    let len = run.len() as i32;
    let jambs = i32::from(doors.frame.is_some());
    let parts = straight_parts(run);
    let row = |room: &std::ops::Range<i32>, width: i32, most: i32| -> Vec<i32> {
        let count = ((room.end - room.start + doors.pier) / (width + doors.pier)).clamp(0, most);
        let used = count * (width + doors.pier) - doors.pier;
        let first = room.start + (room.end - room.start - used) / 2;
        (0..count)
            .map(|i| first + i * (width + doors.pier))
            .collect()
    };
    if parts.len() == 1 {
        return (doors.width, row(&(1..len - 1), doors.width, doors.most));
    }
    // A part gives up a column to the pier at the step, and one at either end of the wall.
    let rooms: Vec<_> = parts
        .iter()
        .map(|p| p.start.max(1) + jambs..(p.end - 1).min(len - 1 - jambs))
        .collect();
    // A short wall has one door, whatever its steps would hold.
    let most = if doors.most <= 2 && len < 8 {
        1
    } else {
        doors.most
    };
    let fit = |width: i32| -> Vec<i32> {
        let mut order: Vec<_> = rooms.iter().filter(|r| r.end - r.start >= width).collect();
        if doors.most < i32::MAX {
            order.sort_by_key(|r| (r.start + r.end - len).abs());
        }
        let mut out: Vec<i32> = Vec::new();
        for room in order {
            out.extend(row(room, width, most - out.len() as i32));
        }
        out.sort_unstable();
        out
    };
    let (full, less) = (fit(doors.width), fit(doors.least));
    if full.len() * 5 >= less.len() * 3 {
        (doors.width, full)
    } else {
        (doors.least, less)
    }
}

/// Hangs doors in a run, set back a block where the floor lies behind them. Returns the columns
/// they and their jambs take.
fn hang(
    editor: &mut WorldEditor,
    site: &Site,
    run: &[WallColumn],
    doors: &Doors,
) -> Vec<(i32, i32)> {
    let config = site.config;
    let len = run.len() as i32;
    let abs = config.abs_terrain_offset;
    let base = config.start_y_offset;
    let mut taken: Vec<(i32, i32)> = Vec::new();
    let jambs = i32::from(doors.frame.is_some());
    let (width, starts) = lay_out(run, doors);
    let parts = straight_parts(run);
    // Windows a door from `from` on would cut through without taking them whole.
    let cut = |from: i32| {
        let taken = from - jambs..from + width + jambs;
        [taken.start, taken.end]
            .into_iter()
            .filter(|&p| {
                let glass = |p: i32| run.get(p as usize).is_some_and(|wc| wc.slot().is_window());
                p > 0 && glass(p - 1) && glass(p)
            })
            .count()
    };
    let is_door = |i: i32| {
        usize::try_from(i)
            .ok()
            .and_then(|i| run.get(i))
            .is_some_and(|wc| site.facade.is_door(wc.x, wc.z))
    };
    for from in starts {
        let span = |from: i32| {
            &run[(from - jambs).max(0) as usize..((from + width + jambs).min(len) as usize)]
        };
        let blocked = |from: i32| {
            span(from)
                .iter()
                .any(|wc| !site.free(wc) || taken.contains(&(wc.x, wc.z)))
                || (from - jambs..from + width + jambs).any(is_door)
        };
        // Someone's door stands two blocks off a gate.
        let crowded =
            |from: i32| jambs > 0 && (from - jambs - 2..from + width + jambs + 2).any(is_door);
        let in_line = |from: i32| {
            parts
                .iter()
                .any(|p| p.start <= from - jambs && from + width + jambs <= p.end)
        };
        // A framed gate shifts a little to clear the windows beside it, and further for a door.
        let from = (0..=len * jambs)
            .flat_map(|d| [(d, from - d), (d, from + d)])
            .filter(|&(_, f)| f > jambs && f + width + jambs < len && in_line(f))
            .min_by_key(|&(d, f)| (blocked(f), crowded(f), cut(f) as i32 + d / 4 * 2, d))
            .map_or(from, |(_, f)| f);
        if blocked(from) || !in_line(from) {
            continue;
        }
        let span = span(from);
        let inner = |wc: &WallColumn| (wc.x - wc.normal.0, wc.z - wc.normal.1);
        let sunk = span.iter().all(|wc| !site.walls.contains(&inner(wc)));
        for (i, wc) in (from - jambs..).zip(span) {
            let opening = (from..from + width).contains(&i);
            let inner = inner(wc);
            for row in 1..=doors.rows + jambs {
                let y = base + row + abs;
                if !opening || row > doors.rows {
                    if let Some(frame) = doors.frame {
                        editor.set_block_absolute(frame, wc.x, y, wc.z, None, Some(&[]));
                    }
                } else if sunk {
                    editor.set_block_absolute(AIR, wc.x, y, wc.z, None, Some(&[]));
                    editor.set_block_absolute(doors.leaf, inner.0, y, inner.1, None, Some(&[]));
                } else {
                    editor.set_block_absolute(doors.leaf, wc.x, y, wc.z, None, Some(&[]));
                }
            }
            taken.push((wc.x, wc.z));
        }
    }
    taken
}

/// What a garage opens with.
pub(super) struct GarageWay {
    /// Whether a wall had room for a gate.
    pub(super) gated: bool,
    /// The wall column and normal of the door people go in by.
    pub(super) door: Option<((i32, i32), (i32, i32))>,
}

/// Where people go into a garage: a plain wall of its own away from the gates, on level ground
/// where there is any, the middle of it first.
fn side_door(
    editor: &WorldEditor,
    columns: &[WallColumn],
    site: &Site,
    gates: &[(i32, i32)],
    built: &dyn Fn(i32, i32) -> bool,
) -> Option<((i32, i32), (i32, i32))> {
    let floor = site.config.start_y_offset;
    // The leaves of the gates, set back.
    let leaves: FnvHashSet<(i32, i32)> = columns
        .iter()
        .filter(|c| gates.contains(&(c.x, c.z)))
        .map(|c| (c.x - c.normal.0, c.z - c.normal.1))
        .collect();
    let mut len: FnvHashMap<usize, i32> = FnvHashMap::default();
    for wc in columns {
        *len.entry(wc.run).or_default() += 1;
    }
    columns
        .iter()
        .filter(|wc| {
            let (nx, nz) = wc.normal;
            let (out, inner) = ((wc.x + nx, wc.z + nz), (wc.x - nx, wc.z - nz));
            let len = len[&wc.run];
            (nx, nz) != (0, 0)
                && site.free(wc)
                && wc.pos > 0
                && wc.pos < len - 1
                && !site.walls.contains(&out)
                && !site.walls.contains(&inner)
                && !leaves.contains(&inner)
                && !built(out.0, out.1)
                && gates
                    .iter()
                    .all(|g| (g.0 - wc.x).abs() + (g.1 - wc.z).abs() > 1)
        })
        .min_by_key(|wc| {
            let ground = editor
                .terrain_level(wc.x + wc.normal.0, wc.z + wc.normal.1)
                .unwrap_or(floor);
            let drop = (floor - ground).abs();
            let from_middle = (2 * wc.pos + 1 - len[&wc.run]).abs();
            (drop.max(1), wc.stepped, from_middle, wc.run, wc.pos)
        })
        .map(|wc| ((wc.x, wc.z), wc.normal))
}

/// Garage doors: one for a single garage, two on a wide one, and one per bay along the front of
/// a row, with a side door, or a wicket in the first gate where no wall has room for one.
pub(super) fn garage_doors(
    editor: &mut WorldEditor,
    element: &ProcessedWay,
    config: &BuildingConfig,
    facade: &FacadePlan,
    passages: &CoordinateBitmap,
    scale: f64,
    built: &dyn Fn(i32, i32) -> bool,
) -> GarageWay {
    const LEAVES: [Block; 8] = [
        PALE_OAK_PLANKS,
        PALE_OAK_PLANKS,
        WHITE_CONCRETE,
        LIGHT_GRAY_CONCRETE,
        SPRUCE_PLANKS,
        DARK_OAK_PLANKS,
        GRAY_CONCRETE,
        GREEN_STAINED_HARDENED_CLAY,
    ];
    let columns = facade_columns(&element.nodes, config);
    let site = Site::new(config, facade, passages, &columns);
    let runs = free_runs(&columns, &site);
    let longest = runs.iter().map(Vec::len).max().unwrap_or(0);
    let row =
        BuildingCategory::building_type(element) == "garages" || longest as f64 >= 14.0 * scale;
    let mut rng = element_rng(config.style_seed ^ 0x6A2A_6E00_D002_0001);
    let leaves: Vec<Block> = LEAVES
        .into_iter()
        .filter(|&b| b != config.wall_block)
        .collect();
    let wide = multiply_scale(3, scale).max(3);
    let doors = Doors {
        width: wide,
        least: 2,
        pier: multiply_scale(1, scale).max(1),
        most: if row { i32::MAX } else { 2 },
        rows: config.building_height.clamp(2, wide),
        leaf: leaves[rng.random_range(0..leaves.len())],
        frame: None,
    };
    let least = if row {
        (longest * 3).div_ceil(4).max(4)
    } else {
        4
    };
    let mut fronts: Vec<&Vec<WallColumn>> = runs.iter().filter(|r| r.len() >= least).collect();
    fronts.sort_by_key(|r| (way_dist(facade, r), r.len(), r[0].run));
    let gates = fronts
        .into_iter()
        .map(|front| {
            let doors = Doors {
                width: wide.min(front.len() as i32 - 2),
                ..doors
            };
            hang(editor, &site, front, &doors)
        })
        .find(|gates| !gates.is_empty())
        .unwrap_or_default();
    let gated = !gates.is_empty();
    let door = side_door(editor, &columns, &site, &gates, built);
    if door.is_none() && gated {
        // A wicket: the second column of the first gate, its leaf brought out to the wall line.
        let at = gates[usize::from(gates.len() > 1)];
        if let Some(wc) = columns
            .iter()
            .find(|c| (c.x, c.z) == at && c.normal != (0, 0))
        {
            let y = config.start_y_offset + config.abs_terrain_offset;
            let inner = (wc.x - wc.normal.0, wc.z - wc.normal.1);
            if !site.walls.contains(&inner) {
                for row in 1..=doors.rows {
                    editor.set_block_absolute(AIR, inner.0, y + row, inner.1, None, Some(&[]));
                    editor.set_block_absolute(doors.leaf, wc.x, y + row, wc.z, None, Some(&[]));
                }
            }
            return GarageWay {
                gated,
                door: Some((at, wc.normal)),
            };
        }
    }
    GarageWay { gated, door }
}

/// Loading gates of a hall and the big doors of a barn, framed, on a long free wall. Returns the
/// columns they take.
pub(super) fn loading_doors(
    editor: &mut WorldEditor,
    element: &ProcessedWay,
    config: &BuildingConfig,
    passages: &CoordinateBitmap,
    facade: &FacadePlan,
) -> Vec<(i32, i32)> {
    let barn = config.category == BuildingCategory::Farm;
    let hall = matches!(
        config.category,
        BuildingCategory::Industrial | BuildingCategory::Warehouse
    );
    let rows = (config.building_height - if barn { 1 } else { 2 }).min(if barn { 4 } else { 5 });
    if !(hall || barn)
        || !config.is_ground_level
        || config.condition != BuildingCondition::Normal
        || element.tags.contains_key("building:part")
        || rows < 3
    {
        return Vec::new();
    }
    let columns = facade_columns(&element.nodes, config);
    let site = Site::new(config, facade, passages, &columns);
    let runs = free_runs(&columns, &site);
    let longest = runs.iter().map(Vec::len).max().unwrap_or(0);
    // A barn opens on whichever long side the drive runs along.
    let Some(run) = runs
        .into_iter()
        .filter(|r| r.len() >= if barn { 7.max(longest * 3 / 4) } else { 12 })
        .max_by_key(|r| {
            let near = if barn { way_dist(facade, r) } else { 0 };
            (
                std::cmp::Reverse(near),
                r.len(),
                std::cmp::Reverse(r[0].run),
            )
        })
    else {
        return Vec::new();
    };
    let mut rng = element_rng(config.style_seed ^ 0x10AD_D00E_0000_0001);
    let leaves: &[Block] = if barn {
        &BOARDS
    } else {
        &[
            LIGHT_GRAY_CONCRETE,
            GRAY_CONCRETE,
            WHITE_CONCRETE,
            CYAN_TERRACOTTA,
        ]
    };
    let leaves: Vec<Block> = leaves
        .iter()
        .copied()
        .filter(|&b| b != config.wall_block)
        .collect();
    let leaf = leaves[rng.random_range(0..leaves.len())];
    let frame = match (config.timber, config.top_band) {
        (Some(kit), _) if is_timber(kit.post) => kit.post,
        _ if barn => post_for(leaf),
        (_, Some((band, _))) => band,
        _ if config.trim_block != config.wall_block => config.trim_block,
        _ => POLISHED_ANDESITE,
    };
    let len = run.len() as i32;
    let width = if len >= 20 { 4 } else { 3 };
    let count = ((len - 4) / (width + 8)).clamp(1, 3);
    let doors = Doors {
        width,
        least: if barn { 2 } else { 3 },
        pier: (len - count * width) / (count + 1),
        most: count,
        rows,
        leaf,
        frame: Some(frame),
    };
    hang(editor, &site, &run, &doors)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn barns_are_boarded_over_a_stone_base() {
        let mut red = 0;
        let mut boarded = 0;
        for seed in 0..200u64 {
            let barn = |mapped, materials| barn_walls(COBBLESTONE, mapped, 7, materials, seed);
            let (wall, kit) = barn(false, MaterialRegion::NorthAmerica);
            red += i32::from(wall == MANGROVE_PLANKS);
            if let Some((base, _)) = kit.base {
                boarded += 1;
                assert!(is_timber(wall) && !is_timber(base));
            } else {
                assert_eq!((wall, kit.post), (COBBLESTONE, COBBLESTONE));
            }
            assert_ne!(barn(false, MaterialRegion::Central).0, MANGROVE_PLANKS);
            // A mapped wall stays.
            assert_eq!(barn(true, MaterialRegion::Nordic).0, COBBLESTONE);
        }
        assert!((60..120).contains(&red), "{red}");
        assert!((120..190).contains(&boarded), "{boarded}");
    }

    // On a wall off the grid every door lies in one line of blocks, between the steps.
    #[test]
    fn doors_lie_between_the_steps_of_a_turned_wall() {
        let run = |step: i32, len: i32| -> Vec<WallColumn> {
            (0..len)
                .map(|i| WallColumn {
                    x: i,
                    z: i / step,
                    seg: 0,
                    normal: (0, -1),
                    u: i,
                    run: 0,
                    pos: i,
                    upper: BayLayout::plan(len, SHOP_RHYTHM),
                    shop: BayLayout::plan(len, SHOP_RHYTHM),
                    stepped: true,
                    loggia: false,
                })
                .collect()
        };
        let doors = |most: i32| Doors {
            width: 3,
            least: 2,
            pier: 1,
            most,
            rows: 3,
            leaf: WHITE_CONCRETE,
            frame: None,
        };
        for step in 1..12 {
            let wall = run(step, 30);
            let (width, starts) = lay_out(&wall, &doors(i32::MAX));
            for &from in &starts {
                let line = from / step;
                assert!(from >= 1 && from + width < 30);
                assert_eq!(
                    (from + width - 1) / step,
                    line,
                    "step {step}: folded at {from}"
                );
            }
            for w in starts.windows(2) {
                assert!(w[1] - w[0] > width, "step {step}: no pier");
            }
            assert_eq!(starts.is_empty(), step < 3, "step {step}");
        }
        // A single garage has one door, a straight wide one two.
        assert_eq!(lay_out(&run(4, 6), &doors(2)).1.len(), 1);
        assert_eq!(lay_out(&run(99, 9), &doors(2)).1.len(), 2);
    }

    #[test]
    fn a_shed_roof_is_no_lighter_than_its_walls() {
        let light = |b: Block| b.name().contains("oak") && !b.name().contains("dark");
        for seed in 0..40 {
            assert!(!light(shed_roof(OAK_PLANKS, seed)));
            assert_ne!(shed_roof(DARK_OAK_PLANKS, seed), SPRUCE_PLANKS);
        }
    }

    #[test]
    fn a_barn_wall_has_posts_at_its_corners_and_no_glass_on_the_floor() {
        let mut config = super::super::style_tests::test_config(7, false, false);
        let (wall, kit) = (1..)
            .map(|seed| barn_walls(COBBLESTONE, false, 7, MaterialRegion::Central, seed))
            .find(|(_, kit)| kit.base.is_some())
            .unwrap();
        config.wall_block = wall;
        let col = |corner: bool| ColumnFacade {
            corner,
            slot: BaySlot::Window {
                k: 0,
                width: 2,
                bay: 0,
            },
            ..Default::default()
        };
        let (base, rows) = kit.base.unwrap();
        for h in 1..=rows {
            assert_eq!(timber_block(h, &config, col(false), kit), base);
        }
        assert_eq!(timber_block(rows + 1, &config, col(false), kit), GLASS);
        assert_eq!(timber_block(7, &config, col(false), kit), wall);
        assert_eq!(timber_block(7, &config, col(true), kit), kit.post);
    }
}
