//! Enclosed walkways and gantries mapped one level above a circuit.
use super::{paved_at_grade, way_cells};
use crate::args::Args;
use crate::block_definitions::*;
use crate::element_processing::area_layout::{bounds, point_in_rings, Frame};
use crate::floodfill_cache::{FloodFillCache, RoadMaskBitmap};
use crate::osm_parser::{ProcessedElement, ProcessedWay};
use crate::world_editor::WorldEditor;
use fnv::FnvHashSet;

const SPAN: &str = "arnis:circuit_span";

/// A single first-floor outline can cross a straight and its pit lane. Require an
/// actual crossing of the centre line, not just a building beside the asphalt.
/// Keep the inference out of grandstands, building parts and measured buildings.
fn candidate(way: &ProcessedWay, scale: f64) -> Option<Frame> {
    let tags = &way.tags;
    let nodes = &way.nodes;
    if tags.get("level")?.trim() != "1"
        || tags.get("building")? != "yes"
        || nodes.len() < 4
        || nodes.first().map(|n| (n.x, n.z)) != nodes.last().map(|n| (n.x, n.z))
        || [
            "min_height",
            "height",
            "min_level",
            "layer",
            "indoor",
            "location",
            "amenity",
            "shop",
            "man_made",
            "leisure",
            "highway",
        ]
        .iter()
        .any(|k| tags.contains_key(*k))
        || tags
            .keys()
            .any(|k| k.starts_with("building:") || k.starts_with("roof:"))
    {
        return None;
    }
    let frame = Frame::of(nodes)?;
    let len = frame.length();
    ((10.0 * scale..=100.0 * scale).contains(&len)
        && frame.width() <= 10.0 * scale
        && len >= 3.0 * frame.width())
    .then_some(frame)
}

/// Test where the track crosses the long axis. Checking only vertices misses
/// long straights. A track merely approaching the wall must stop short.
fn crosses(span: &ProcessedWay, frame: Frame, track: &ProcessedWay) -> bool {
    track.nodes.windows(2).any(|p| {
        let (a, c) = frame.local(p[0].x, p[0].z);
        let (b, d) = frame.local(p[1].x, p[1].z);
        if (d - c).abs() <= (b - a).abs() * 0.5
            || c.min(d) > frame.width()
            || c.max(d) < 0.0
            || a.min(b) > frame.length()
            || a.max(b) < 0.0
        {
            return false;
        }
        let t = (frame.width() * 0.5 - c) / (d - c);
        if !(0.0..=1.0).contains(&t) {
            return false;
        }
        let at = |i: i32, j: i32| f64::from(i) + t * f64::from(j - i);
        point_in_rings(&[&span.nodes], (at(p[0].x, p[1].x), at(p[0].z, p[1].z)))
    })
}

/// Before collecting ground footprints, so the road and its markings continue
/// underneath. Most worlds need no geometry checks or extra storage.
pub(crate) fn mark(elements: &mut [ProcessedElement], scale: f64) {
    let tracks: Vec<_> = elements
        .iter()
        .enumerate()
        .filter_map(|(i, e)| match e {
            ProcessedElement::Way(w) if paved_at_grade(w) => Some((i, bounds(&w.nodes)?)),
            _ => None,
        })
        .collect();
    if tracks.is_empty() {
        return;
    }
    for i in 0..elements.len() {
        let ProcessedElement::Way(span) = &elements[i] else {
            continue;
        };
        let Some(frame) = candidate(span, scale) else {
            continue;
        };
        let Some((x0, z0, x1, z1)) = bounds(&span.nodes) else {
            continue;
        };
        let crossing = tracks.iter().any(|&(j,(left, top, right, bottom))| {
            left <= x1 && top <= z1 && right >= x0 && bottom >= z0
                && matches!(&elements[j], ProcessedElement::Way(track) if crosses(span, frame, track))
        });
        if !crossing {
            continue;
        }
        if let ProcessedElement::Way(w) = &mut elements[i] {
            w.tags.insert("building:min_level".into(), "1".into());
            w.tags.insert(SPAN.into(), "yes".into());
        }
    }
}

