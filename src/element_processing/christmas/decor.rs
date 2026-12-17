//! The tree, the pyramid, the candle arch, the crib, the rink and the smaller pieces.

use super::draw::{crowded, floor_level, leaves, Canvas};
use crate::block_definitions::*;
use crate::element_processing::area_layout::mix;
use crate::element_processing::connected_blocks::place_connected;
use crate::element_processing::structure_kit::with_props;
use crate::world_editor::WorldEditor;

/// Radius of the boughs at the foot of a tree this tall.
pub(super) fn tree_radius(height: i32) -> i32 {
    ((height as f64) * 0.27).round().clamp(2.0, 9.0) as i32
}

fn disc(c: (i32, i32), r: i32) -> impl Iterator<Item = (i32, i32)> {
    (-r..=r).flat_map(move |dz| {
        (-r..=r)
            .filter(move |dx| dx * dx + dz * dz <= r * r + r)
            .map(move |dx| (c.0 + dx, c.1 + dz))
    })
}

/// A tall decorated spruce: tiered boughs, a spiral of lights, baubles, a star, gifts below.
pub(super) fn draw_tree(ed: &mut WorldEditor, at: (i32, i32), height: i32, seed: u64) {
    let r = tree_radius(height);
    // A drawing or relief keeps its front clear.
    if disc(at, r + 1).any(|(x, z)| ed.in_drawn(x, z)) {
        return;
    }
    let base = floor_level(ed, disc(at, 1));
    let mut c = Canvas::new(ed, at, (1, 0), (0, 1), base);
    let low = 2;
    for y in 1..=height {
        c.along(0, 0, y, SPRUCE_LOG, 0, 0);
    }
    let span = (height - low).max(1) as f64;
    for y in low..height {
        let t = (y - low) as f64 / span;
        // Boughs in tiers of three, each widest at its foot where it droops.
        let droop = [1.0, 0.86, 0.74][((y - low) % 3) as usize];
        let reach = (r as f64 + 0.5) * (1.0 - t) * droop + 0.75;
        let ri = reach.ceil() as i32;
        for dz in -ri..=ri {
            for dx in -ri..=ri {
                let d = ((dx * dx + dz * dz) as f64).sqrt();
                if d > reach || (dx == 0 && dz == 0) {
                    continue;
                }
                let h = mix(seed ^ mix(((dx as u64) << 32) ^ (dz as u64) ^ ((y as u64) << 48)));
                let block = if d > reach - 1.2 {
                    let turn = (dz as f64).atan2(dx as f64) / std::f64::consts::TAU + 0.5;
                    let along = (turn + y as f64 / 6.0).fract();
                    if along < 0.1 {
                        Some(GLOWSTONE)
                    } else if h % 100 < 4 {
                        Some(RED_WOOL)
                    } else if h % 100 < 6 {
                        Some(GOLD_BLOCK)
                    } else if h % 100 < 9 {
                        Some(SHROOMLIGHT)
                    } else {
                        None
                    }
                } else {
                    None
                };
                match block {
                    Some(b) => c.put(dx, dz, y, b),
                    None => c.put_p(dx, dz, y, leaves(SPRUCE_LEAVES)),
                }
            }
        }
    }
    // The tip, and a star on it with rays every way.
    c.put_p(0, 0, height, leaves(SPRUCE_LEAVES));
    let s = height + 2;
    c.put(0, 0, height + 1, GOLD_BLOCK);
    c.put(0, 0, s, GLOWSTONE);
    for (dx, dz, facing) in [
        (1, 0, "east"),
        (-1, 0, "west"),
        (0, 1, "south"),
        (0, -1, "north"),
    ] {
        c.put(dx, dz, s, GOLD_BLOCK);
        c.put_p(
            2 * dx,
            2 * dz,
            s,
            with_props(END_ROD, &[("facing", facing)]),
        );
    }
    c.put(0, 0, s + 1, GOLD_BLOCK);
    c.put_p(0, 0, s + 2, with_props(END_ROD, &[("facing", "up")]));
    // A fence round the foot, and gifts under the boughs.
    let ring = (r - 1).max(2);
    for (x, z) in disc(at, ring) {
        let (dx, dz) = (x - at.0, z - at.1);
        let d2 = dx * dx + dz * dz;
        if d2 > (ring - 1) * (ring - 1) + ring - 1 {
            let y = c.base + 1;
            place_connected(c.ed, SPRUCE_FENCE, x, y, z);
        }
    }
    const GIFTS: [(Block, Block); 4] = [
        (RED_WOOL, WHITE_CARPET),
        (BLUE_WOOL, WHITE_CARPET),
        (GREEN_WOOL, RED_CARPET),
        (WHITE_WOOL, RED_CARPET),
    ];
    for (i, (dx, dz)) in [(1, 1), (-1, 1), (1, -1), (-1, -1), (2, 0), (0, -2)]
        .into_iter()
        .enumerate()
    {
        if (dx * dx + dz * dz) >= ring * ring {
            continue;
        }
        let (box_block, ribbon) = GIFTS[(seed as usize + i) % GIFTS.len()];
        c.put(dx, dz, 1, box_block);
        c.put(dx, dz, 2, ribbon);
    }
}

