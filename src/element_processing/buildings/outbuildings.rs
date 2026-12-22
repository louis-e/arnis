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
    let rows = if height >= 5 { 2 } else { 1 };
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
    /// Columns of a door, and of the wall between two.
    width: i32,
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
}

impl Site<'_> {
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

/// Hangs a row of doors in the middle of a run: set back a block in a straight wall, in the wall
/// itself where it steps off the grid. Returns the columns they and their jambs take.
fn hang(
    editor: &mut WorldEditor,
    site: &Site,
    run: &[WallColumn],
    doors: &Doors,
) -> Vec<(i32, i32)> {
    let config = site.config;
    let len = run.len() as i32;
    let count = ((len - 2 + doors.pier) / (doors.width + doors.pier)).clamp(0, doors.most);
    if count == 0 {
        return Vec::new();
    }
    let used = count * (doors.width + doors.pier) - doors.pier;
    let first = (len - used) / 2;
    let sunk = run
        .iter()
        .all(|wc| !wc.stepped && wc.normal == run[0].normal);
    let abs = config.abs_terrain_offset;
    let base = config.start_y_offset;
    let mut taken: Vec<(i32, i32)> = Vec::new();
    let jambs = i32::from(doors.frame.is_some());
    // Windows a door from `from` on would cut through without taking them whole.
    let cut = |from: i32| {
        let taken = from - jambs..from + doors.width + jambs;
        [taken.start, taken.end]
            .into_iter()
            .filter(|&p| {
                let glass = |p: i32| run.get(p as usize).is_some_and(|wc| wc.slot().is_window());
                p > 0 && glass(p - 1) && glass(p)
            })
            .count()
    };
    for i in 0..count {
        let from = first + i * (doors.width + doors.pier);
        let span = |from: i32| {
            &run[(from - jambs).max(0) as usize..((from + doors.width + jambs).min(len) as usize)]
        };
        let blocked = |from: i32| {
            span(from).iter().any(|wc| {
                site.facade.is_door(wc.x, wc.z) || !site.free(wc) || taken.contains(&(wc.x, wc.z))
            })
        };
        // A framed gate shifts a little to clear the windows beside it, and further for a door.
        let from = (0..=len * jambs)
            .flat_map(|d| [(d, from - d), (d, from + d)])
            .filter(|&(_, f)| f > jambs && f + doors.width + jambs < len)
            .min_by_key(|&(d, f)| (blocked(f), cut(f) as i32 + d / 4 * 2, d))
            .map_or(from, |(_, f)| f);
        if blocked(from) {
            continue;
        }
        let span = span(from);
        for wc in span {
            let opening = (from..from + doors.width).contains(&(wc.pos - run[0].pos));
            let inner = (wc.x - wc.normal.0, wc.z - wc.normal.1);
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

/// Garage doors: one for a single garage, two on a wide one, and one per bay along the front of
/// a row. False where no free wall has room for one.
pub(super) fn garage_doors(
    editor: &mut WorldEditor,
    element: &ProcessedWay,
    config: &BuildingConfig,
    facade: &FacadePlan,
    passages: &CoordinateBitmap,
    scale: f64,
) -> bool {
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
    let site = Site {
        config,
        facade,
        passages,
    };
    let runs = free_runs(&columns, &site);
    let longest = runs.iter().map(Vec::len).max().unwrap_or(0);
    let row =
        BuildingCategory::building_type(element) == "garages" || longest as f64 >= 14.0 * scale;
    let Some(front) = runs
        .iter()
        .filter(|r| {
            r.len()
                >= if row {
                    (longest * 3).div_ceil(4).max(4)
                } else {
                    4
                }
        })
        .min_by_key(|r| (way_dist(facade, r), r.len(), r[0].run))
    else {
        return false;
    };
    let mut rng = element_rng(config.style_seed ^ 0x6A2A_6E00_D002_0001);
    let leaves: Vec<Block> = LEAVES
        .into_iter()
        .filter(|&b| b != config.wall_block)
        .collect();
    let wide = multiply_scale(3, scale).max(3);
    let doors = Doors {
        width: wide.min(front.len() as i32 - 2),
        pier: multiply_scale(1, scale).max(1),
        most: if row { i32::MAX } else { 2 },
        rows: config.building_height.clamp(2, wide),
        leaf: leaves[rng.random_range(0..leaves.len())],
        frame: None,
    };
    !hang(editor, &site, front, &doors).is_empty()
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
    let site = Site {
        config,
        facade,
        passages,
    };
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
