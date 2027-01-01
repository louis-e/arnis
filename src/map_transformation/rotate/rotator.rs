use super::Operator;
use crate::coordinate_system::cartesian::{XZBBox, XZBBoxRect, XZPoint, XZPolygon};
use crate::elevation::MAX_ELEVATION_GRID_DIM;
use crate::ground::{Ground, RotationMask};
use crate::land_cover::LC_WATER;
use crate::osm_parser::ProcessedElement;
use rayon::prelude::*;
use serde::Deserialize;
use std::collections::HashMap;
use std::sync::Arc;

/// Rotates the entire map (elements, bounding box, elevation) by a given angle
/// around the center of the current bounding box.
#[derive(Debug, Deserialize, PartialEq)]
pub struct Rotator {
    /// Clockwise rotation angle in degrees (as seen on a map)
    pub angle_degrees: f64,
}

impl Operator for Rotator {
    fn operate(
        &self,
        elements: &mut Vec<ProcessedElement>,
        xzbbox: &mut XZBBox,
        ground: &mut Ground,
    ) {
        if let Err(e) = rotate_world(self.angle_degrees, elements, xzbbox, ground) {
            eprintln!("Rotation failed: {e}");
        }
    }

    fn repr(&self) -> String {
        format!("rotate {}°", self.angle_degrees)
    }
}

/// Create a Rotator from JSON config
pub fn rotator_from_json(config: &serde_json::Value) -> Result<Box<dyn Operator>, String> {
    let result: Result<Box<Rotator>, _> = serde_json::from_value(config.clone())
        .map(Box::new)
        .map_err(|e| e.to_string());
    result
        .map(|o| o as Box<dyn Operator>)
        .map_err(|e| format!("Rotator config format error:\n{e}"))
}

/// Tag keys holding an absolute compass bearing, which must turn with the map:
/// the mapped roof direction and the one the laser saw. Excludes `roof:orientation`,
/// and `direction`, which turns only where `faces_a_bearing` says so.
const BEARING_TAGS: [&str; 2] = ["roof:direction", crate::survey::roofs::DIRECTION_HINT];

/// Parses a 16-point abbreviation, cardinal name or degrees into degrees from north.
pub(crate) fn compass_bearing_degrees(value: &str) -> Option<f64> {
    let deg = match value.trim().to_ascii_lowercase().as_str() {
        "n" | "north" => 0.0,
        "nne" => 22.5,
        "ne" => 45.0,
        "ene" => 67.5,
        "e" | "east" => 90.0,
        "ese" => 112.5,
        "se" => 135.0,
        "sse" => 157.5,
        "s" | "south" => 180.0,
        "ssw" => 202.5,
        "sw" => 225.0,
        "wsw" => 247.5,
        "w" | "west" => 270.0,
        "wnw" => 292.5,
        "nw" => 315.0,
        "nnw" => 337.5,
        other => other.parse::<f64>().ok()?,
    };
    deg.is_finite().then_some(deg)
}

/// Whether an element's `direction` is a bearing read as mapped, so it turns with the map.
fn faces_a_bearing(tags: &HashMap<String, String>) -> bool {
    tags.get("amenity").is_some_and(|v| v == "bench") && tags.contains_key("direction")
}

/// Turns bearing tags with the map. Positive is clockwise for both, so the angle adds.
fn rotate_bearing_tags(tags: &mut HashMap<String, String>, angle_degrees: f64) {
    let faces = faces_a_bearing(tags).then_some("direction");
    for key in BEARING_TAGS.into_iter().chain(faces) {
        if let Some(value) = tags.get_mut(key) {
            if let Some(deg) = compass_bearing_degrees(value) {
                // Whole degrees suffice; the consumer rounds to a cardinal anyway.
                let turned = (deg + angle_degrees).rem_euclid(360.0).round() as i64 % 360;
                *value = turned.to_string();
            }
        }
    }
}

/// Apply rotation to all world data: elements, bounding box, and ground/elevation.
pub fn rotate_world(
    angle_degrees: f64,
    elements: &mut [ProcessedElement],
    xzbbox: &mut XZBBox,
    ground: &mut Ground,
) -> Result<(), String> {
    rotate_world_onto(angle_degrees, elements, xzbbox, ground, None)
}