/// An Erzgebirge pyramid with figures, candles and a vane; the big one has a bar under it.
pub(super) fn draw_pyramid(ed: &mut WorldEditor, at: (i32, i32), big: bool, seed: u64) {
    let (tiers, r0, rise) = if big { (5, 6, 4) } else { (3, 4, 3) };
    let base = floor_level(ed, disc(at, r0));
    if crowded(ed, disc(at, r0), base, 2) {
        return;
    }
    let mut c = Canvas::new(ed, at, (1, 0), (0, 1), base);
    let top = 1 + tiers * rise;
    for y in 1..=top + 1 {
        c.along(0, 0, y, if big { DARK_OAK_LOG } else { SPRUCE_LOG }, 0, 0);
    }
    const ROBES: [Block; 6] = [
        RED_WOOL,
        BLUE_WOOL,
        GREEN_WOOL,
        WHITE_WOOL,
        BROWN_TERRACOTTA,
        BLACK_WOOL,
    ];
    for t in 0..tiers {
        let r = (r0 - t * r0 / tiers).max(2);
        let floor = if big && t == 0 { 0 } else { t * rise };
        // The tier's disc, rimmed in red.
        for (x, z) in disc(at, r) {
            let (dx, dz) = (x - at.0, z - at.1);
            if dx == 0 && dz == 0 {
                continue;
            }
            let rim = dx * dx + dz * dz > (r - 1) * (r - 1) + r - 1;
            if floor == 0 {
                c.footing(dx, dz, SPRUCE_PLANKS);
                c.force(dx, dz, 0, if rim { DARK_OAK_PLANKS } else { SPRUCE_PLANKS });
            } else {
                c.put_p(
                    dx,
                    dz,
                    floor,
                    with_props(
                        if rim { DARK_OAK_SLAB } else { SPRUCE_SLAB },
                        &[("type", "top")],
                    ),
                );
            }
        }
        // Posts at the corners carry the tier above, a candle on each.
        let p = (r as f64 * 0.72).round() as i32;
        for (dx, dz) in [(p, p), (-p, p), (p, -p), (-p, -p)] {
            for y in floor + 1..floor + rise {
                c.put(dx, dz, y, SPRUCE_FENCE);
            }
            c.put_p(
                dx,
                dz,
                floor + rise,
                with_props(END_ROD, &[("facing", "up")]),
            );
        }
        for (dx, dz) in [(r, 0), (-r, 0), (0, r), (0, -r)] {
            c.put_p(dx, dz, floor + 1, with_props(END_ROD, &[("facing", "up")]));
        }
        // Figures round the shaft: robes and faces.
        let n = if r >= 4 { 6 } else { 4 };
        for k in 0..n {
            let a = std::f64::consts::TAU * (k as f64 + 0.5) / n as f64 + t as f64 * 0.4;
            let fr = (r as f64 - 1.5).max(1.0);
            let (dx, dz) = ((a.cos() * fr).round() as i32, (a.sin() * fr).round() as i32);
            if (dx, dz) == (0, 0) || (dx.abs() == p && dz.abs() == p) {
                continue;
            }
            let robe = ROBES[(mix(seed ^ (t * 16 + k) as u64) % ROBES.len() as u64) as usize];
            if !(big && t == 0) && rise >= 3 {
                c.put(dx, dz, floor + 1, robe);
                c.put(dx, dz, floor + 2, WHITE_TERRACOTTA);
            }
        }
    }
    if big {
        // A bar round the shaft under the first tier.
        for (x, z) in disc(at, 3) {
            let (dx, dz) = (x - at.0, z - at.1);
            let d2 = dx * dx + dz * dz;
            if (5..=12).contains(&d2) {
                c.put(dx, dz, 1, DARK_OAK_PLANKS);
                if (dx + 2 * dz).rem_euclid(3) == 0 {
                    c.candles(dx, dz, 2, RED_CANDLE, 2);
                }
            }
        }
        // Lanterns on chains from the tier above, which a top slab cannot carry alone.
        for u in [1, -1] {
            c.put(u, 0, rise - 1, CHAIN_Y);
            c.lantern(u, 0, rise - 2, true);
        }
    }
    // The vane: blades round the shaft's head, a lantern hub above.
    let vane = top + 1;
    let blades = if big { 4 } else { 2 };
    for (sx, sz) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
        for k in 1..=blades {
            let (dx, dz) = (sx * k, sz * k);
            let tilt = if (sx + sz) > 0 { "top" } else { "bottom" };
            c.put_p(dx, dz, vane, with_props(SPRUCE_SLAB, &[("type", tilt)]));
        }
        c.put(sx, sz, vane - 1, CHAIN_Y);
    }
    c.put(0, 0, vane + 1, GOLD_BLOCK);
    c.put_p(0, 0, vane + 2, with_props(END_ROD, &[("facing", "up")]));
}

