use super::*;
use crate::block_definitions::{BRICK, GRAY_STAINED_GLASS, STONE_BRICKS};
use crate::osm_parser::ProcessedWay;
use std::collections::HashMap;

/// A box as 8 corners and 12 outward triangles.
fn cuboid(min: [f32; 3], max: [f32; 3]) -> (Vec<[f32; 3]>, Vec<u32>) {
    let c = |i: u32| {
        [
            if i & 1 == 0 { min[0] } else { max[0] },
            if i & 2 == 0 { min[1] } else { max[1] },
            if i & 4 == 0 { min[2] } else { max[2] },
        ]
    };
    let corners = (0..8).map(c).collect();
    let quads = [
        [0, 2, 3, 1],
        [4, 5, 7, 6],
        [0, 1, 5, 4],
        [2, 6, 7, 3],
        [0, 4, 6, 2],
        [1, 3, 7, 5],
    ];
    let tris = quads
        .iter()
        .flat_map(|q| [q[0], q[1], q[2], q[0], q[2], q[3]])
        .collect();
    (corners, tris)
}

/// Material name, sRGB factor, box min, box max.
type Prim<'a> = (&'a str, [f32; 3], [f32; 3], [f32; 3]);

/// A GLB with one primitive per material and box.
fn glb(prims: &[Prim]) -> Vec<u8> {
    let mut bin: Vec<u8> = Vec::new();
    let (mut views, mut accessors, mut primitives, mut materials) =
        (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    for (i, (name, factor, min, max)) in prims.iter().enumerate() {
        let (pos, idx) = cuboid(*min, *max);
        let p_off = bin.len();
        pos.iter()
            .flatten()
            .for_each(|v| bin.extend_from_slice(&v.to_le_bytes()));
        let i_off = bin.len();
        idx.iter()
            .for_each(|v| bin.extend_from_slice(&v.to_le_bytes()));
        views.push(
            serde_json::json!({"buffer": 0, "byteOffset": p_off, "byteLength": i_off - p_off}),
        );
        views.push(
            serde_json::json!({"buffer": 0, "byteOffset": i_off, "byteLength": bin.len() - i_off}),
        );
        accessors.push(
            serde_json::json!({"bufferView": 2 * i, "componentType": 5126, "count": 8,
            "type": "VEC3", "min": min, "max": max}),
        );
        accessors.push(
            serde_json::json!({"bufferView": 2 * i + 1, "componentType": 5125,
            "count": idx.len(), "type": "SCALAR"}),
        );
        primitives.push(
            serde_json::json!({"attributes": {"POSITION": 2 * i}, "indices": 2 * i + 1,
            "material": i}),
        );
        materials.push(serde_json::json!({"name": name, "pbrMetallicRoughness":
            {"baseColorFactor": [factor[0], factor[1], factor[2], 1.0]}}));
    }
    let doc = serde_json::json!({"asset": {"version": "2.0"}, "scene": 0, "scenes": [{"nodes": [0]}],
        "nodes": [{"mesh": 0}], "meshes": [{"primitives": primitives}], "materials": materials,
        "buffers": [{"byteLength": bin.len()}], "bufferViews": views, "accessors": accessors});
    let mut json = serde_json::to_vec(&doc).unwrap();
    while !json.len().is_multiple_of(4) {
        json.push(b' ');
    }
    while !bin.len().is_multiple_of(4) {
        bin.push(0);
    }
    let mut out = Vec::new();
    out.extend_from_slice(b"glTF");
    out.extend_from_slice(&2u32.to_le_bytes());
    out.extend_from_slice(&((28 + json.len() + bin.len()) as u32).to_le_bytes());
    out.extend_from_slice(&(json.len() as u32).to_le_bytes());
    out.extend_from_slice(&0x4E4F_534Au32.to_le_bytes());
    out.extend_from_slice(&json);
    out.extend_from_slice(&(bin.len() as u32).to_le_bytes());
    out.extend_from_slice(&0x004E_4942u32.to_le_bytes());
    out.extend_from_slice(&bin);
    out
}

fn entry(outline: Vec<Vec<[f64; 2]>>) -> Entry {
    Entry {
        id: "1-2-test".into(),
        title: "Test".into(),
        lat: 0.0,
        lon: 0.0,
        replaced: vec![("way".into(), 1)],
        bounds: [0.0, 0.0, 0.0, 1.0, 1.0, 1.0],
        outline,
        license: "CC0".into(),
        license_url: "u".into(),
        credit: "c".into(),
        page: "p".into(),
        glb: "g".into(),
        kind: Kind::Monument,
    }
}

fn at(x: i32, z: i32, yaw: f64) -> WorldTransform {
    WorldTransform::new(0.0, 1.0, [0.0; 3], 1.0, yaw, x as f32, 0.0, z as f32)
}

#[test]
fn plus_x_is_east_and_minus_z_is_north_and_the_world_turn_applies() {
    // East 2..6 m, north 6..10 m of the origin.
    let model = glb(&[(
        "lm_stone",
        [0.6, 0.6, 0.6],
        [2.0, 0.0, -10.0],
        [6.0, 3.0, -6.0],
    )]);
    let v = build(&model, at(100, 100, 0.0), &entry(vec![])).unwrap();
    assert!(v
        .iter()
        .all(|([x, _, z], _)| (101..=106).contains(x) && (89..=94).contains(z)));
    // Turned 90 degrees clockwise, east becomes south and north becomes east.
    let v = build(&model, at(100, 100, 90.0), &entry(vec![])).unwrap();
    assert!(v
        .iter()
        .all(|([x, _, z], _)| (105..=110).contains(x) && (101..=106).contains(z)));
}

#[test]
fn named_materials_become_their_blocks_and_glass_stays_glass() {
    let model = glb(&[
        (
            "lm_brick",
            [0.58, 0.29, 0.23],
            [0.0, 0.0, -6.0],
            [6.0, 6.0, 0.0],
        ),
        (
            "lm_glass",
            [0.5, 0.6, 0.7],
            [10.0, 0.0, -6.0],
            [16.0, 6.0, 0.0],
        ),
        ("rim", [0.96, 0.93, 0.87], [0.0, 6.0, -6.0], [6.0, 6.2, 0.0]),
    ]);
    let v = build(&model, at(0, 0, 0.0), &entry(vec![])).unwrap();
    let block_at = |x: i32| {
        v.iter()
            .find(|(p, _)| p[0] == x && p[1] == 2)
            .map(|(_, b)| *b)
    };
    assert_eq!(block_at(0), Some(BRICK));
    assert_eq!(block_at(12), Some(GRAY_STAINED_GLASS));
    // The rim on top takes the wall's block.
    assert!(v
        .iter()
        .filter(|(p, _)| p[1] == 6 && p[0] < 6)
        .all(|(_, b)| *b == BRICK));
}

#[test]
fn an_ordinary_building_needs_its_windows() {
    let blind = glb(&[(
        "lm_stone",
        [0.6, 0.6, 0.6],
        [0.5, 0.5, -11.5],
        [12.5, 9.5, 0.5],
    )]);
    let building = Entry {
        kind: Kind::Building,
        ..entry(vec![])
    };
    let why = build(&blind, at(0, 0, 0.0), &building).unwrap_err();
    assert!(why.contains("blind"), "{why}");
    assert!(
        build(&blind, at(0, 0, 0.0), &entry(vec![])).is_ok(),
        "a monument may be solid"
    );
    // Panes set into the south wall.
    let windowed = glb(&[
        (
            "lm_stone",
            [0.6, 0.6, 0.6],
            [0.5, 0.5, -11.5],
            [12.5, 9.5, 0.5],
        ),
        (
            "lm_stone.glass",
            [0.75, 0.8, 0.87],
            [2.5, 2.5, 0.3],
            [10.5, 7.5, 0.7],
        ),
    ]);
    assert!(build(&windowed, at(0, 0, 0.0), &building).is_ok());
}

#[test]
fn a_model_of_unknown_materials_or_off_its_outline_is_not_built() {
    let unknown = glb(&[(
        "Material.001",
        [0.5, 0.5, 0.5],
        [0.0, 0.0, -6.0],
        [6.0, 6.0, 0.0],
    )]);
    let why = build(&unknown, at(0, 0, 0.0), &entry(vec![])).unwrap_err();
    assert!(why.contains("unknown"), "{why}");
    let model = glb(&[(
        "lm_stone",
        [0.6, 0.6, 0.6],
        [0.0, 0.0, -20.0],
        [20.0, 6.0, 0.0],
    )]);
    let lot = vec![vec![[0.0, 0.0], [5.0, 0.0], [5.0, 5.0], [0.0, 5.0]]];
    let why = build(&model, at(0, 0, 0.0), &entry(lot)).unwrap_err();
    assert!(why.contains("outside"), "{why}");
    let fits = vec![vec![[0.0, 0.0], [20.0, 0.0], [20.0, 20.0], [0.0, 20.0]]];
    assert!(build(&model, at(0, 0, 0.0), &entry(fits)).is_ok());
}

fn way(id: u64) -> ProcessedElement {
    ProcessedElement::Way(ProcessedWay {
        id,
        nodes: vec![],
        tags: HashMap::from([("building".to_string(), "yes".to_string())]),
    })
}

fn test_index() -> Index {
    Index::parse(
        r#"{"archive_stamp": "s", "models": [
        {"id": "a", "title": "A", "lat": 0, "lon": 0, "replaced": [["way", 1], ["way", 2], ["way", 9]],
         "bounds": [0, 0, 0, 1, 1, 1], "license": "CC0", "license_url": "u", "credit": "c", "page": "p", "glb": "g"},
        {"id": "b", "title": "B", "lat": 0, "lon": 0, "replaced": [["way", 3]],
         "bounds": [0, 0, 0, 1, 1, 1], "license": "CC0", "license_url": "u", "credit": "c", "page": "p", "glb": "g"},
        {"id": "c", "title": "C", "lat": 0, "lon": 0, "replaced": [["way", 3], ["way", 4]],
         "bounds": [0, 0, 0, 1, 1, 1], "license": "CC0", "license_url": "u", "credit": "c", "page": "p", "glb": "g"}
        ]}"#,
    )
    .unwrap()
}

