//! Grading for mapped, open pedestrian surfaces. Keep the terrain model
//! untouched: only the paving uses the same local overrides as roads.
use super::highways::is_surface_car_park;
use crate::args::Args;
use crate::floodfill_cache::FloodFillCache;
use crate::osm_parser::ProcessedWay;
use crate::world_editor::WorldEditor;

type Cell = (i32, i32);
const SIDES: [Cell; 4] = [(1, 0), (-1, 0), (0, 1), (0, -1)];

pub(super) fn at_grade(way: &ProcessedWay) -> bool {
    let tags = &way.tags;
    ![
        "bridge",
        "tunnel",
        "ford",
        "covered",
        "indoor",
        "embankment",
        "cutting",
    ]
    .iter()
    .any(|k| tags.get(*k).is_some_and(|v| v != "no"))
        && !["incline", "building", "building:part", "steps", "ele"]
            .iter()
            .any(|k| tags.contains_key(*k))
        && ["level", "layer"]
            .iter()
            .all(|k| tags.get(*k).is_none_or(|v| v == "0"))
}

/// The middle of a gently sloping paved site forms a broad landing. A
/// local cut or fill of at most one block leaves the overall gradient intact.
/// Read the full ring in every tile, even when only a corner is written here.
pub(super) fn terrace(
    editor: &mut WorldEditor,
    way: &ProcessedWay,
    cache: &FloodFillCache,
    args: &Args,
) {
    let tag = |key: &str| way.tags.get(key).map(String::as_str);
    let plaza = tag("place") == Some("square")
        || (tag("highway") == Some("pedestrian") && tag("area") == Some("yes"));
    let parking =
        is_surface_car_park(&way.tags) && matches!(tag("parking"), None | Some("surface"));
    let bus = tag("amenity") == Some("bus_station");
    if !(plaza || parking || bus)
        || !at_grade(way)
        || way.nodes.len() < 4
        || tag("area") == Some("no")
        || matches!(
            tag("surface"),
            Some("grass" | "sand" | "dirt" | "ground" | "unpaved" | "earth" | "mud")
        )
        || !args.terrain()
        || args.one_world
        || args.scale < 0.7
    {
        return;
    }
    let start = &way.nodes[0];
    let last = way.nodes.last().unwrap();
    if (start.x, start.z) != (last.x, last.z)
        || way
            .nodes
            .iter()
            .any(|p| p.x.abs_diff(start.x) > 256 || p.z.abs_diff(start.z) > 256)
    {
        return;
    }
    let cells = cache.get_or_compute(way, args.timeout.as_ref());
    if !(100..=24_000).contains(&cells.len()) {
        return;
    }
    let mut heights: Vec<i32> = cells
        .iter()
        .filter_map(|&(x, z)| editor.terrain_level(x, z))
        .collect();
    if heights.len() != cells.len() {
        return;
    }
    let middle = heights.len() / 2;
    let (_, mid, _) = heights.select_nth_unstable(middle);
    let target = *mid;
    // Leave steep or naturally split sites alone. A street running
    // lengthwise through a slope is not a level terrace.
    if heights.iter().filter(|&&y| y.abs_diff(target) > 2).count() > heights.len() / 10 {
        return;
    }
    let protected = |e: &WorldEditor, x, z| {
        e.on_wall_footprint(x, z)
            || e.on_carriageway(x, z)
            || e.on_sunk_street(x, z)
            || e.on_rail_bed(x, z)
            || e.water_at(x, z)
            || e.at_skylight(x, z)
            || e.nested_area_owns(x, z)
    };
    for &(x, z) in cells.iter() {
        if !editor.in_bounds(x, z)
            || editor.surface_override(x, z).is_some()
            || protected(editor, x, z)
        {
            continue;
        }
        let y = editor.get_ground_level(x, z);
        if y == target {
            continue;
        }
        let proposed = y + (target - y).signum();
        // Keep the rim at buildings, roads, planting and water. Refuse a
        // new two-block ledge, including at the boundary of the polygon.
        if SIDES.iter().all(|&(dx, dz)| {
            let (a, b) = (x + dx, z + dz);
            !protected(editor, a, b)
                && editor
                    .surface_override(a, b)
                    .is_none_or(|h| h.abs_diff(proposed) <= 1)
                && editor
                    .terrain_level(a, b)
                    .is_some_and(|h| h.abs_diff(proposed) <= 1)
        }) {
            editor.register_road_surface_y(x, z, proposed);
        }
    }
}

/// A path along a narrow strip between two ponds. Require actual water
/// polygons on opposite sides and dry land at the centre, never infer a
/// crossing from a coarse land-cover pixel or lift a bridge or ford.
pub(super) fn pond_walk(
    editor: &WorldEditor,
    way: &ProcessedWay,
    cells: &[Cell],
    half_width: i32,
    smooth: &mut [f64],
) {
    if !matches!(
        way.tags.get("highway").map(String::as_str),
        Some("path" | "footway")
    ) || half_width > 3
        || !at_grade(way)
        || cells.len() < 7
        || way.tags.contains_key("crossing")
        || way.tags.contains_key("footway")
    {
        return;
    }
    let reach = half_width + 2;
    let mut run = 0;
    let mut previous = None;
    for (i, &(x, z)) in cells.iter().enumerate() {
        let bank = || {
            let (a, b) = cells[i.saturating_sub(2)];
            let (c, d) = cells[(i + 2).min(cells.len() - 1)];
            let (u, v) = ((b - d).signum(), (c - a).signum());
            if (u, v) == (0, 0) || editor.in_water_polygon(x, z) {
                return None;
            }
            let edge = |side: i32| {
                (1..=reach).find_map(|k| {
                    let (px, pz) = (x + k * u * side, z + k * v * side);
                    editor
                        .in_water_polygon(px, pz)
                        .then(|| editor.get_water_level(px, pz))
                })
            };
            let y = edge(-1)?;
            if edge(1)? != y
                || editor.terrain_level(x, z)? != y
                || editor.on_carriageway(x, z)
                || editor.on_rail_bed(x, z)
                || editor.on_wall_footprint(x, z)
            {
                return None;
            }
            // A whole stretch must be near water level to lift it.
            ((smooth[i] - f64::from(y)).abs() <= 0.4).then_some(y)
        };
        let level = bank();
        if previous != level {
            run = 0;
            previous = level;
        }
        if let Some(level) = level {
            run += 1;
            // Do not turn two stray edge samples into a hump.
            if run >= 4 {
                let first = if run == 4 { i - 3 } else { i };
                smooth[first..=i].fill(f64::from(level + 1));
            }
        }
    }
}