/// A Schwibbogen: a slim candle arch on two feet, a village in silhouette under it.
pub(super) fn draw_arch(
    ed: &mut WorldEditor,
    at: (i32, i32),
    right: (i32, i32),
    back: (i32, i32),
    half: i32,
) {
    let cells = (-half..=half).map(|u| (at.0 + u * right.0, at.1 + u * right.1));
    let base = floor_level(ed, cells);
    let mut c = Canvas::new(ed, at, right, back, base);
    let lift = 2;
    // A foot board under a bow one block thick.
    for u in -half..=half {
        c.put(u, 0, 1, DARK_OAK_PLANKS);
    }
    let rise = |u: i32| ((half * half - u * u).max(0) as f64).sqrt().round() as i32;
    let mut tops: Vec<(i32, i32)> = Vec::new();
    for u in -half..=half {
        let outer = if u.abs() == half {
            -1
        } else {
            rise(u.abs() + 1)
        };
        let low = (outer + 1).min(rise(u));
        for y in lift + low..=lift + rise(u) {
            c.put(u, 0, y, DARK_OAK_PLANKS);
        }
        tops.push((u, lift + rise(u)));
    }
    for u in [-half, half] {
        c.put(u, 0, 2, DARK_OAK_PLANKS);
    }
    // Lit candles stand on the bow.
    for &(u, y) in &tops {
        if (u + half) % 2 == 0 {
            c.candles(u, 0, y + 1, CANDLE, 1);
        }
    }
    // A church with its tower in the middle, a miner either side, fir trees at the ends.
    let scene: &[(i32, i32)] = &[
        (-1, 2),
        (0, 2),
        (1, 2),
        (-1, 3),
        (0, 3),
        (1, 3),
        (0, 4),
        (0, 5),
        (-3, 2),
        (-3, 3),
        (3, 2),
        (3, 3),
    ];
    for &(u, y) in scene {
        if u.abs() < half - 1 && y < lift + rise(u) - 1 {
            c.put(u, 0, y, BLACK_WOOL);
        }
    }
    for &(u, y) in &[(-half + 2, 2), (half - 2, 2), (-half + 2, 3), (half - 2, 3)] {
        if half >= 4 {
            c.put_p(u, 0, y, leaves(SPRUCE_LEAVES));
        }
    }
}