/// `rotate_world` with the area after the turn given: the ground is laid onto `onto` alone.
pub fn rotate_world_onto(
    angle_degrees: f64,
    elements: &mut [ProcessedElement],
    xzbbox: &mut XZBBox,
    ground: &mut Ground,
    onto: Option<XZBBoxRect>,
) -> Result<(), String> {
    if angle_degrees.abs() < f64::EPSILON {
        return Ok(()); // No rotation needed
    }

    // Negate: the user-facing convention is positive = clockwise on the map,
    // but the internal XZ rotation formula is counterclockwise.
    let rad = (-angle_degrees).to_radians();
    let sin_r = rad.sin();
    let cos_r = rad.cos();

    // Center of rotation = center of current bounding box
    let cx = (xzbbox.min_x() + xzbbox.max_x()) as f64 / 2.0;
    let cz = (xzbbox.min_z() + xzbbox.max_z()) as f64 / 2.0;

    // Store the original bbox extents for the rotation mask and elevation sampling
    let orig_min_x = xzbbox.min_x();
    let orig_max_x = xzbbox.max_x();
    let orig_min_z = xzbbox.min_z();
    let orig_max_z = xzbbox.max_z();
    let orig_width = (orig_max_x - orig_min_x + 1) as usize;
    let orig_height = (orig_max_z - orig_min_z + 1) as usize;

    // --- 1. Compute new axis-aligned bounding box after rotation ---
    let corners = [
        (xzbbox.min_x() as f64, xzbbox.min_z() as f64),
        (xzbbox.min_x() as f64, xzbbox.max_z() as f64),
        (xzbbox.max_x() as f64, xzbbox.min_z() as f64),
        (xzbbox.max_x() as f64, xzbbox.max_z() as f64),
    ];

    let mut rotated_xs = Vec::with_capacity(4);
    let mut rotated_zs = Vec::with_capacity(4);
    for &(x, z) in &corners {
        let (rx, rz) = rotate_point(x, z, cx, cz, sin_r, cos_r);
        rotated_xs.push(rx);
        rotated_zs.push(rz);
    }

    let new_min_x = rotated_xs
        .iter()
        .cloned()
        .fold(f64::INFINITY, f64::min)
        .floor() as i32;
    let new_max_x = rotated_xs
        .iter()
        .cloned()
        .fold(f64::NEG_INFINITY, f64::max)
        .ceil() as i32;
    let new_min_z = rotated_zs
        .iter()
        .cloned()
        .fold(f64::INFINITY, f64::min)
        .floor() as i32;
    let new_max_z = rotated_zs
        .iter()
        .cloned()
        .fold(f64::NEG_INFINITY, f64::max)
        .ceil() as i32;

    // Turned about block centres, as nodes (rounded corners) and the ground (rounded back) are.
    // A plain rectangle becomes its own outline, so buildings that run past the area's edge are
    // cut there and not left standing in the corners of the turned square.
    let turn = |(x, z): (f64, f64)| {
        let (rx, rz) = rotate_point(x - 0.5, z - 0.5, cx, cz, sin_r, cos_r);
        (rx + 0.5, rz + 0.5)
    };
    let edges = vec![vec![vec![
        (orig_min_x as f64, orig_min_z as f64),
        (orig_max_x as f64 + 1.0, orig_min_z as f64),
        (orig_max_x as f64 + 1.0, orig_max_z as f64 + 1.0),
        (orig_min_x as f64, orig_max_z as f64 + 1.0),
        (orig_min_x as f64, orig_min_z as f64),
    ]]];
    let polygons: Vec<XZPolygon> = xzbbox.outline().map_or(edges, |s| s.polygons().to_vec());
    let outline: Option<Vec<XZPolygon>> = Some(
        polygons
            .iter()
            .map(|rings| {
                rings
                    .iter()
                    .map(|ring| ring.iter().map(|&p| turn(p)).collect())
                    .collect()
            })
            .collect(),
    );
    let rect = XZBBox::Rect(match onto {
        Some(rect) => rect,
        None => XZBBoxRect::new(
            XZPoint {
                x: new_min_x,
                z: new_min_z,
            },
            XZPoint {
                x: new_max_x,
                z: new_max_z,
            },
        )?,
    });
    *xzbbox = match outline {
        Some(polygons) => rect.with_outline(polygons)?,
        None => rect,
    };

    // --- 2. Rotate all elements ---
    for elem in elements.iter_mut() {
        match elem {
            ProcessedElement::Node(node) => {
                let (rx, rz) = rotate_point(node.x as f64, node.z as f64, cx, cz, sin_r, cos_r);
                node.x = rx.round() as i32;
                node.z = rz.round() as i32;
                // A mutable borrow would unshare the node's tags, so only for a bearing to turn.
                if BEARING_TAGS.iter().any(|key| node.tags.contains_key(*key))
                    || faces_a_bearing(&node.tags)
                {
                    rotate_bearing_tags(&mut node.tags, angle_degrees);
                }
            }
            ProcessedElement::Way(way) => {
                for node in way.nodes.iter_mut() {
                    let (rx, rz) = rotate_point(node.x as f64, node.z as f64, cx, cz, sin_r, cos_r);
                    node.x = rx.round() as i32;
                    node.z = rz.round() as i32;
                }
                rotate_bearing_tags(&mut way.tags, angle_degrees);
            }
            ProcessedElement::Relation(rel) => {
                for member in rel.members.iter_mut() {
                    let way = Arc::make_mut(&mut member.way);
                    for node in way.nodes.iter_mut() {
                        let (rx, rz) =
                            rotate_point(node.x as f64, node.z as f64, cx, cz, sin_r, cos_r);
                        node.x = rx.round() as i32;
                        node.z = rz.round() as i32;
                    }
                    rotate_bearing_tags(&mut way.tags, angle_degrees);
                }
                rotate_bearing_tags(&mut rel.tags, angle_degrees);
            }
        }
    }

    // --- 3. Rotate elevation and land-cover data ---
    rotate_ground_data(
        ground,
        xzbbox,
        orig_min_x,
        orig_min_z,
        orig_width,
        orig_height,
        cx,
        cz,
        sin_r,
        cos_r,
    );

    // --- 4. Set rotation mask so ground generation skips out-of-bounds blocks ---
    ground.set_rotation_mask(RotationMask {
        cx,
        cz,
        neg_sin: -sin_r,
        cos: cos_r,
        orig_min_x,
        orig_max_x,
        orig_min_z,
        orig_max_z,
    });

    Ok(())
}