const ANYWHERE: [f64; 4] = [-1e6, -1e6, 1e6, 1e6];

fn cube() -> Vec<([i32; 3], Block)> {
    (0..27)
        .map(|i| ([i % 3, i / 9, (i / 3) % 3], STONE_BRICKS))
        .collect()
}

#[test]
fn exactly_the_listed_elements_present_are_hidden() {
    let idx = test_index();
    let elements = [way(1), way(2), way(5)];
    let r = prescan_with(
        &idx,
        &elements,
        &HashSet::new(),
        ANYWHERE,
        |_, _| Ok(cube()),
        |_| Some(at(0, 0, 0.0)),
    );
    assert_eq!(r.placement_count(), 1);
    // Way 9 is listed but not in the area; way 5 is in the area but not listed.
    assert_eq!(r.suppressed_ids, HashSet::from([("way", 1), ("way", 2)]));
    assert_eq!(r.placement_regions().len(), 1);
}

#[test]
fn a_model_with_a_claimed_element_gives_way() {
    let idx = test_index();
    let elements = [way(1), way(2), way(3), way(4)];
    let claimed = HashSet::from([("way", 2)]);
    let r = prescan_with(
        &idx,
        &elements,
        &claimed,
        ANYWHERE,
        |_, _| Ok(cube()),
        |_| Some(at(0, 0, 0.0)),
    );
    // A loses way 2 to an earlier source; B takes way 3 first, so C gives way too.
    assert_eq!(r.placement_count(), 1);
    assert_eq!(r.suppressed_ids, HashSet::from([("way", 3)]));
}

