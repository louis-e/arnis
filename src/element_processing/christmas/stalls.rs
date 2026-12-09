//! Market huts and the round mulled-wine bar, built from blocks so every format has them.

use super::draw::{campfire, crowded, floor_level, leaves, Canvas};
use super::layout::{Stall, StallKind, STALL_DEPTH};
use crate::block_definitions::*;
use crate::element_processing::structure_kit::with_props;
use crate::world_editor::WorldEditor;

/// Tallest a hut stands over its floor, the ridge.
const HUT_HEIGHT: i32 = 5;

/// What a hut is built of.
struct Wood {
    wall: Block,
    post: Block,
    roof: Block,
    ridge: Block,
    counter: Block,
}

fn wood(kind: StallKind, h: u64) -> Wood {
    let spruce = Wood {
        wall: SPRUCE_PLANKS,
        post: SPRUCE_LOG,
        roof: SPRUCE_STAIRS,
        ridge: SPRUCE_SLAB,
        counter: SPRUCE_PLANKS,
    };
    match kind {
        StallKind::MulledWine => Wood {
            wall: DARK_OAK_PLANKS,
            post: DARK_OAK_LOG,
            roof: DARK_OAK_STAIRS,
            ridge: DARK_OAK_SLAB,
            counter: DARK_OAK_PLANKS,
        },
        StallKind::Sweets => Wood {
            roof: MANGROVE_STAIRS,
            ridge: MANGROVE_SLAB,
            ..spruce
        },
        StallKind::Candles => Wood {
            wall: BIRCH_PLANKS,
            post: SPRUCE_LOG,
            counter: SPRUCE_PLANKS,
            ..spruce
        },
        StallKind::Grill if h.is_multiple_of(2) => Wood {
            roof: DARK_OAK_STAIRS,
            ridge: DARK_OAK_SLAB,
            ..spruce
        },
        _ => spruce,
    }
}

/// Builds a hut unless something already stands where it would.
pub(super) fn draw_stall(ed: &mut WorldEditor, s: &Stall, tables: bool) {
    let w = s.width;
    let cells = (0..w).flat_map(|u| (-1..STALL_DEPTH).map(move |v| s.cell(u, v)));
    let base = floor_level(
        ed,
        (0..w).flat_map(|u| (0..STALL_DEPTH).map(move |v| s.cell(u, v))),
    );
    if crowded(ed, cells, base, HUT_HEIGHT) {
        return;
    }
    let mut c = Canvas::new(ed, s.origin, s.right, s.back, base);
    let m = wood(s.kind, s.seed);
    let (last, back) = (w - 1, STALL_DEPTH - 1);

    for u in 0..w {
        for v in 0..STALL_DEPTH {
            c.footing(u, v, m.wall);
        }
    }
    // A plank floor inside, laid over the paving.
    for u in 1..last {
        for v in 1..back {
            c.force(u, v, 0, m.wall);
        }
    }
    // Corner posts, side and back walls, the gable ends.
    for (u, v) in [(0, 0), (last, 0), (0, back), (last, back)] {
        for y in 1..=2 {
            c.along(u, v, y, m.post, 0, 0);
        }
    }
    for u in [0, last] {
        for v in 1..back {
            for y in 1..=2 {
                c.put(u, v, y, m.wall);
            }
        }
        for v in 0..back {
            c.put(u, v, 3, m.wall);
        }
        c.put(u, 1, 4, m.wall);
    }
    for u in 1..last {
        c.put(u, back, 1, m.wall);
    }
    // The roof: flush at the back, a slab along the ridge, the front beam under its eave.
    for u in 0..w {
        c.put(u, 0, 3, m.wall);
        c.stairs(u, back, 3, m.roof, (0, -1));
        c.stairs(u, 0, 4, m.roof, (0, 1));
        c.stairs(u, 2, 4, m.roof, (0, -1));
        c.put(u, 1, 5, m.ridge);
    }
    // A fir garland with lights along the front edge, lanterns hanging from its ends.
    for u in 0..w {
        if u % 2 == 1 {
            c.put(u, -1, 3, GLOWSTONE);
        } else {
            c.put_p(u, -1, 3, leaves(SPRUCE_LEAVES));
        }
    }
    c.lantern(0, -1, 2, true);
    c.lantern(last, -1, 2, true);
    c.lantern(w / 2, 1, 4, true);
    // Lanterns on the ends of the ridge.
    if !s.seed.is_multiple_of(3) {
        c.lantern(0, 1, 6, false);
        c.lantern(last, 1, 6, false);
    }
    // A garland along the top of the back wall, for the huts whose back faces the square.
    for u in 1..last {
        if u % 2 == 0 {
            c.put(u, back, 2, SHROOMLIGHT);
        } else {
            c.put_p(u, back, 2, leaves(SPRUCE_LEAVES));
        }
    }
    // The counter, and the goods on it.
    for u in 1..last {
        c.put(u, 0, 1, m.counter);
    }
    goods(&mut c, s, &m);
    if tables && s.kind == StallKind::MulledWine {
        for u in [1, last - 1] {
            c.put(u, -3, 1, BARREL);
            c.candles(u, -3, 2, RED_CANDLE, 3);
        }
    }
}