/// Rotate a single (x, z) point around center (cx, cz).
/// Counterclockwise rotation in the XZ plane.
#[inline]
fn rotate_point(x: f64, z: f64, cx: f64, cz: f64, sin_r: f64, cos_r: f64) -> (f64, f64) {
    let dx = x - cx;
    let dz = z - cz;
    let rx = dx * cos_r + dz * sin_r + cx;
    let rz = -dx * sin_r + dz * cos_r + cz;
    (rx, rz)
}

/// Rotate a single integer (x, z) point by `angle_degrees` around the center of `xzbbox`.
/// Used by CLI and GUI to rotate spawn points to match the rotated world.
pub fn rotate_xz_point(x: i32, z: i32, angle_degrees: f64, xzbbox: &XZBBox) -> (i32, i32) {
    if angle_degrees.abs() < f64::EPSILON {
        return (x, z);
    }
    let rad = (-angle_degrees).to_radians();
    let cx = (xzbbox.min_x() + xzbbox.max_x()) as f64 / 2.0;
    let cz = (xzbbox.min_z() + xzbbox.max_z()) as f64 / 2.0;
    let (rx, rz) = rotate_point(x as f64, z as f64, cx, cz, rad.sin(), rad.cos());
    (rx.round() as i32, rz.round() as i32)
}

/// `rotate_xz_point` before rounding.
pub fn rotate_xz_f64(x: f64, z: f64, angle_degrees: f64, xzbbox: &XZBBox) -> (f64, f64) {
    if angle_degrees.abs() < f64::EPSILON {
        return (x, z);
    }
    let rad = (-angle_degrees).to_radians();
    let cx = (xzbbox.min_x() + xzbbox.max_x()) as f64 / 2.0;
    let cz = (xzbbox.min_z() + xzbbox.max_z()) as f64 / 2.0;
    rotate_point(x, z, cx, cz, rad.sin(), rad.cos())
}