#[test]
fn a_model_that_fails_leaves_its_buildings_to_the_generator() {
    let idx = test_index();
    let r = prescan_with(
        &idx,
        &[way(1)],
        &HashSet::new(),
        ANYWHERE,
        |_, _| Err("lost".into()),
        |_| Some(at(0, 0, 0.0)),
    );
    assert_eq!(r.placement_count(), 0);
    assert!(r.suppressed_ids.is_empty());
}

#[test]
fn an_area_without_indexed_elements_fetches_nothing() {
    let idx = test_index();
    let r = prescan_with(
        &idx,
        &[way(5), way(6)],
        &HashSet::new(),
        ANYWHERE,
        |_, _| panic!("fetched"),
        |_| panic!("projected"),
    );
    assert_eq!(r.placement_count(), 0);
    assert!(r.suppressed_ids.is_empty());
}

#[test]
fn a_model_standing_outside_the_area_is_not_fetched() {
    let idx = test_index();
    // Way 1's model stands at the anchor, a kilometre east of an area 100 blocks wide.
    let area = [-1100.0, -50.0, -1000.0, 50.0];
    let r = prescan_with(
        &idx,
        &[way(1)],
        &HashSet::new(),
        area,
        |_, _| panic!("fetched"),
        |_| Some(at(0, 0, 0.0)),
    );
    assert_eq!(r.placement_count(), 0);
    assert!(r.suppressed_ids.is_empty());
}