/// A nativity: an open stable on straw, the holy family, ox and donkey, a star above.
pub(super) fn draw_crib(ed: &mut WorldEditor, at: (i32, i32), right: (i32, i32), back: (i32, i32)) {
    const W: i32 = 7;
    const D: i32 = 4;
    let origin = (at.0 - (W / 2) * right.0, at.1 - (W / 2) * right.1);
    let world: Vec<(i32, i32)> = (0..W)
        .flat_map(|u| (-1..D).map(move |v| (u, v)))
        .map(|(u, v)| {
            (
                origin.0 + u * right.0 + v * back.0,
                origin.1 + u * right.1 + v * back.1,
            )
        })
        .collect();
    let base = floor_level(ed, world.iter().copied());
    if crowded(ed, world.into_iter(), base, 3) {
        return;
    }
    let mut c = Canvas::new(ed, origin, right, back, base);
    let (last, rear) = (W - 1, D - 1);
    for u in 0..W {
        for v in 0..D {
            c.footing(u, v, SPRUCE_PLANKS);
            c.force(u, v, 0, HAY_BALE);
        }
    }
    // Posts, a plank back wall, rails at the sides, a gable roof open at the front.
    for (u, v) in [(0, 0), (last, 0), (0, rear), (last, rear)] {
        for y in 1..=3 {
            c.along(u, v, y, SPRUCE_LOG, 0, 0);
        }
    }
    for u in 1..last {
        for y in 1..=3 {
            c.put(u, rear, y, SPRUCE_PLANKS);
        }
    }
    for v in 1..rear {
        c.put(0, v, 1, SPRUCE_FENCE);
        c.put(last, v, 1, SPRUCE_FENCE);
    }
    for u in 0..W {
        c.stairs(u, -1, 4, SPRUCE_STAIRS, (0, 1));
        c.stairs(u, 0, 5, SPRUCE_STAIRS, (0, 1));
        c.put_p(u, 1, 6, with_props(SPRUCE_SLAB, &[("type", "bottom")]));
        c.stairs(u, 2, 5, SPRUCE_STAIRS, (0, -1));
        c.stairs(u, rear, 4, SPRUCE_STAIRS, (0, -1));
    }
    for u in [0, last] {
        for (v, y) in [(0, 4), (1, 4), (2, 4), (1, 5)] {
            c.put(u, v, y, SPRUCE_PLANKS);
        }
    }
    // The manger with the child, Mary and Joseph beside it, ox and donkey behind.
    let mid = W / 2;
    c.put(mid, 1, 1, HAY_BALE);
    c.put(mid, 1, 2, WHITE_CARPET);
    c.put(mid - 1, 1, 1, BLUE_WOOL);
    c.put(mid - 1, 1, 2, WHITE_TERRACOTTA);
    c.put(mid + 1, 1, 1, BROWN_TERRACOTTA);
    c.put(mid + 1, 1, 2, WHITE_TERRACOTTA);
    c.put(mid + 1, 0, 1, SPRUCE_FENCE);
    for v in 1..=2 {
        c.put(1, v, 1, BROWN_TERRACOTTA);
        c.put(last - 1, v, 1, GRAY_WOOL);
    }
    c.put(1, 1, 2, BROWN_TERRACOTTA);
    c.put(last - 1, 1, 2, GRAY_WOOL);
    c.lantern(mid, 1, 5, true);
    // The star of Bethlehem over the ridge.
    c.put(mid, 1, 8, GLOWSTONE);
    for (du, facing_u) in [(-1, (-1, 0)), (1, (1, 0))] {
        let f = c.facing(facing_u.0, facing_u.1);
        c.put_p(mid + du, 1, 8, with_props(END_ROD, &[("facing", f)]));
    }
    c.put_p(mid, 1, 9, with_props(END_ROD, &[("facing", "up")]));
    c.put(mid, 1, 7, CHAIN_Y);
}

