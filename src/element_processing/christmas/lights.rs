//! Strings of lights across a street, hung from the house fronts on either side.

use crate::block_definitions::*;
use crate::element_processing::structure_kit::{line_cells, with_props};
use crate::floodfill_cache::CoordinateBitmap;
use crate::osm_parser::ProcessedNode;
use crate::world_editor::WorldEditor;

/// One string: from the cell before one wall to the cell before the other.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct Span {
    pub a: (i32, i32),
    pub b: (i32, i32),
    /// The step from each end into its wall.
    pub into_a: (i32, i32),
    pub into_b: (i32, i32),
}

impl Span {
    pub fn bounds(&self) -> (i32, i32, i32, i32) {
        (
            self.a.0.min(self.b.0),
            self.a.1.min(self.b.1),
            self.a.0.max(self.b.0),
            self.a.1.max(self.b.1),
        )
    }
}

/// Spans across a way every `step` blocks, where walls stand within `reach` on both sides.
pub(crate) fn spans_along(
    nodes: &[ProcessedNode],
    walls: &CoordinateBitmap,
    step: f64,
    reach: i32,
) -> Vec<Span> {
    let mut out = Vec::new();
    let mut to_next = step / 2.0;
    for w in nodes.windows(2) {
        let (ax, az) = (w[0].x as f64 + 0.5, w[0].z as f64 + 0.5);
        let (dx, dz) = ((w[1].x - w[0].x) as f64, (w[1].z - w[0].z) as f64);
        let len = dx.hypot(dz);
        if len < 1e-6 {
            continue;
        }
        let (ux, uz) = (dx / len, dz / len);
        let mut t = to_next;
        while t <= len {
            let (px, pz) = (ax + ux * t, az + uz * t);
            if let Some(span) = span_at((px, pz), (-uz, ux), walls, reach) {
                out.push(span);
            }
            t += step;
        }
        to_next = t - len;
    }
    out
}

/// The span across (px, pz) along `normal`, if walls close it on both sides.
fn span_at(
    (px, pz): (f64, f64),
    normal: (f64, f64),
    walls: &CoordinateBitmap,
    reach: i32,
) -> Option<Span> {
    // Square to the grid, so the string runs along one axis from wall to wall.
    let n = if normal.0.abs() >= normal.1.abs() {
        (normal.0.signum() as i32, 0)
    } else {
        (0, normal.1.signum() as i32)
    };
    let (cx, cz) = (px.floor() as i32, pz.floor() as i32);
    if walls.contains(cx, cz) {
        return None;
    }
    let side = |sx: i32, sz: i32| {
        (1..=reach).find_map(|k| {
            let (x, z) = (cx + sx * k, cz + sz * k);
            walls.contains(x, z).then_some(((x - sx, z - sz), (sx, sz)))
        })
    };
    let (a, into_a) = side(n.0, n.1)?;
    let (b, into_b) = side(-n.0, -n.1)?;
    let width = (a.0 - b.0).abs() + (a.1 - b.1).abs();
    (width >= 3).then_some(Span {
        a,
        b,
        into_a,
        into_b,
    })
}