#[test]
fn a_model_whose_anchor_is_outside_but_whose_body_reaches_in_is_placed() {
    let idx = Index::parse(
        r#"{"archive_stamp": "s", "models": [
        {"id": "a", "title": "A", "lat": 0, "lon": 0, "replaced": [["way", 1]],
         "bounds": [-5, -5, 0, 60, 5, 10], "license": "CC0", "license_url": "u", "credit": "c",
         "page": "p", "glb": "g"}]}"#,
    )
    .unwrap();
    // The anchor stands west of the area; the model's east end reaches into it.
    let area = [40.0, -20.0, 140.0, 20.0];
    let r = prescan_with(
        &idx,
        &[way(1)],
        &HashSet::new(),
        area,
        |_, _| Ok(cube()),
        |_| Some(at(0, 0, 0.0)),
    );
    assert_eq!(r.placement_count(), 1);
    assert_eq!(r.suppressed_ids, HashSet::from([("way", 1)]));
}

#[test]
fn a_model_whose_anchor_is_inside_but_whose_body_and_buildings_are_not_is_left_out() {
    let idx = Index::parse(
        r#"{"archive_stamp": "s", "models": [
        {"id": "a", "title": "A", "lat": 0, "lon": 0, "replaced": [["way", 1]],
         "bounds": [20, -5, 0, 60, 5, 10], "outline": [[[20, -5], [60, -5], [60, 5], [20, 5]]],
         "license": "CC0", "license_url": "u", "credit": "c", "page": "p", "glb": "g"}]}"#,
    )
    .unwrap();
    // The anchor is in the area, the model and its building stand east of it; the parser kept
    // the building for the clip margin.
    let area = [-40.0, -20.0, 10.0, 20.0];
    let r = prescan_with(
        &idx,
        &[way(1)],
        &HashSet::new(),
        area,
        |_, _| panic!("fetched"),
        |_| Some(at(0, 0, 0.0)),
    );
    assert_eq!(r.placement_count(), 0);
    assert!(
        r.suppressed_ids.is_empty(),
        "the building is left to the generator"
    );
}

#[test]
fn a_piece_its_building_reaches_places_the_model_too() {
    let idx = Index::parse(
        r#"{"archive_stamp": "s", "models": [
        {"id": "a", "title": "A", "lat": 0, "lon": 0, "replaced": [["way", 1]],
         "bounds": [-10, -5, 0, 10, 5, 10], "outline": [[[-10, -5], [14, -5], [14, 5], [-10, 5]]],
         "license": "CC0", "license_url": "u", "credit": "c", "page": "p", "glb": "g"}]}"#,
    )
    .unwrap();
    // The building runs 4 m past the model into the next piece, which must not draw that strip.
    let r = prescan_with(
        &idx,
        &[way(1)],
        &HashSet::new(),
        [12.0, -20.0, 40.0, 20.0],
        |_, _| Ok(cube()),
        |_| Some(at(0, 0, 0.0)),
    );
    assert_eq!(r.suppressed_ids, HashSet::from([("way", 1)]));
}