/// A skating rink: ice over the ground inside low boards, lanterns at the corners.
pub(super) fn draw_rink(ed: &mut WorldEditor, cells: &[(i32, i32)]) {
    let set: std::collections::HashSet<(i32, i32)> = cells.iter().copied().collect();
    let base = floor_level(ed, cells.iter().copied());
    let has = |x: i32, z: i32| set.contains(&(x, z));
    for &(x, z) in cells {
        let open_x = !has(x - 1, z) || !has(x + 1, z);
        let open_z = !has(x, z - 1) || !has(x, z + 1);
        let ground = ed.get_ground_level(x, z);
        for y in ground + 1..base {
            ed.set_block_absolute(SPRUCE_PLANKS, x, y, z, None, None);
        }
        if open_x || open_z {
            ed.set_block_absolute(SPRUCE_PLANKS, x, base, z, None, Some(&[]));
            if open_x && open_z {
                ed.set_block_absolute(SPRUCE_LOG, x, base + 1, z, None, None);
                ed.set_block_absolute(SPRUCE_FENCE, x, base + 2, z, None, None);
                ed.set_block_with_properties_absolute(
                    with_props(LANTERN, &[("hanging", "false")]),
                    x,
                    base + 3,
                    z,
                    None,
                    None,
                );
            } else {
                place_connected(ed, SPRUCE_FENCE, x, base + 1, z);
            }
        } else {
            ed.set_block_absolute(PACKED_ICE, x, base, z, None, Some(&[]));
        }
    }
}

/// The long tail of mapped decorations, each small and plain.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Small {
    Letterbox,
    Wreath,
    Snowman,
    Star,
    Bauble,
    Gifts,
    Cone,
    TreeSale,
}

impl Small {
    /// Half the width of ground the piece needs.
    pub fn reach(self) -> i32 {
        match self {
            Small::Letterbox | Small::Star => 0,
            Small::Bauble | Small::Gifts | Small::Snowman => 1,
            Small::Wreath => 2,
            Small::Cone => 3,
            Small::TreeSale => 3,
        }
    }
}