/// What lies on the counter and stands inside, by trade.
fn goods(c: &mut Canvas, s: &Stall, m: &Wood) {
    let (w, last) = (s.width, s.width - 1);
    let h = s.seed;
    match s.kind {
        StallKind::MulledWine => {
            // Mugs along the counter, the pot in the middle, barrels at the back.
            for u in 1..last {
                if u == w / 2 {
                    c.put(u, 0, 2, CAULDRON);
                } else if u % 2 == 1 {
                    c.put(u, 0, 2, EMPTY_FLOWER_POT);
                }
            }
            for u in 1..last {
                c.put(u, 2, 1, BARREL);
                if u % 2 == 0 {
                    c.put(u, 2, 2, BARREL);
                }
            }
            // A red board over the counter, and lanterns all along the eave.
            for u in 1..last {
                c.ed.set_block_absolute(
                    RED_WOOL,
                    c.cell(u, 0).0,
                    c.base + 3,
                    c.cell(u, 0).1,
                    None,
                    Some(&[]),
                );
                if u % 2 == 0 {
                    c.lantern(u, -1, 2, true);
                }
            }
        }
        StallKind::Sweets => {
            const SWEETS: [Block; 4] = [CAKE, BROWN_MUSHROOM_BLOCK, CAKE, RED_WOOL];
            for u in 1..last {
                c.put(
                    u,
                    0,
                    2,
                    SWEETS[((h >> 4) as usize + u as usize) % SWEETS.len()],
                );
            }
            // Candy-cane posts at the front.
            for u in [0, last] {
                for y in 1..=2 {
                    c.ed.set_block_absolute(
                        if y == 1 { RED_WOOL } else { WHITE_WOOL },
                        c.cell(u, 0).0,
                        c.base + y,
                        c.cell(u, 0).1,
                        None,
                        Some(&[]),
                    );
                }
            }
            // Gingerbread hearts hung inside.
            for u in 1..last {
                c.wall_banner(u, 2, 2, RED_WALL_BANNER, 0, 1);
            }
        }
        StallKind::Crafts => {
            const BAUBLES: [Block; 4] = [
                RED_STAINED_GLASS,
                YELLOW_STAINED_GLASS,
                LIME_STAINED_GLASS,
                BLUE_STAINED_GLASS,
            ];
            for u in 1..last {
                if u % 2 == 1 {
                    c.lantern(u, 0, 2, false);
                } else {
                    c.put(u, 0, 2, AMETHYST_CLUSTER);
                }
            }
            for u in 1..last {
                c.put(u, 2, 1, m.wall);
                c.put(
                    u,
                    2,
                    2,
                    BAUBLES[((h >> 6) as usize + u as usize) % BAUBLES.len()],
                );
            }
        }
        StallKind::Grill => {
            // The grill: embers under a grate, smoke rising off it.
            for u in 1..last {
                if u <= 2 {
                    c.put_p(u, 0, 1, campfire(c.facing(0, -1)));
                    c.ed.set_block_absolute(
                        IRON_BARS,
                        c.cell(u, 0).0,
                        c.base + 2,
                        c.cell(u, 0).1,
                        None,
                        None,
                    );
                } else {
                    c.put(u, 0, 2, EMPTY_FLOWER_POT);
                }
            }
            let smoker = with_props(SMOKER, &[("facing", c.facing(0, -1)), ("lit", "true")]);
            for u in 1..last {
                c.put_p(u, 2, 1, smoker.clone());
            }
            // A flue through the roof.
            for y in 2..=6 {
                c.ed.set_block_absolute(
                    COBBLESTONE_WALL,
                    c.cell(last - 1, 2).0,
                    c.base + y,
                    c.cell(last - 1, 2).1,
                    None,
                    Some(&[]),
                );
            }
        }
        StallKind::Candles => {
            const WAX: [Block; 2] = [CANDLE, RED_CANDLE];
            for u in 1..last {
                let n = 1 + ((h >> (u * 3)) % 4) as u8;
                c.candles(u, 0, 2, WAX[((h >> 8) as usize + u as usize) % 2], n);
            }
            for u in 1..last {
                c.put(u, 2, 1, m.wall);
                c.candles(u, 2, 2, WAX[(u as usize + 1) % 2], 4);
            }
        }
    }
}