/// Rotate elevation grid and land-cover data, applying Laplacian smoothing to
/// reduce jagged edges from coordinate discretization during rotation.
#[allow(clippy::too_many_arguments)]
fn rotate_ground_data(
    ground: &mut Ground,
    xzbbox: &XZBBox,
    orig_min_x: i32,
    orig_min_z: i32,
    orig_width: usize,
    orig_height: usize,
    cx: f64,
    cz: f64,
    sin_r: f64,
    cos_r: f64,
) {
    let new_world_w = (xzbbox.max_x() - xzbbox.min_x() + 1) as usize;
    let new_world_h = (xzbbox.max_z() - xzbbox.min_z() + 1) as usize;

    if let Some(map) = ground.ecoregion_map() {
        let rotated = map.resample(new_world_w, new_world_h, |x, z| {
            let (wx, wz) = ((xzbbox.min_x() + x) as f64, (xzbbox.min_z() + z) as f64);
            let (ox, oz) = rotate_point(wx, wz, cx, cz, -sin_r, cos_r);
            (
                ox.round() as i32 - orig_min_x,
                oz.round() as i32 - orig_min_z,
            )
        });
        ground.set_ecoregion_map(rotated);
    }

    // Nothing to rotate without elevation, land cover or canopy; bail before cloning.
    // Flat land-cover mode still needs its grid rotated so the sea stays aligned.
    if !ground.elevation_enabled
        && !ground.has_land_cover()
        && !ground.has_canopy()
        && !ground.has_laser()
    {
        return;
    }

    // Cap the rotation grid using the same constant as elevation
    // fetching (`crate::elevation::MAX_ELEVATION_GRID_DIM`). Having two
    // local copies of the number would let them silently drift, so we
    // import the shared source of truth — if you tune one, the other
    // follows.
    let new_w = new_world_w.min(MAX_ELEVATION_GRID_DIM);
    let new_h = new_world_h.min(MAX_ELEVATION_GRID_DIM);

    // The unturned column a grid cell samples, relative to the original corner, and whether
    // it lies in the original area. Recomputed where needed rather than kept as a grid.
    let neg_sin_r = -sin_r;
    let source = |x_idx: usize, z_idx: usize| {
        let world_x = xzbbox.min_x()
            + (x_idx as f64 / (new_w - 1).max(1) as f64 * (new_world_w - 1) as f64).round() as i32;
        let world_z = xzbbox.min_z()
            + (z_idx as f64 / (new_h - 1).max(1) as f64 * (new_world_h - 1) as f64).round() as i32;
        let (orig_x, orig_z) =
            rotate_point(world_x as f64, world_z as f64, cx, cz, neg_sin_r, cos_r);
        let rel_x = orig_x.round() as i32 - orig_min_x;
        let rel_z = orig_z.round() as i32 - orig_min_z;
        let inside = rel_x >= 0
            && rel_z >= 0
            && (rel_x as usize) < orig_width
            && (rel_z as usize) < orig_height;
        (XZPoint::new(rel_x, rel_z), inside)
    };

    // Read straight from the ground being replaced: a copy of it would double the peak memory
    // of a large area.
    let original: &Ground = ground;
    let elevation_enabled = original.elevation_enabled;
    let has_land_cover = original.has_land_cover();
    struct Row {
        heights: Vec<f32>,
        cover: Vec<u8>,
        water: Vec<u8>,
        inland: Vec<u32>,
    }
    let rows: Vec<Row> = (0..new_h)
        .into_par_iter()
        .map(|z_idx| {
            let width = |on: bool| if on { new_w } else { 0 };
            let mut row = Row {
                heights: Vec::with_capacity(width(elevation_enabled)),
                cover: Vec::with_capacity(width(has_land_cover)),
                water: Vec::with_capacity(width(has_land_cover)),
                inland: Vec::new(),
            };
            for x_idx in 0..new_w {
                let (coord, _) = source(x_idx, z_idx);
                if elevation_enabled {
                    row.heights.push(original.level(coord) as f32);
                }
                if has_land_cover {
                    row.cover.push(original.cover_class(coord));
                    row.water.push(original.water_distance(coord));
                    if original.inland_water_mapped(coord) {
                        row.inland.push(x_idx as u32);
                    }
                }
            }
            row
        })
        .collect();
    // Canopy shares the land-cover grid. The laser survey is nearest cell with nothing past the
    // original area: its lawns, paving and hedges have to stay under the roads and gardens they
    // were measured with.
    let new_canopy: Option<Vec<u8>> = original.has_canopy().then(|| {
        let mut grid = vec![0u8; new_w * new_h];
        grid.par_chunks_mut(new_w)
            .enumerate()
            .for_each(|(z_idx, out)| {
                for (x_idx, cell) in out.iter_mut().enumerate() {
                    *cell = original
                        .canopy_height_m(source(x_idx, z_idx).0)
                        .unwrap_or(crate::canopy::CANOPY_NODATA);
                }
            });
        grid
    });
    let new_survey: Option<Vec<[u8; 5]>> = original.has_laser().then(|| {
        let mut grid = vec![[0u8; 5]; new_w * new_h];
        grid.par_chunks_mut(new_w)
            .enumerate()
            .for_each(|(z_idx, out)| {
                for (x_idx, cell) in out.iter_mut().enumerate() {
                    let (coord, inside) = source(x_idx, z_idx);
                    if inside {
                        *cell = original.survey_raw(coord).unwrap_or([0; 5]);
                    }
                }
            });
        grid
    });

    let mut new_heights: Vec<Vec<f32>> =
        Vec::with_capacity(if elevation_enabled { new_h } else { 0 });
    let mut new_cover: Option<Vec<Vec<u8>>> = has_land_cover.then(|| Vec::with_capacity(new_h));
    let mut new_water: Option<Vec<Vec<u8>>> = has_land_cover.then(|| Vec::with_capacity(new_h));
    let mut new_inland = if has_land_cover {
        crate::land_cover::InlandWater::new(new_w, new_h)
    } else {
        crate::land_cover::InlandWater::default()
    };
    for (z_idx, row) in rows.into_iter().enumerate() {
        if elevation_enabled {
            new_heights.push(row.heights);
        }
        if let (Some(cover), Some(water)) = (new_cover.as_mut(), new_water.as_mut()) {
            cover.push(row.cover);
            water.push(row.water);
            for x_idx in row.inland {
                new_inland.set(x_idx as usize, z_idx);
            }
        }
    }

    // Apply Laplacian smoothing (3 iterations) to reduce jagged edges
    // from coordinate discretization during rotation. Skip cells that are
    // LC_WATER or that touch an LC_WATER neighbor — the water surface was
    // flattened (by apply_land_cover_repair pre-rotation) and smoothing
    // across that boundary would lift the water toward adjacent land
    // heights and drag the shore down toward the water, creating a 1-3 m
    // rounded rim at every rotated coastline.
    // Each pass reads the previous pass's values; two saved rows stand in for a copy of the grid.
    let water_at = |z: usize, x: usize| {
        new_cover
            .as_ref()
            .is_some_and(|cover| cover[z][x] == LC_WATER)
    };
    if elevation_enabled && new_w >= 3 && new_h >= 3 {
        let mut above = vec![0f32; new_w];
        let mut here = vec![0f32; new_w];
        for _ in 0..3 {
            above.copy_from_slice(&new_heights[0]);
            for z_idx in 1..new_h - 1 {
                here.copy_from_slice(&new_heights[z_idx]);
                for x_idx in 1..new_w - 1 {
                    if !source(x_idx, z_idx).1
                        || water_at(z_idx, x_idx)
                        || water_at(z_idx - 1, x_idx)
                        || water_at(z_idx + 1, x_idx)
                        || water_at(z_idx, x_idx - 1)
                        || water_at(z_idx, x_idx + 1)
                    {
                        continue;
                    }
                    let avg = (above[x_idx]
                        + new_heights[z_idx + 1][x_idx]
                        + here[x_idx - 1]
                        + here[x_idx + 1])
                        / 4.0;
                    // Blend: 70% original + 30% neighbor average
                    new_heights[z_idx][x_idx] = 0.7 * here[x_idx] + 0.3 * avg;
                }
                std::mem::swap(&mut above, &mut here);
            }
        }
    }

    // Update ground with rotated elevation (grid may be smaller than world)
    ground.set_elevation_data(new_heights, new_w, new_h, new_world_w, new_world_h);

    // Keep the flat-mode world dims in sync; set_elevation_data is a no-op without elevation data.
    ground.set_world_dims(new_world_w, new_world_h);

    // Update land cover with rotated data
    if let (Some(cover_grid), Some(water_dist)) = (new_cover, new_water) {
        ground.set_land_cover_data(cover_grid, water_dist, new_inland, new_w, new_h);
    }
    if let Some(canopy_grid) = new_canopy {
        ground.set_canopy_data(canopy_grid, new_w, new_h);
    }
    if let Some(survey) = new_survey {
        ground.rotate_survey(survey, new_w, new_h);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A hedge the laser measured turns with the map, so it stays where the
    /// garden it was measured in went.
    #[test]
    fn the_laser_survey_turns_with_the_map() {
        let (w, h) = (20usize, 20usize);
        let mut cells = vec![[0u8; 5]; w * h];
        cells[3 * w + 2] = [crate::survey::classify::HEDGE, 10, 0, 0, 0];
        let features = crate::survey::Features {
            garden: true,
            trees: false,
            heights: false,
            roofs: false,
        };
        let mut ground = Ground::new_flat(0);
        ground.set_world_dims(w, h);
        ground.set_survey(Some(crate::survey::SurveyData::from_cells(
            cells, w, h, features,
        )));
        let mut xzbbox = XZBBox::rect_from_xz_lengths(19.0, 19.0).unwrap();
        rotate_world(90.0, &mut Vec::new(), &mut xzbbox, &mut ground).unwrap();
        let (x0, z0) = (xzbbox.min_x(), xzbbox.min_z());
        let mut hedges = Vec::new();
        for z in z0..=xzbbox.max_z() {
            for x in x0..=xzbbox.max_x() {
                if ground
                    .survey_cell(XZPoint::new(x - x0, z - z0))
                    .is_some_and(|c| c.kind == crate::survey::Kind::Hedge)
                {
                    hedges.push((x, z));
                }
            }
        }
        // A quarter turn about (9.5, 9.5) takes (2, 3) to (16, 2) or (3, 17).
        assert!(!hedges.is_empty());
        assert!(
            hedges.iter().all(|&(x, z)| {
                ((x - 16).abs() <= 1 && (z - 2).abs() <= 1)
                    || ((x - 3).abs() <= 1 && (z - 17).abs() <= 1)
            }),
            "{hedges:?}"
        );
    }

    // A skillion sheds toward a compass bearing, so rotation must carry it along.
    #[test]
    fn bearing_tags_turn_with_the_map() {
        use crate::osm_parser::{ProcessedNode, ProcessedWay};

        let way = |dir: &str| {
            let mut tags = HashMap::new();
            tags.insert("building".to_string(), "house".to_string());
            tags.insert("roof:direction".to_string(), dir.to_string());
            tags.insert(
                crate::survey::roofs::DIRECTION_HINT.to_string(),
                dir.to_string(),
            );
            tags.insert("roof:orientation".to_string(), "along".to_string());
            ProcessedElement::Way(ProcessedWay {
                id: 1,
                nodes: vec![ProcessedNode {
                    id: 1,
                    tags: Default::default(),
                    x: 10,
                    z: 10,
                }],
                tags,
            })
        };

        // (input bearing, rotation, expected bearing)
        let cases = [
            ("north", 90.0, "90"),
            ("0", 90.0, "90"),
            ("270", 180.0, "90"),
            ("SE", -45.0, "90"),
            ("45", -90.0, "315"),
            ("350", 45.0, "35"),
        ];

        for (input, angle, expected) in cases {
            let mut elements = vec![way(input)];
            let mut xzbbox = XZBBox::rect_from_xz_lengths(100.0, 100.0).unwrap();
            let mut ground = Ground::new_flat(-62);
            rotate_world(angle, &mut elements, &mut xzbbox, &mut ground).unwrap();

            let ProcessedElement::Way(w) = &elements[0] else {
                panic!("element kind changed");
            };
            assert_eq!(
                w.tags.get("roof:direction").map(String::as_str),
                Some(expected),
                "roof:direction {input:?} rotated by {angle}"
            );
            // The ridge the laser saw turns the same way.
            assert_eq!(
                w.tags
                    .get(crate::survey::roofs::DIRECTION_HINT)
                    .map(String::as_str),
                Some(expected),
                "measured roof direction {input:?} rotated by {angle}"
            );
            // Footprint-relative values must not be touched.
            assert_eq!(
                w.tags.get("roof:orientation").map(String::as_str),
                Some("along"),
                "roof:orientation is relative to the footprint, not the compass"
            );
        }
    }

    #[test]
    fn a_lone_node_turns_its_bearing_too() {
        use crate::osm_parser::ProcessedNode;

        let node = |tags: &[(&str, &str)]| {
            ProcessedElement::Node(ProcessedNode {
                id: 1,
                tags: tags
                    .iter()
                    .map(|(k, v)| (k.to_string(), v.to_string()))
                    .collect(),
                x: 10,
                z: 10,
            })
        };
        let mut elements = vec![
            node(&[("roof:direction", "350")]),
            node(&[("direction", "350")]),
            node(&[]),
            node(&[("amenity", "bench"), ("direction", "NW")]),
        ];
        let mut xzbbox = XZBBox::rect_from_xz_lengths(100.0, 100.0).unwrap();
        let mut ground = Ground::new_flat(-62);
        rotate_world(45.0, &mut elements, &mut xzbbox, &mut ground).unwrap();

        let tag = |i: usize, key: &str| match &elements[i] {
            ProcessedElement::Node(n) => n.tags.get(key).cloned(),
            _ => panic!("element kind changed"),
        };
        assert_eq!(tag(0, "roof:direction").as_deref(), Some("35"));
        assert_eq!(tag(1, "direction").as_deref(), Some("350"));
        assert_eq!(tag(2, "roof:direction"), None);
        assert_eq!(tag(3, "direction").as_deref(), Some("0"), "a bench");
    }

    // An unparseable bearing is left alone so the consumer's fallback still runs.
    #[test]
    fn unparseable_bearing_is_left_alone() {
        assert_eq!(compass_bearing_degrees("up-ish"), None);
        assert_eq!(compass_bearing_degrees("NaN"), None);
        assert_eq!(compass_bearing_degrees("inf"), None);
        assert_eq!(compass_bearing_degrees(" NNE "), Some(22.5));
        assert_eq!(compass_bearing_degrees("180"), Some(180.0));
    }

    #[test]
    fn test_zero_rotation_is_noop() {
        let mut elements = Vec::new();
        let mut xzbbox = XZBBox::rect_from_xz_lengths(100.0, 100.0).unwrap();
        let mut ground = Ground::new_flat(-62);

        let original_bbox = xzbbox.clone();
        rotate_world(0.0, &mut elements, &mut xzbbox, &mut ground).unwrap();

        assert_eq!(xzbbox.min_x(), original_bbox.min_x());
        assert_eq!(xzbbox.max_x(), original_bbox.max_x());
    }

    // Flat mode with land cover but no elevation must still rotate its grid and resync world dims.
    #[test]
    fn flat_land_cover_rotation_rotates_grid_and_syncs_dims() {
        use crate::land_cover::{LandCoverData, LC_WATER};

        let mut xzbbox = XZBBox::rect_from_xz_lengths(6.0, 2.0).unwrap();
        let w = (xzbbox.max_x() - xzbbox.min_x() + 1) as usize;
        let h = (xzbbox.max_z() - xzbbox.min_z() + 1) as usize;
        // West half water, east half land, with a 1:1 grid-to-world mapping.
        let row = |water: u8, land: u8| {
            (0..w)
                .map(|x| if x < w / 2 { water } else { land })
                .collect::<Vec<u8>>()
        };
        let lc = LandCoverData {
            grid: (0..h).map(|_| row(LC_WATER, 10)).collect(),
            water_distance: (0..h).map(|_| row(1, 0)).collect(),
            water_blend_cache: once_cell::sync::OnceCell::new(),
            beach_tiles: once_cell::sync::OnceCell::new(),
            inland_water: Default::default(),
            width: w,
            height: h,
            cells_per_meter: 1.0,
        };
        let mut ground = Ground::new_flat_land_cover_test(lc, w, h);
        let mut elements = Vec::new();

        rotate_world(90.0, &mut elements, &mut xzbbox, &mut ground).unwrap();

        // set_world_dims kept the stored dims aligned with the enlarged rotated bbox.
        let (ww, wh) = ground.world_dims();
        assert_eq!(ww, (xzbbox.max_x() - xzbbox.min_x() + 1) as usize);
        assert_eq!(wh, (xzbbox.max_z() - xzbbox.min_z() + 1) as usize);

        // The grid was actually rotated (not skipped by the early return): water survives.
        let mut saw_water = false;
        for x in xzbbox.min_x()..=xzbbox.max_x() {
            for z in xzbbox.min_z()..=xzbbox.max_z() {
                if ground.cover_class(XZPoint::new(x - xzbbox.min_x(), z - xzbbox.min_z()))
                    == LC_WATER
                {
                    saw_water = true;
                }
            }
        }
        assert!(
            saw_water,
            "rotated flat land cover should still contain water"
        );
    }

    #[test]
    fn test_rotate_point_90_degrees() {
        let rad = 90.0_f64.to_radians();
        let (rx, rz) = rotate_point(10.0, 0.0, 0.0, 0.0, rad.sin(), rad.cos());
        // 90° CCW: (10, 0) -> (0, -10)
        assert!((rx - 0.0).abs() < 1e-10);
        assert!((rz - (-10.0)).abs() < 1e-10);
    }

    #[test]
    fn test_bbox_expands_on_45deg_rotation() {
        let mut elements = Vec::new();
        let mut xzbbox = XZBBox::rect_from_xz_lengths(100.0, 100.0).unwrap();
        let mut ground = Ground::new_flat(-62);

        let orig_area = xzbbox.bounding_rect().total_blocks();
        rotate_world(45.0, &mut elements, &mut xzbbox, &mut ground).unwrap();
        let new_area = xzbbox.bounding_rect().total_blocks();

        // 45° rotation of a square produces a larger bounding rect
        assert!(new_area > orig_area);
    }

    #[test]
    fn a_turned_rectangle_keeps_its_own_outline() {
        let mut elements = Vec::new();
        let mut xzbbox = XZBBox::rect_from_xz_lengths(100.0, 60.0).unwrap();
        let mut ground = Ground::new_flat(-62);
        let before = xzbbox.bounding_rect().total_blocks();
        rotate_world(30.0, &mut elements, &mut xzbbox, &mut ground).unwrap();
        let rect = xzbbox.bounding_rect();
        let corner = XZPoint::new(rect.min().x, rect.min().z);
        let centre = XZPoint::new(
            (rect.min().x + rect.max().x) / 2,
            (rect.min().z + rect.max().z) / 2,
        );
        assert!(
            !xzbbox.contains(&corner),
            "a corner of the turned square is outside the area"
        );
        assert!(xzbbox.contains(&centre));
        let covered = xzbbox.outline().unwrap().covered_columns() as f64;
        assert!(
            (covered / before as f64 - 1.0).abs() < 0.04,
            "{covered} of {before}"
        );
    }

    #[test]
    fn every_column_of_a_turned_area_has_ground() {
        for angle in [15.0, 30.0, -41.4] {
            let mut xzbbox = XZBBox::rect_from_xz_lengths(100.0, 60.0).unwrap();
            let mut ground = Ground::new_flat(-62);
            rotate_world(angle, &mut Vec::new(), &mut xzbbox, &mut ground).unwrap();
            for x in xzbbox.min_x()..=xzbbox.max_x() {
                for z in xzbbox.min_z()..=xzbbox.max_z() {
                    if xzbbox.contains(&XZPoint::new(x, z)) {
                        assert!(ground.is_in_rotated_bounds(x, z), "({x}, {z}) at {angle}");
                    }
                }
            }
        }
    }

    #[test]
    fn a_drawn_outline_turns_with_the_world() {
        let mut elements = Vec::new();
        // The west part of a 101x101 square, off the block grid as real outlines are.
        let before = XZBBox::rect_from_xz_lengths(100.0, 100.0)
            .unwrap()
            .with_outline(vec![vec![vec![
                (0.3, 0.3),
                (40.3, 0.3),
                (40.3, 99.7),
                (0.3, 99.7),
            ]]])
            .unwrap();
        let mut xzbbox = before.clone();
        let mut ground = Ground::new_flat(-62);
        rotate_world(90.0, &mut elements, &mut xzbbox, &mut ground).unwrap();

        // A quarter turn clockwise on the map takes the west part to the north.
        assert!(xzbbox.contains(&XZPoint::new(50, 5)));
        assert!(!xzbbox.contains(&XZPoint::new(50, 95)));
        // Its columns are exactly where nodes on them land.
        let mut covered = 0;
        for x in 0..=100 {
            for z in 0..=100 {
                if before.contains(&XZPoint::new(x, z)) {
                    covered += 1;
                    let (rx, rz) = rotate_xz_point(x, z, 90.0, &before);
                    assert!(xzbbox.contains(&XZPoint::new(rx, rz)), "({x},{z})");
                }
            }
        }
        assert_eq!(xzbbox.outline().unwrap().covered_columns(), covered);
    }

    // Elevation on, no land cover: the height grid must be rotated, not dropped.
    // Peak memory and time of a turn: ARNIS_ROT_N=8192 /usr/bin/time -l <test binary> --ignored turning_a_big_ground
    #[test]
    #[ignore]
    fn turning_a_big_ground() {
        use crate::land_cover::LandCoverData;
        let n: usize = std::env::var("ARNIS_ROT_N")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(4096);
        let heights: Vec<Vec<f32>> = (0..n)
            .map(|z| (0..n).map(|x| ((x * 7 + z * 3) % 50) as f32).collect())
            .collect();
        let lc = LandCoverData {
            grid: (0..n)
                .map(|z| (0..n).map(|x| ((x + z) % 9) as u8 * 10).collect())
                .collect(),
            water_distance: (0..n).map(|_| vec![0u8; n]).collect(),
            water_blend_cache: once_cell::sync::OnceCell::new(),
            beach_tiles: once_cell::sync::OnceCell::new(),
            inland_water: Default::default(),
            width: n,
            height: n,
            cells_per_meter: 1.0,
        };
        let mut ground = Ground::new_elevation_test(heights, n, n).with_land_cover_test(lc);
        let mut xzbbox = XZBBox::rect_from_xz_lengths((n - 1) as f64, (n - 1) as f64).unwrap();
        let start = std::time::Instant::now();
        rotate_world(30.0, &mut Vec::new(), &mut xzbbox, &mut ground).unwrap();
        eprintln!("turned {n}x{n} in {:.2}s", start.elapsed().as_secs_f64());
    }

    #[test]
    fn elevation_only_rotation_keeps_a_varied_height_grid() {
        let n = 5usize;
        let heights: Vec<Vec<f32>> = (0..n)
            .map(|_| (0..n).map(|x| (x * 4) as f32).collect())
            .collect();
        let mut ground = Ground::new_elevation_test(heights, n, n);
        let mut xzbbox = XZBBox::rect_from_xz_lengths((n - 1) as f64, (n - 1) as f64).unwrap();
        let mut elements = Vec::new();

        rotate_world(90.0, &mut elements, &mut xzbbox, &mut ground).unwrap();

        assert!(
            ground.elevation_enabled,
            "elevation stays enabled through rotation"
        );
        let (mut lo, mut hi) = (i32::MAX, i32::MIN);
        for x in xzbbox.min_x()..=xzbbox.max_x() {
            for z in xzbbox.min_z()..=xzbbox.max_z() {
                let h = ground.level(XZPoint::new(x - xzbbox.min_x(), z - xzbbox.min_z()));
                lo = lo.min(h);
                hi = hi.max(h);
            }
        }
        assert!(hi - lo >= 4, "rotated elevation still varies: {lo}..{hi}");
    }
}
