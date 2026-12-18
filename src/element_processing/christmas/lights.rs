//! Strings of lights across a street, hung from the house fronts on either side.

use crate::block_definitions::*;
use crate::element_processing::connected_blocks::whole_block;
use crate::element_processing::structure_kit::with_props;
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

/// Stretches a level string of lights between the walls: chain links with a small light in every other one.
pub(super) fn draw_span(ed: &mut WorldEditor, span: &Span) {
    let ground = ed
        .get_ground_level(span.a.0, span.a.1)
        .max(ed.get_ground_level(span.b.0, span.b.1));
    let step = (
        (span.b.0 - span.a.0).signum(),
        (span.b.1 - span.a.1).signum(),
    );
    let len = (span.a.0 - span.b.0).abs() + (span.a.1 - span.b.1).abs();
    let cell = |i: i32| (span.a.0 + step.0 * i, span.a.1 + step.1 * i);
    let solid = |ed: &WorldEditor, (x, z): (i32, i32), y: i32| {
        ed.get_block_absolute(x, y, z)
            .is_some_and(|b| b != AIR && !b.name().ends_with("_leaves"))
    };
    // A string is tied to masonry, not to a window's glass or a shutter.
    let holds = |ed: &WorldEditor, (x, z): (i32, i32), y: i32| {
        ed.get_block_absolute(x, y, z)
            .is_some_and(|b| b != AIR && whole_block(b) && !b.name().contains("glass"))
    };
    let wall_a = (span.a.0 + span.into_a.0, span.a.1 + span.into_a.1);
    let wall_b = (span.b.0 + span.into_b.0, span.b.1 + span.into_b.1);
    // The run of a row, from what stands out of either front (a sill, a balcony) to the other.
    let run = |ed: &WorldEditor, y: i32| {
        if !holds(ed, wall_a, y) || !holds(ed, wall_b, y) {
            return None;
        }
        let lo = (0..=2.min(len)).find(|&i| !solid(ed, cell(i), y))?;
        let hi = (len - 2.min(len)..=len)
            .rev()
            .find(|&i| !solid(ed, cell(i), y))?;
        (hi - lo >= 2).then_some((lo, hi))
    };
    // Level, since links a row apart do not meet. The row hangs on the fronts alone, which every
    // tile sees alike; a crown or a lamp in the way, known to one tile only, just hides a link.
    let Some((y, (lo, hi))) = (ground + 6..=ground + 9)
        .rev()
        .find_map(|y| run(ed, y).map(|r| (y, r)))
    else {
        return;
    };
    let (link, facing) = if step.0 != 0 {
        (CHAIN_X, "east")
    } else {
        (CHAIN_Z, "south")
    };
    for i in lo..=hi {
        let (x, z) = cell(i);
        // Lights mirror about the middle of the whole span, so tiles that start a cell apart agree.
        if i.min(len - i) % 2 == 1 {
            let rod = with_props(END_ROD, &[("facing", facing)]);
            ed.set_block_with_properties_absolute(rod, x, y, z, None, None);
        } else {
            ed.set_block_absolute(link, x, y, z, None, None);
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

    fn street(xzbbox: &XZBBox) -> WorldEditor<'_> {
        let mut ed = crate::element_processing::building_test_support::test_editor(xzbbox);
        for y in 1..=12 {
            for x in 0..=30 {
                ed.set_block_absolute(STONE_BRICKS, x, y, 0, None, None);
                ed.set_block_absolute(STONE_BRICKS, x, y, 16, None, None);
            }
        }
        ed
    }

    const ACROSS: Span = Span {
        a: (10, 1),
        b: (10, 15),
        into_a: (0, -1),
        into_b: (0, 1),
    };

    fn hung(ed: &WorldEditor) -> Vec<(i32, i32, Block)> {
        let ground = ed.get_ground_level(10, 8);
        (1..16)
            .flat_map(|z| (ground + 1..=ground + 12).map(move |y| (y, z)))
            .filter_map(|(y, z)| ed.get_block_absolute(10, y, z).map(|b| (y, z, b)))
            .filter(|&(_, _, b)| b != AIR)
            .collect()
    }

    #[test]
    fn a_string_runs_level_from_wall_to_wall_with_lights() {
        let xzbbox = XZBBox::rect_from_min_max(0, 0, 30, 30).unwrap();
        let mut ed = street(&xzbbox);
        draw_span(&mut ed, &ACROSS);
        let ground = ed.get_ground_level(10, 8);
        let hung = hung(&ed);
        // One row, every cell of it filled: no link hangs apart from the next.
        let y = hung[0].0;
        assert!(y >= ground + 6, "{y} over ground {ground}");
        assert!(hung.iter().all(|&(hy, _, _)| hy == y), "{hung:?}");
        let cells: Vec<i32> = hung.iter().map(|&(_, z, _)| z).collect();
        assert_eq!(cells, (1..=15).collect::<Vec<_>>(), "{hung:?}");
        assert!(hung.iter().all(|&(_, _, b)| b == CHAIN_Z || b == END_ROD));
        // A link at each wall, lights between, nothing that needs a block above to hang from.
        assert_eq!((hung[0].2, hung[14].2), (CHAIN_Z, CHAIN_Z));
        assert!(hung.iter().filter(|&&(_, _, b)| b == END_ROD).count() >= 5);
        assert!(!hung.iter().any(|&(_, _, b)| b == LANTERN));
    }

    #[test]
    fn a_string_keeps_its_row_whatever_stands_in_the_street() {
        let xzbbox = XZBBox::rect_from_min_max(0, 0, 30, 30).unwrap();
        let mut ed = street(&xzbbox);
        let ground = ed.get_ground_level(10, 8);
        // A crown and a lamp hide a link each and move nothing: a tile without them draws the same row.
        ed.set_block_absolute(OAK_LEAVES, 10, ground + 9, 8, None, None);
        ed.set_block_absolute(STONE_BRICKS, 10, ground + 9, 5, None, None);
        draw_span(&mut ed, &ACROSS);
        let links = hung(&ed);
        assert_eq!(links.len(), 15, "{links:?}");
        assert!(links.iter().all(|&(y, _, _)| y == ground + 9), "{links:?}");
        assert_eq!((links[4].2, links[7].2), (STONE_BRICKS, OAK_LEAVES));
        // A sill at one front: the string is held by it and starts past it.
        let mut ed = street(&xzbbox);
        ed.set_block_absolute(STONE_BRICKS, 10, ground + 9, 1, None, None);
        draw_span(&mut ed, &ACROSS);
        let links = hung(&ed);
        assert_eq!(
            (links[0].2, links[1].2, links[2].2),
            (STONE_BRICKS, END_ROD, CHAIN_Z),
            "{links:?}"
        );
        assert_eq!(links.len(), 15);
        // A window where the top row would tie on: the string takes the next row of wall.
        let mut ed = street(&xzbbox);
        ed.set_block_absolute(GLASS, 10, ground + 9, 16, None, Some(&[]));
        draw_span(&mut ed, &ACROSS);
        let links = hung(&ed);
        assert_eq!(links.len(), 15);
        assert!(links.iter().all(|&(y, _, _)| y == ground + 8), "{links:?}");
        // No front to hold it on one side: no string.
        let mut ed = street(&xzbbox);
        for y in ground + 6..=ground + 9 {
            ed.set_block_absolute(AIR, 10, y, 16, None, Some(&[]));
        }
        draw_span(&mut ed, &ACROSS);
        assert!(hung(&ed).is_empty());
    }

    #[test]
    fn an_open_road_gets_no_strings() {
        let walls = CoordinateBitmap::new(&XZBBox::rect_from_min_max(0, 0, 60, 60).unwrap());
        assert!(spans_along(&[node(0, 30), node(60, 30)], &walls, 8.0, 12).is_empty());
    }
}