#[test]
fn both_pieces_of_a_one_world_put_the_model_in_the_same_blocks() {
    use clap::Parser;
    let (lat, lon) = (51.8343, 6.6133);
    let idx = Index::parse(&format!(
        r#"{{"archive_stamp": "s", "models": [
        {{"id": "a", "title": "A", "lat": {lat}, "lon": {lon}, "replaced": [["way", 1]],
         "bounds": [-15, -6, 0, 15, 6, 8], "outline": [[[-15, -6], [15, -6], [15, 6], [-15, 6]]],
         "license": "CC0", "license_url": "u", "credit": "c", "page": "p", "glb": "g",
         "kind": "monument"}}]}}"#
    ))
    .unwrap();
    let model = glb(&[(
        "lm_brick",
        [0.58, 0.29, 0.23],
        [-15.0, 0.0, -6.0],
        [15.0, 8.0, 6.0],
    )]);
    // Two pieces meeting at the anchor's meridian.
    let piece = |w: f64, e: f64| {
        let mut args = crate::args::Args::parse_from([
            "arnis".to_string(),
            format!("--bbox={},{w},{},{e}", lat - 0.001, lat + 0.001),
        ]);
        args.one_world_run = Some(crate::one_world::RunContext {
            world_dir: std::path::PathBuf::from("unused"),
            origin_lat: 51.0,
            origin_lon: 6.0,
            extending: false,
            elevation: None,
            replaced_chunks: 0,
            area_id: 0,
            piece: None,
            unit: None,
        });
        let ll = args.bbox.unwrap();
        let r = prescan_with(
            &idx,
            &[way(1)],
            &HashSet::new(),
            area_of(ll, &args),
            |e, t| build(&model, t, e),
            |e| transform_for(e, ll, &args),
        );
        assert_eq!(r.placement_count(), 1, "piece {w}..{e}");
        assert_eq!(r.suppressed_ids, HashSet::from([("way", 1)]));
        let mut v: Vec<[i32; 3]> = r.placements[0].voxels.iter().map(|(p, _)| *p).collect();
        v.sort_unstable();
        v
    };
    assert_eq!(piece(lon - 0.003, lon), piece(lon, lon + 0.003));
}

/// Degrees north and east of a point by metres, at the scale the projection uses.
fn offset(lat: f64, lon: f64, east: f64, north: f64) -> (f64, f64) {
    (
        lat + north / 111_320.0,
        lon + east / (111_320.0 * lat.to_radians().cos()),
    )
}