pub(super) fn draw_small(
    ed: &mut WorldEditor,
    kind: Small,
    at: (i32, i32),
    right: (i32, i32),
    back: (i32, i32),
    seed: u64,
) {
    let r = kind.reach();
    let base = floor_level(ed, disc(at, r));
    let mut c = Canvas::new(ed, at, right, back, base);
    match kind {
        Small::Letterbox => {
            c.put(0, 0, 1, RED_CONCRETE);
            c.put(0, 0, 2, RED_CONCRETE);
            c.put_p(0, 0, 3, with_props(DARK_OAK_SLAB, &[("type", "bottom")]));
        }
        Small::Wreath => {
            // A fir wreath on a low round table, four red candles in it.
            for u in -2i32..=2 {
                for v in -2i32..=2 {
                    let d = u * u + v * v;
                    if d <= 5 {
                        c.put(u, v, 1, SPRUCE_PLANKS);
                    }
                    if (4..=5).contains(&d) {
                        let holder = u == 0 || v == 0;
                        if holder {
                            c.put(u, v, 2, GREEN_WOOL);
                            c.candles(u, v, 3, RED_CANDLE, 1);
                        } else {
                            c.put_p(u, v, 2, leaves(SPRUCE_LEAVES));
                        }
                    }
                }
            }
        }
        Small::Snowman => {
            for (u, v) in [(0, 0), (1, 0), (-1, 0), (0, 1), (0, -1)] {
                c.put(u, v, 1, SNOW_BLOCK);
            }
            c.put(0, 0, 2, SNOW_BLOCK);
            c.put(0, 0, 3, SNOW_BLOCK);
            c.put(0, 0, 4, COAL_BLOCK);
            // Twig arms.
            c.put(-1, 0, 2, SPRUCE_FENCE);
            c.put(1, 0, 2, SPRUCE_FENCE);
        }
        Small::Star => {
            for y in 1..=3 {
                c.put(0, 0, y, SPRUCE_FENCE);
            }
            c.put(0, 0, 4, GOLD_BLOCK);
            c.put(0, 0, 5, SHROOMLIGHT);
            c.put(0, 0, 6, GOLD_BLOCK);
            c.put(-1, 0, 5, GOLD_BLOCK);
            c.put(1, 0, 5, GOLD_BLOCK);
            c.put_p(0, 0, 7, with_props(END_ROD, &[("facing", "up")]));
        }
        Small::Bauble => {
            for y in 1..=3 {
                for u in -1i32..=1 {
                    for v in -1i32..=1 {
                        let corner = u.abs() == 1 && v.abs() == 1;
                        if !corner || y == 2 {
                            c.put(u, v, y, RED_WOOL);
                        }
                    }
                }
            }
            c.put(0, 0, 4, GOLD_BLOCK);
            c.put(0, 0, 5, CHAIN_Y);
        }
        Small::Gifts => {
            for u in -1..=1 {
                for v in -1..=1 {
                    for y in 1..=3 {
                        let ribbon = u == 0 || v == 0;
                        c.put(u, v, y, if ribbon { YELLOW_WOOL } else { RED_WOOL });
                    }
                }
            }
        }
        Small::Cone => {
            // A shell of frosted glass lit from within, a spiral of lights round it.
            let h = 10;
            for y in 1..=h {
                let rr = 3.2 * (1.0 - (y - 1) as f64 / h as f64) + 0.4;
                let ri = rr.ceil() as i32;
                for v in -ri..=ri {
                    for u in -ri..=ri {
                        let d = ((u * u + v * v) as f64).sqrt();
                        if d > rr || d <= rr - 1.0 {
                            continue;
                        }
                        let turn = (v as f64).atan2(u as f64) / std::f64::consts::TAU + 0.5;
                        let lit = (turn + y as f64 / 5.0).fract() < 0.2;
                        c.put(u, v, y, if lit { GLOWSTONE } else { WHITE_STAINED_GLASS });
                    }
                }
                if y % 3 == 1 && rr > 1.5 {
                    c.put(0, 0, y, SHROOMLIGHT);
                }
            }
            c.put(0, 0, h + 1, GOLD_BLOCK);
            c.put_p(0, 0, h + 2, with_props(END_ROD, &[("facing", "up")]));
        }
        Small::TreeSale => {
            for u in -3i32..=3 {
                for v in -2i32..=2 {
                    if u.abs() == 3 || v.abs() == 2 {
                        let (x, z) = c.cell(u, v);
                        place_connected(c.ed, SPRUCE_FENCE, x, base + 1, z);
                    } else if (u + v).rem_euclid(2) == 0 {
                        let tall = 2 + (mix(seed ^ (u * 7 + v) as u64) % 2) as i32;
                        for y in 1..=tall {
                            c.put_p(u, v, y, leaves(SPRUCE_LEAVES));
                        }
                    }
                }
            }
            c.lantern(-3, -2, 2, false);
            c.lantern(3, -2, 2, false);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::coordinate_system::cartesian::XZBBox;

    // A tree whose boughs would reach a drawing or relief is left out; one further off stands.
    #[test]
    fn a_christmas_tree_keeps_off_a_drawing() {
        let xzbbox = XZBBox::rect_from_xz_lengths(60.0, 60.0).unwrap();
        let mut ed = crate::element_processing::building_test_support::test_editor(&xzbbox);
        let mut held = crate::floodfill_cache::CoordinateBitmap::new(&xzbbox);
        (30..=40).for_each(|x| (30..=40).for_each(|z| held.set(x, z)));
        let held = crate::floodfill_cache::HeldColumns::new(vec![held]).unwrap();
        ed.set_drawn(std::sync::Arc::new(held));
        let trunk = |ed: &WorldEditor, x: i32, z: i32| {
            (0..30).any(|y| ed.get_block_absolute(x, y, z) == Some(SPRUCE_LOG))
        };
        draw_tree(&mut ed, (35, 28), 12, 1);
        assert!(!trunk(&ed, 35, 28));
        draw_tree(&mut ed, (10, 10), 12, 1);
        assert!(trunk(&ed, 10, 10));
    }
}