/// The round mulled-wine bar: a counter all round, a pointed roof, a star on top.
pub(super) fn draw_pavilion(ed: &mut WorldEditor, (cx, cz): (i32, i32), seed: u64) {
    const R: i32 = 4;
    let disc = || {
        (-R..=R).flat_map(move |dz| {
            (-R..=R)
                .filter(move |dx| dx * dx + dz * dz <= R * R + 2)
                .map(move |dx| (cx + dx, cz + dz))
        })
    };
    let base = floor_level(ed, disc());
    if crowded(ed, disc(), base, 3) {
        return;
    }
    let mut c = Canvas::new(ed, (cx, cz), (1, 0), (0, 1), base);
    let roof = if seed.is_multiple_of(2) {
        DARK_OAK_STAIRS
    } else {
        SPRUCE_STAIRS
    };
    for dz in -R..=R {
        for dx in -R..=R {
            let d2 = dx * dx + dz * dz;
            if d2 > R * R + 2 {
                continue;
            }
            c.footing(dx, dz, DARK_OAK_PLANKS);
            c.force(dx, dz, 0, SPRUCE_PLANKS);
            let ring = dx.abs().max(dz.abs());
            let d = (d2 as f64).sqrt();
            // The bar counter, with mugs and candles on it.
            if (2.4..3.5).contains(&d) {
                c.put(dx, dz, 1, DARK_OAK_PLANKS);
                if (dx + dz).rem_euclid(3) == 0 {
                    c.candles(dx, dz, 2, RED_CANDLE, 2);
                } else if (dx * 7 + dz).rem_euclid(4) == 0 {
                    c.put(dx, dz, 2, EMPTY_FLOWER_POT);
                }
            }
            // The garland hanging from the eave.
            if d >= 3.5 {
                if (dx + dz).rem_euclid(2) == 0 {
                    c.put(dx, dz, 3, SHROOMLIGHT);
                } else {
                    c.put_p(dx, dz, 3, leaves(SPRUCE_LEAVES));
                }
            }
            // A square pointed roof cut round.
            let y = 4 + (R - ring);
            if ring == 0 {
                c.put(0, 0, y, DARK_OAK_PLANKS);
            } else if dx.abs() == dz.abs() {
                c.put(dx, dz, y, DARK_OAK_PLANKS);
            } else if dx.abs() > dz.abs() {
                c.stairs(dx, dz, y, roof, (-dx.signum(), 0));
            } else {
                c.stairs(dx, dz, y, roof, (0, -dz.signum()));
            }
        }
    }
    // The posts that carry the roof, and barrels inside round the middle.
    for (dx, dz) in [(3, 0), (-3, 0), (0, 3), (0, -3)] {
        for y in 1..=3 {
            c.along(dx, dz, y, DARK_OAK_LOG, 0, 0);
        }
    }
    for y in 1..=3 {
        c.along(0, 0, y, SPRUCE_LOG, 0, 0);
    }
    for (dx, dz) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
        c.put(dx, dz, 1, BARREL);
    }
    c.lantern(1, 1, 3, true);
    c.lantern(-1, -1, 3, true);
    // A star on the tip.
    let top = 4 + R;
    c.put(0, 0, top + 1, GOLD_BLOCK);
    c.put(0, 0, top + 2, SHROOMLIGHT);
    c.put_p(0, 0, top + 3, with_props(END_ROD, &[("facing", "up")]));
}