pub(crate) fn draw(
    editor: &mut WorldEditor,
    way: &ProcessedWay,
    roads: &RoadMaskBitmap,
    fills: &FloodFillCache,
    args: &Args,
) -> bool {
    if !way.tags.contains_key(SPAN) {
        return false;
    }
    let Some(frame) = Frame::of(&way.nodes) else {
        return false;
    };
    let mut cells: FnvHashSet<_> = way_cells(way).into_iter().collect();
    cells.extend(
        fills
            .get_or_compute(way, args.timeout.as_ref())
            .iter()
            .copied(),
    );
    build(editor, frame, &cells, roads, args.scale);
    true
}

fn build(
    editor: &mut WorldEditor,
    frame: Frame,
    cells: &FnvHashSet<(i32, i32)>,
    roads: &RoadMaskBitmap,
    scale: f64,
) {
    // Include raised road surfaces. A compressed world must still clear a car.
    let ground = |x, z| editor.get_ground_level(x, z);
    let Some(base) = cells.iter().map(|&(x, z)| ground(x, z)).max() else {
        return;
    };
    let deck = base + ((5.0 * scale).round() as i32).max(4);
    let roof = deck + ((3.0 * scale).round() as i32).max(3);
    let bay = (4.0 * scale).max(3.0);
    // Use the nearest safe foot at each end. A short timing arm can project
    // out over the circuit from one side only.
    let feet = [0.0, frame.length()].map(|end| {
        cells
            .iter()
            .copied()
            .filter(|&(x, z)| !roads.contains(x, z) && !editor.on_carriageway(x, z))
            .min_by_key(|&(x, z)| {
                let (a, c) = frame.local(x, z);
                let distance = (a - end).abs() + (c - frame.width() * 0.5).abs();
                // Prefer a block of setback where the footprint has room.
                let penalty = if roads.any_in(x - 1, z - 1, x + 1, z + 1) {
                    2.0
                } else {
                    0.0
                };
                (((distance + penalty) * 100.0) as i32, x, z)
            })
            .map(|(x, z)| (x, ground(x, z), z))
    });
    // At very small scales the whole outline can fall on the carriageway.
    // Leave the road open without a floating structure or a post on the track.
    if feet.iter().all(Option::is_none) {
        return;
    }
    for (x, y, z) in feet.into_iter().flatten() {
        editor.register_support_column(x, z, POLISHED_ANDESITE);
        for h in y + 1..deck {
            editor.set_block_absolute(POLISHED_ANDESITE, x, h, z, None, None);
        }
    }
    for &(x, z) in cells {
        let (along, _) = frame.local(x, z);
        let edge = [(1, 0), (-1, 0), (0, 1), (0, -1)]
            .iter()
            .any(|(dx, dz)| !cells.contains(&(x + dx, z + dz)));
        editor.set_block_absolute(LIGHT_GRAY_CONCRETE, x, deck, z, None, None);
        editor.set_block_absolute(SMOOTH_STONE_SLAB, x, roof, z, None, None);
        if edge {
            let trim = along.rem_euclid(bay) < 1.0 || frame.length() - along < 1.0;
            let block = if trim {
                WHITE_CONCRETE
            } else {
                GRAY_STAINED_GLASS
            };
            for h in deck + 1..roof {
                editor.set_block_absolute(block, x, h, z, None, None);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::coordinate_system::cartesian::XZBBox;
    use crate::element_processing::building_test_support::{
        bitmap_with_rect, rect_way, test_editor,
    };
    use clap::Parser;

    fn passage() -> ProcessedWay {
        rect_way(1, 10, 30, 42, 33, &[("building", "yes"), ("level", "1")])
    }

    fn track() -> ProcessedWay {
        let mut road = rect_way(
            2,
            24,
            5,
            24,
            65,
            &[("highway", "raceway"), ("sport", "motor")],
        );
        road.nodes = vec![road.nodes[0].clone(), road.nodes[2].clone()];
        road
    }

    fn prepare(span: ProcessedWay, road: ProcessedWay, scale: f64) -> ProcessedWay {
        let mut elements = [ProcessedElement::Way(span), ProcessedElement::Way(road)];
        mark(&mut elements, scale);
        let [ProcessedElement::Way(way), _] = elements else {
            unreachable!()
        };
        way
    }

    #[test]
    fn only_a_first_floor_crossing_of_a_surface_circuit_is_lifted() {
        let untouched =
            |span: ProcessedWay, road| assert_eq!(prepare(span.clone(), road, 1.0), span);
        for (k, v) in [
            ("level", "0"),
            ("level", "1;2"),
            ("level", "-1"),
            ("level", "2"),
            ("min_height", "0"),
            ("building:min_level", "0"),
            ("min_level", "0"),
            ("height", "7"),
            ("roof:shape", "gabled"),
            ("building", "grandstand"),
            ("building:part", "yes"),
            ("building:levels", "1"),
        ] {
            let mut s = passage();
            s.tags.insert(k.into(), v.into());
            untouched(s, track());
        }
        for (k, v) in [
            ("bridge", "yes"),
            ("tunnel", "yes"),
            ("layer", "1"),
            ("highway", "service"),
            ("surface", "dirt"),
        ] {
            let mut t = track();
            t.tags.insert(k.into(), v.into());
            untouched(passage(), t);
        }
        let mut t = track();
        t.nodes[1].z = 31;
        untouched(passage(), t);
        let mut t = track();
        for n in &mut t.nodes {
            n.x = 45;
        }
        untouched(passage(), t);
        let mut t = track();
        t.nodes[0].x = 0;
        t.nodes[1].x = 70;
        for n in &mut t.nodes {
            n.z = 31;
        }
        untouched(passage(), t);
        let mut s = passage();
        s.nodes.pop();
        untouched(s, track());
    }

    #[test]
    fn thin_diagonal_and_pit_crossings_clear_both_lanes() {
        let mut s = passage();
        for n in &mut s.nodes {
            n.z = if n.z == 30 { 20 } else { 22 } + (n.x - 10) / 2;
        }
        let mut t = track();
        t.tags.insert("raceway".into(), "pit_lane".into());
        let s = prepare(s, t, 1.0);
        assert!(s.tags.contains_key(SPAN));
        assert_eq!(s.tags["building:min_level"], "1");
    }

    #[test]
    fn a_raised_span_keeps_its_posts_off_the_road_even_at_small_scales() {
        let bbox = XZBBox::rect_from_min_max(0, 0, 70, 70).unwrap();
        let roads = bitmap_with_rect(&bbox, 18, 0, 30, 70);
        for scale in [0.5, 1.0, 2.0] {
            let mut args = Args::parse_from(["arnis", "--bbox", "1,2,3,4"]);
            args.scale = scale;
            let mut editor = test_editor(&bbox);
            let mut s = passage();
            for n in &mut s.nodes {
                if n.z == 33 {
                    n.z = 31;
                }
            }
            let s = prepare(s, track(), scale);
            for x in 18..=30 {
                editor.register_road_surface_y(x, 30, 2);
                editor.set_block_absolute(CYAN_TERRACOTTA, x, 2, 30, None, None);
            }
            assert!(draw(&mut editor, &s, &roads, &FloodFillCache::new(), &args));
            let deck = 2 + ((5.0 * scale).round() as i32).max(4);
            for x in 18..=30 {
                assert_eq!(editor.get_block_absolute(x, 2, 30), Some(CYAN_TERRACOTTA));
                for z in [30, 31] {
                    assert!((3..deck).all(|y| !editor.block_exists_absolute(x, y, z)));
                    assert_eq!(
                        editor.get_block_absolute(x, deck, z),
                        Some(LIGHT_GRAY_CONCRETE)
                    );
                }
            }
            assert_eq!(editor.support_columns().len(), 2);
            assert!(editor
                .support_columns()
                .iter()
                .all(|&((x, z), _)| !roads.contains(x, z)));
        }
    }

    #[test]
    fn no_safe_foot_leaves_no_floating_structure() {
        let bbox = XZBBox::rect_from_min_max(0, 0, 70, 70).unwrap();
        let roads = bitmap_with_rect(&bbox, 0, 0, 70, 70);
        let mut editor = test_editor(&bbox);
        let s = prepare(passage(), track(), 1.0);
        let args = Args::parse_from(["arnis", "--bbox", "1,2,3,4"]);
        assert!(draw(&mut editor, &s, &roads, &FloodFillCache::new(), &args));
        assert!(editor.support_columns().is_empty());
        assert!((1..=12).all(|y| !editor.block_exists_absolute(10, y, 30)));
    }
}