pub(super) fn bank_edge(editor: &WorldEditor, x: i32, z: i32, y: i32) -> bool {
    editor.terrain_level(x, z) == Some(y - 1)
        && !editor.in_water_polygon(x, z)
        && SIDES
            .iter()
            .any(|&(dx, dz)| editor.in_water_polygon(x + dx, z + dz))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::coordinate_system::cartesian::XZBBox;
    use crate::element_processing::building_test_support::{
        bitmap_with_rect, rect_way, test_editor,
    };
    use crate::ground::Ground;
    use clap::Parser;
    use std::sync::Arc;

    fn site(area: &XZBBox) -> WorldEditor<'_> {
        let mut editor = test_editor(area);
        editor.set_ground(Arc::new(Ground::new_elevation_test(
            vec![(0..41).map(|x| (x / 14) as f32).collect(); 41],
            41,
            41,
        )));
        editor
    }

    #[test]
    fn paving_meets_its_edges_and_leaves_walls_and_traffic_alone() {
        let area = XZBBox::rect_from_min_max(0, 0, 40, 40).unwrap();
        let mut editor = site(&area);
        let args = Args::parse_from(["arnis", "--bbox", "1,2,3,4"]);
        let way = rect_way(
            3,
            3,
            3,
            37,
            37,
            &[("highway", "pedestrian"), ("area", "yes")],
        );
        editor.set_carriageway(Arc::new(bitmap_with_rect(&area, 5, 4, 9, 10)));
        editor.set_wall_footprints(Arc::new(bitmap_with_rect(&area, 30, 4, 35, 10)));
        editor.set_skylights(Arc::new([(8, 30)].into_iter().collect()));
        terrace(&mut editor, &way, &FloodFillCache::new(), &args);
        for x in 6..=34 {
            assert_eq!(editor.get_ground_level(x, 20), 1);
        }
        assert_eq!(editor.get_ground_level(7, 7), 0);
        assert_eq!(editor.get_ground_level(33, 8), 2);
        assert_eq!(editor.get_ground_level(8, 30), 0);
        for x in 0..40 {
            assert!(
                editor
                    .get_ground_level(x, 20)
                    .abs_diff(editor.get_ground_level(x + 1, 20))
                    <= 1
            );
        }
    }

    #[test]
    fn no_grading_a_slope_label_a_deck_or_a_buried_car_park() {
        let area = XZBBox::rect_from_min_max(0, 0, 40, 40).unwrap();
        let args = Args::parse_from(["arnis", "--bbox", "1,2,3,4"]);
        for tags in [
            [("place", "square"), ("incline", "4%")],
            [("place", "square"), ("bridge", "yes")],
            [("amenity", "parking"), ("parking", "underground")],
        ] {
            let mut editor = site(&area);
            let way = rect_way(3, 3, 3, 37, 37, &tags);
            terrace(&mut editor, &way, &FloodFillCache::new(), &args);
            assert!(editor.surface_override(8, 20).is_none());
        }
    }

    #[test]
    fn only_a_dry_strip_between_two_mapped_ponds_is_lifted() {
        let area = XZBBox::rect_from_min_max(0, 0, 40, 40).unwrap();
        let mut editor = site(&area);
        let mut wet = bitmap_with_rect(&area, 3, 1, 7, 39);
        let cells: Vec<_> = (3..38).map(|z| (9, z)).collect();
        let mut way = rect_way(3, 9, 3, 9, 37, &[("highway", "path")]);
        let profile = |e: &WorldEditor, w: &ProcessedWay| {
            let mut y = vec![0.; cells.len()];
            pond_walk(e, w, &cells, 1, &mut y);
            y
        };
        editor.set_water_areas(Arc::new(wet.clone()));
        assert!(profile(&editor, &way).iter().all(|&y| y == 0.));
        for z in 8..=30 {
            wet.set(11, z);
        }
        wet.set(9, 17);
        editor.set_water_areas(Arc::new(wet));
        let y = profile(&editor, &way);
        assert_eq!(y[10], 1.);
        assert_eq!(y[14], 0.);
        assert_eq!(y[31], 0.);
        // The next three cells beside the pond are too short on their own.
        // A drop in the profile breaks the run even where both banks continue.
        let mut uneven = vec![0.; cells.len()];
        uneven[8] = -1.;
        pond_walk(&editor, &way, &cells, 1, &mut uneven);
        assert_eq!(&uneven[5..9], &[0., 0., 0., -1.]);
        assert_eq!(uneven[9], 1.);
        way.tags.insert("ford".into(), "yes".into());
        assert!(profile(&editor, &way).iter().all(|&y| y == 0.));
    }
}