/// Hangs a sagging string of lanterns between the walls, with a star in the middle.
pub(super) fn draw_span(ed: &mut WorldEditor, span: &Span) {
    let ground = ed
        .get_ground_level(span.a.0, span.a.1)
        .max(ed.get_ground_level(span.b.0, span.b.1));
    let wall_at = |ed: &WorldEditor, end: (i32, i32), into: (i32, i32), y: i32| {
        ed.get_block_absolute(end.0 + into.0, y, end.1 + into.1)
            .is_some_and(|b| b != AIR)
    };
    let Some(y) = (ground + 6..=ground + 9)
        .rev()
        .find(|&y| wall_at(ed, span.a, span.into_a, y) && wall_at(ed, span.b, span.into_b, y))
    else {
        return;
    };
    let len = ((span.a.0 - span.b.0).abs() + (span.a.1 - span.b.1).abs()) as f64;
    // Lanterns keep three blocks of headroom.
    let sag = if len > 12.0 && y >= ground + 7 {
        2.0
    } else {
        1.0
    };
    let point = |t: f64| {
        [
            span.a.0 as f64 + 0.5 + (span.b.0 - span.a.0) as f64 * t,
            y as f64 + 0.5 - sag * 4.0 * t * (1.0 - t),
            span.a.1 as f64 + 0.5 + (span.b.1 - span.a.1) as f64 * t,
        ]
    };
    let pieces = 8;
    let mut cells: Vec<((i32, i32, i32), u8)> = Vec::new();
    for i in 0..pieces {
        let p = point(i as f64 / pieces as f64);
        let q = point((i + 1) as f64 / pieces as f64);
        for c in line_cells(p, q) {
            if cells.last().is_none_or(|l| l.0 != c.0) {
                cells.push(c);
            }
        }
    }
    // A small star hangs from the middle of the string, lanterns from the rest of it.
    let middle = (0..cells.len())
        .filter(|&i| cells[i].1 != 1)
        .min_by_key(|&i| i.abs_diff(cells.len() / 2))
        .unwrap_or(0);
    let along = if span.into_a.0 != 0 {
        [((1, 0), "east"), ((-1, 0), "west")]
    } else {
        [((0, 1), "south"), ((0, -1), "north")]
    };
    // A lantern hangs from an upright link, which carries it as a sideways one cannot.
    let mut hangs: Vec<usize> = Vec::new();
    let mut links = 0;
    for (i, &(_, axis)) in cells.iter().enumerate() {
        if axis != 1 {
            links += 1;
            if i == middle && len >= 6.0 || links % 3 == 2 && i.abs_diff(middle) > 2 {
                hangs.push(i);
            }
        }
    }
    for (i, &((x, cy, z), axis)) in cells.iter().enumerate() {
        let hang = hangs.contains(&i);
        let chain = match axis {
            _ if hang => CHAIN_Y,
            1 => CHAIN_Y,
            2 => CHAIN_Z,
            _ => CHAIN_X,
        };
        ed.set_block_absolute(chain, x, cy, z, None, None);
        // Where a crown or a sign took the link, nothing hangs.
        if !hang || ed.get_block_absolute(x, cy, z) != Some(CHAIN_Y) {
            continue;
        }
        ed.set_block_with_properties_absolute(
            with_props(LANTERN, &[("hanging", "true")]),
            x,
            cy - 1,
            z,
            None,
            None,
        );
        // The middle one is a star: rods out either way along the string, and one below.
        if i == middle {
            let rod = |facing| with_props(END_ROD, &[("facing", facing)]);
            for ((dx, dz), facing) in along {
                ed.set_block_with_properties_absolute(
                    rod(facing),
                    x + dx,
                    cy - 1,
                    z + dz,
                    None,
                    None,
                );
            }
            if cy - 2 >= ground + 4 {
                ed.set_block_with_properties_absolute(rod("down"), x, cy - 2, z, None, None);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::coordinate_system::cartesian::XZBBox;
    use std::collections::HashMap;

    fn node(x: i32, z: i32) -> ProcessedNode {
        ProcessedNode {
            id: 1,
            tags: HashMap::new(),
            x,
            z,
        }
    }

    fn street_walls() -> CoordinateBitmap {
        // House fronts at z = 0 and z = 10, a gap in the south row from x = 20 to 29.
        let mut walls = CoordinateBitmap::new(&XZBBox::rect_from_min_max(0, -5, 60, 15).unwrap());
        for x in 0..=60 {
            for z in -5..=0 {
                walls.set(x, z);
            }
            if !(20..30).contains(&x) {
                for z in 10..=15 {
                    walls.set(x, z);
                }
            }
        }
        walls
    }

    #[test]
    fn strings_run_from_wall_to_wall_and_skip_gaps() {
        let walls = street_walls();
        let spans = spans_along(&[node(0, 5), node(60, 5)], &walls, 8.0, 12);
        assert!(spans.len() >= 5, "{spans:?}");
        for s in &spans {
            assert_eq!(s.a.0, s.b.0, "{s:?} runs across the street");
            let (lo, hi) = (s.a.1.min(s.b.1), s.a.1.max(s.b.1));
            assert_eq!((lo, hi), (1, 9), "{s:?}");
            assert!(!(20..30).contains(&s.a.0), "{s:?} hangs over the gap");
        }
    }

    #[test]
    fn a_string_leaves_headroom_and_carries_a_star() {
        let xzbbox = XZBBox::rect_from_min_max(0, 0, 30, 30).unwrap();
        let mut ed = crate::element_processing::building_test_support::test_editor(&xzbbox);
        for y in 1..=12 {
            for x in 0..=30 {
                ed.set_block_absolute(STONE_BRICKS, x, y, 0, None, None);
                ed.set_block_absolute(STONE_BRICKS, x, y, 16, None, None);
            }
        }
        let span = Span {
            a: (10, 1),
            b: (10, 15),
            into_a: (0, -1),
            into_b: (0, 1),
        };
        draw_span(&mut ed, &span);
        let ground = ed.get_ground_level(10, 8);
        let hung: Vec<(i32, Block)> = (1..15)
            .flat_map(|z| (ground + 1..=ground + 12).map(move |y| (y, z)))
            .filter_map(|(y, z)| ed.get_block_absolute(10, y, z).map(|b| (y, b)))
            .filter(|&(_, b)| b != AIR)
            .collect();
        assert!(hung.iter().any(|&(_, b)| b == END_ROD), "{hung:?}");
        assert!(!hung.iter().any(|&(_, b)| b == GLOWSTONE), "{hung:?}");
        assert!(hung.iter().any(|&(_, b)| b == LANTERN), "{hung:?}");
        let lowest = hung.iter().map(|&(y, _)| y).min().unwrap();
        assert!(lowest >= ground + 4, "{lowest} over ground {ground}");
        // Each lantern hangs from an upright link, which holds it through a block update.
        assert!(super::super::stalls::tests::all_hang_safely(&ed, (10, 0, 10, 16)) >= 2);
    }

    #[test]
    fn a_crown_in_the_string_carries_no_lantern() {
        let xzbbox = XZBBox::rect_from_min_max(0, 0, 30, 30).unwrap();
        let street = || {
            let mut ed = crate::element_processing::building_test_support::test_editor(&xzbbox);
            for y in 1..=12 {
                for x in 0..=30 {
                    ed.set_block_absolute(STONE_BRICKS, x, y, 0, None, None);
                    ed.set_block_absolute(STONE_BRICKS, x, y, 16, None, None);
                }
            }
            ed
        };
        let span = Span {
            a: (10, 1),
            b: (10, 15),
            into_a: (0, -1),
            into_b: (0, 1),
        };
        let mut bare = street();
        draw_span(&mut bare, &span);
        let links: Vec<(i32, i32)> = (1..16)
            .flat_map(|z| (1..14).map(move |y| (y, z)))
            .filter(|&(y, z)| bare.get_block_absolute(10, y - 1, z) == Some(LANTERN))
            .collect();
        assert!(links.len() >= 2, "{links:?}");
        // Leaves take the links the lanterns hung from.
        let mut ed = street();
        for &(y, z) in &links {
            ed.set_block_absolute(OAK_LEAVES, 10, y, z, None, None);
        }
        draw_span(&mut ed, &span);
        assert_eq!(
            super::super::stalls::tests::all_hang_safely(&ed, (10, 0, 10, 16)),
            0
        );
    }

    #[test]
    fn an_open_road_gets_no_strings() {
        let walls = CoordinateBitmap::new(&XZBBox::rect_from_min_max(0, 0, 60, 60).unwrap());
        assert!(spans_along(&[node(0, 30), node(60, 30)], &walls, 8.0, 12).is_empty());
    }
}