#[test]
fn in_a_turned_and_scaled_world_the_model_lands_on_its_outline() {
    use clap::Parser;
    let (lat0, lon0) = (51.8343, 6.6133);
    // A 24 m by 8 m hall along east-west from the anchor, a gold block at its north-east corner.
    let model = glb(&[
        (
            "lm_brick",
            [0.58, 0.29, 0.23],
            [0.0, 0.0, -8.0],
            [24.0, 6.0, 0.0],
        ),
        (
            "lm_gold",
            [0.77, 0.6, 0.23],
            [22.0, 6.0, -8.0],
            [24.0, 8.0, -6.0],
        ),
    ]);
    for (rotation, scale) in [(37.0, 2.0), (-71.0, 1.0), (0.0, 2.0)] {
        let args = crate::args::Args::parse_from([
            "arnis".to_string(),
            "--bbox=51.8335,6.6119,51.8352,6.6147".to_string(),
            format!("--rotation={rotation}"),
            format!("--scale={scale}"),
        ]);
        let ll = args.bbox.unwrap();
        let project = |east: f64, north: f64| {
            let (lat, lon) = offset(lat0, lon0, east, north);
            let (x, z) = crate::landmarks::world_anchor(lat, lon, ll, &args).unwrap();
            [f64::from(x), f64::from(z)]
        };
        let outline = [
            project(0.0, 0.0),
            project(24.0, 0.0),
            project(24.0, 8.0),
            project(0.0, 8.0),
        ];
        let (ax, az) = crate::landmarks::world_anchor(lat0, lon0, ll, &args).unwrap();
        let v = build(&model, world_transform(&args, ax, az), &entry(vec![])).unwrap();
        let tolerance = 1.5 + scale;
        for ([x, _, z], _) in &v {
            let p = [f64::from(*x) + 0.5, f64::from(*z) + 0.5];
            assert!(
                super::gate::contains(&outline, p)
                    || super::gate::edge_distance(&outline, p) <= tolerance,
                "{rotation} deg x{scale}: block at {x},{z} is off the outline {outline:?}"
            );
        }
        // The long side runs along the outline's long side.
        let long = [outline[1][0] - outline[0][0], outline[1][1] - outline[0][1]];
        let reach = |dir: [f64; 2]| {
            let n = (dir[0] * dir[0] + dir[1] * dir[1]).sqrt();
            let proj: Vec<f64> = v
                .iter()
                .map(|([x, _, z], _)| (f64::from(*x) * dir[0] + f64::from(*z) * dir[1]) / n)
                .collect();
            proj.iter().cloned().fold(f64::MIN, f64::max)
                - proj.iter().cloned().fold(f64::MAX, f64::min)
        };
        let along = reach(long);
        let across = reach([-long[1], long[0]]);
        assert!(
            (along - 24.0 * scale).abs() <= 2.0 * scale + 1.0,
            "{rotation}: along {along}"
        );
        assert!(
            (across - 8.0 * scale).abs() <= 2.0 * scale + 1.0,
            "{rotation}: across {across}"
        );
        // The marked corner sits at the outline's north-east corner.
        let gold: Vec<[f64; 2]> = v
            .iter()
            .filter(|(_, b)| *b == crate::block_definitions::GOLD_BLOCK)
            .map(|([x, _, z], _)| [f64::from(*x) + 0.5, f64::from(*z) + 0.5])
            .collect();
        assert!(!gold.is_empty());
        let ne = outline[2];
        let near = gold
            .iter()
            .map(|g| ((g[0] - ne[0]).powi(2) + (g[1] - ne[1]).powi(2)).sqrt())
            .fold(f64::MAX, f64::min);
        assert!(
            near <= 2.5 * scale + 1.0,
            "{rotation} deg x{scale}: gold {near} from the corner"
        );
    }
}

/// Run by the catalogue bake: `ARNIS_CATALOGUE_MEASURE=<list.json>` names GLBs and their index
/// entries; the gate's measures of each are written beside it.
#[test]
#[ignore]
fn bake_measures() {
    let Some(list) = std::env::var_os("ARNIS_CATALOGUE_MEASURE") else {
        return;
    };
    let items: Vec<serde_json::Value> =
        serde_json::from_slice(&std::fs::read(&list).unwrap()).unwrap();
    let out: Vec<serde_json::Value> = items
        .par_iter()
        .map(|item| {
            let entry: Entry = serde_json::from_value(item["entry"].clone()).unwrap();
            let glb = std::fs::read(item["glb"].as_str().unwrap()).unwrap();
            match convert(&glb, at(0, 0, 0.0), &entry) {
                Ok((v, m, outline)) => {
                    let positions: Vec<[i32; 3]> = v.iter().map(|(p, _)| *p).collect();
                    serde_json::json!({"id": entry.id, "blocks": v.len(), "wall_cells": m.wall_cells,
                        "lit_wall_cells": m.lit_wall_cells, "unmapped": m.unmapped,
                        "gate": super::gate::check(&positions, &outline, &m).err()})
                }
                Err(e) => serde_json::json!({"id": entry.id, "gate": e}),
            }
        })
        .collect();
    let mut path = std::path::PathBuf::from(list);
    path.set_extension("out.json");
    std::fs::write(path, serde_json::to_vec_pretty(&out).unwrap()).unwrap();
}
