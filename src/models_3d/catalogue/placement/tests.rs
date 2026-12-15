use super::*;
use crate::block_definitions::{BRICK, GRAY_STAINED_GLASS, STONE_BRICKS};
use crate::models_3d::catalogue::index::Kind;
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
pub type Prim<'a> = (&'a str, [f32; 3], [f32; 3], [f32; 3]);
/// Material name, sRGB factor, corners, triangles.
type Mesh<'a> = (&'a str, [f32; 3], Vec<[f32; 3]>, Vec<u32>);

/// A GLB with one primitive per material and box.
pub fn glb(prims: &[Prim]) -> Vec<u8> {
    let meshes: Vec<Mesh> = prims
        .iter()
        .map(|&(name, factor, min, max)| {
            let (pos, idx) = cuboid(min, max);
            (name, factor, pos, idx)
        })
        .collect();
    glb_of(&meshes)
}

fn glb_of(meshes: &[Mesh]) -> Vec<u8> {
    let mut bin: Vec<u8> = Vec::new();
    let (mut views, mut accessors, mut primitives, mut materials) =
        (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    for (i, (name, factor, pos, idx)) in meshes.iter().enumerate() {
        let min = [0, 1, 2].map(|k| pos.iter().map(|p| p[k]).fold(f32::MAX, f32::min));
        let max = [0, 1, 2].map(|k| pos.iter().map(|p| p[k]).fold(f32::MIN, f32::max));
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
            serde_json::json!({"bufferView": 2 * i, "componentType": 5126, "count": pos.len(),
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
        id: "15/1/2/test".into(),
        title: "Test".into(),
        lat: 0.0,
        lon: 0.0,
        replaced: vec![("way".into(), 1)],
        bounds: [-100.0, -100.0, 0.0, 100.0, 100.0, 100.0],
        outline,
        license_url: "https://creativecommons.org/publicdomain/zero/1.0/".into(),
        credit: "c".into(),
        page: "p".into(),
        url: "g".into(),
        sha256: "h".into(),
        bytes: 1,
        kind: Kind::Tower,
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
fn a_wall_foot_a_hair_off_the_ground_throws_no_blocks_across_the_world() {
    let brick = [0.58, 0.29, 0.23];
    let (tower, tower_tris) = cuboid([-4.25, 0.0, -4.25], [4.25, 12.0, 4.25]);
    // As exported files have it: one foot of a pilaster a hair up.
    let (mut pilaster, pilaster_tris) = cuboid([4.25, 0.0, -0.25], [4.75, 6.0, 0.25]);
    pilaster[1][1] = 5.2e-11;
    let model = glb_of(&[
        ("lm_brick", brick, tower, tower_tris),
        ("lm_brick", brick, pilaster, pilaster_tris),
    ]);
    let blocks = |x: i32, z: i32| -> Vec<[i32; 3]> {
        let v = build(&model, at(x, z, 0.0), &entry(vec![])).unwrap();
        v.iter().map(|(p, _)| [p[0] - x, p[1], p[2] - z]).collect()
    };
    let home = blocks(0, 0);
    let stray: Vec<&[i32; 3]> = home
        .iter()
        .filter(|p| p[0] > -4 && p[0] < 4 && p[2].abs() < 4 && p[1] > 0 && p[1] < 12)
        .collect();
    assert!(stray.is_empty(), "blocks inside the shell: {stray:?}");
    // The same blocks wherever the world puts the model.
    for (x, z) in [(93, 94), (509, 588), (-184, -196)] {
        assert_eq!(blocks(x, z), home, "at {x},{z}");
    }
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
    let why = gate_at_one(&blind, &building, &Work::new()).unwrap_err();
    assert!(why.contains("blind"), "{why}");
    assert!(
        gate_at_one(&blind, &entry(vec![]), &Work::new()).is_ok(),
        "a tower may be solid"
    );
    // Panes set into the south and north walls.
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
        (
            "lm_stone.glass",
            [0.75, 0.8, 0.87],
            [2.5, 2.5, -11.7],
            [10.5, 7.5, -11.3],
        ),
    ]);
    assert!(gate_at_one(&windowed, &building, &Work::new()).is_ok());
    // One window in a long wall lights its bay and still does not read.
    let slit = glb(&[
        (
            "lm_stone",
            [0.6, 0.6, 0.6],
            [0.5, 0.5, -11.5],
            [12.5, 9.5, 0.5],
        ),
        (
            "lm_stone.glass",
            [0.75, 0.8, 0.87],
            [5.5, 2.5, 0.3],
            [6.5, 7.5, 0.7],
        ),
    ]);
    let why = gate_at_one(&slit, &building, &Work::new()).unwrap_err();
    assert!(why.contains("blind") || why.contains("windows"), "{why}");
}

#[test]
fn a_world_builds_what_the_verdict_passed_wherever_it_is_and_however_it_is_turned() {
    let wall = (
        "lm_stone",
        [0.6, 0.6, 0.6],
        [0.5, 0.0, -11.5],
        [12.5, 9.5, 0.5],
    );
    let glass = "lm_stone.glass";
    let pane = [0.75, 0.8, 0.87];
    // Panes two metres wide in the south and north walls: two blocks at one block a metre.
    let mut parts = vec![wall];
    for x in [1.5f32, 5.5, 9.5] {
        parts.push((glass, pane, [x, 1.5, 0.3], [x + 2.0, 8.5, 0.7]));
        parts.push((glass, pane, [x, 1.5, -11.7], [x + 2.0, 8.5, -11.3]));
    }
    let model = glb(&parts);
    let building = Entry {
        kind: Kind::Building,
        ..entry(vec![vec![
            [0.5, -0.5],
            [12.5, -0.5],
            [12.5, 11.5],
            [0.5, 11.5],
        ]])
    };
    assert_eq!(gate_at_one(&model, &building, &Work::new()), Ok(()));
    let turned = |x: i32, z: i32, across: f32, scale: f32, yaw: f64| {
        WorldTransform::with_world_scale_xyz(
            0.0,
            1.0,
            [0.0; 3],
            [across * scale, scale, across * scale],
            yaw,
            x as f32,
            0.0,
            z as f32,
        )
    };
    for yaw in [0.0, 7.0, 17.0, 30.0, 45.0, 62.0, -29.0, 90.0] {
        for (x, z, across) in [(0, 0, 1.0), (93, 94, 0.9975), (509, 588, 0.9996)] {
            let built = build(&model, turned(x, z, across, 1.0, yaw), &building);
            assert!(built.is_ok(), "{yaw} degrees at {x},{z}: {built:?}");
        }
    }
    // The look is not judged again in the world: a blind building is the verdict's to refuse.
    let blind = glb(&[wall]);
    assert!(gate_at_one(&blind, &building, &Work::new()).is_err());
    assert!(build(&blind, at(0, 0, 0.0), &building).is_ok());
    // At another scale the whole gate is asked again, once, unturned at that scale.
    for yaw in [0.0, 30.0] {
        let why = build(&blind, turned(300, 300, 1.0, 2.0, yaw), &building).unwrap_err();
        assert!(why.contains("blind"), "{yaw}: {why}");
        let built = build(&model, turned(300, 300, 1.0, 2.0, yaw), &building);
        assert!(built.is_ok(), "{yaw} degrees at twice the size: {built:?}");
    }
}

#[test]
fn a_model_of_unknown_materials_or_off_its_outline_is_not_built() {
    let unknown = glb(&[(
        "Material.001",
        [0.5, 0.5, 0.5],
        [0.0, 0.0, -6.0],
        [6.0, 6.0, 0.0],
    )]);
    let why = gate_at_one(&unknown, &entry(vec![]), &Work::new()).unwrap_err();
    assert!(why.contains("unknown"), "{why}");
    // A catalogue name newer than the table is no reason: it is painted by its colour.
    let newer = glb(&[(
        "lm_named_after_the_table",
        [0.8, 0.2, 0.2],
        [0.0, 0.0, -6.0],
        [6.0, 6.0, 0.0],
    )]);
    let v = build(&newer, at(0, 0, 0.0), &entry(vec![])).unwrap();
    let paint = crate::block_palette::facade_block_for_color((204, 51, 51));
    assert!(v.iter().all(|(_, b)| *b == paint));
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
        r#"{"models": [
        {"id": "a", "title": "A", "lat": 0, "lon": 0, "replaced": [["way", 1], ["way", 2], ["way", 9]],
         "bounds": [0, 0, 0, 1, 1, 1], "license": "CC0 1.0", "license_url": "https://creativecommons.org/publicdomain/zero/1.0/", "credit": "c", "page": "p", "url": "https://immersivemap.dev/api/models/files/00000000000000000000000000000000000000000000000000000000000000aa.glb", "sha256": "00000000000000000000000000000000000000000000000000000000000000aa", "bytes": 1},
        {"id": "b", "title": "B", "lat": 0, "lon": 0, "replaced": [["way", 3]],
         "bounds": [0, 0, 0, 1, 1, 1], "license": "CC0 1.0", "license_url": "https://creativecommons.org/publicdomain/zero/1.0/", "credit": "c", "page": "p", "url": "https://immersivemap.dev/api/models/files/00000000000000000000000000000000000000000000000000000000000000aa.glb", "sha256": "00000000000000000000000000000000000000000000000000000000000000aa", "bytes": 1},
        {"id": "c", "title": "C", "lat": 0, "lon": 0, "replaced": [["way", 3], ["way", 4]],
         "bounds": [0, 0, 0, 1, 1, 1], "license": "CC0 1.0", "license_url": "https://creativecommons.org/publicdomain/zero/1.0/", "credit": "c", "page": "p", "url": "https://immersivemap.dev/api/models/files/00000000000000000000000000000000000000000000000000000000000000aa.glb", "sha256": "00000000000000000000000000000000000000000000000000000000000000aa", "bytes": 1}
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
        |_, _| Err(Some("lost".into())),
        |_| Some(at(0, 0, 0.0)),
    );
    assert_eq!(r.placement_count(), 0);
    assert!(r.suppressed_ids.is_empty());
}

#[test]
fn a_model_that_breaks_the_converter_is_left_out_and_the_run_goes_on() {
    let r = prescan_with(
        &test_index(),
        &[way(1), way(2), way(3)],
        &HashSet::new(),
        ANYWHERE,
        |e, _| {
            if e.id == "a" {
                panic!("a model the converter cannot take");
            }
            Ok(cube())
        },
        |_| Some(at(0, 0, 0.0)),
    );
    assert_eq!(r.placement_count(), 1, "the other model is placed");
    let hidden: Vec<u64> = r.suppressed_ids.iter().map(|k| k.1).collect();
    assert_eq!(hidden, vec![3], "the broken model's buildings are built");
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
        r#"{"models": [
        {"id": "a", "title": "A", "lat": 0, "lon": 0, "replaced": [["way", 1]],
         "bounds": [-5, -5, 0, 60, 5, 10], "license": "CC0 1.0", "license_url": "https://creativecommons.org/publicdomain/zero/1.0/", "credit": "c",
         "page": "p", "url": "https://immersivemap.dev/api/models/files/00000000000000000000000000000000000000000000000000000000000000aa.glb", "sha256": "00000000000000000000000000000000000000000000000000000000000000aa", "bytes": 1}]}"#,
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
        r#"{"models": [
        {"id": "a", "title": "A", "lat": 0, "lon": 0, "replaced": [["way", 1]],
         "bounds": [20, -5, 0, 60, 5, 10], "outline": [[[20, -5], [60, -5], [60, 5], [20, 5]]],
         "license": "CC0 1.0", "license_url": "https://creativecommons.org/publicdomain/zero/1.0/", "credit": "c", "page": "p", "url": "https://immersivemap.dev/api/models/files/00000000000000000000000000000000000000000000000000000000000000aa.glb", "sha256": "00000000000000000000000000000000000000000000000000000000000000aa", "bytes": 1}]}"#,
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
        r#"{"models": [
        {"id": "a", "title": "A", "lat": 0, "lon": 0, "replaced": [["way", 1]],
         "bounds": [-10, -5, 0, 10, 5, 10], "outline": [[[-10, -5], [14, -5], [14, 5], [-10, 5]]],
         "license": "CC0 1.0", "license_url": "https://creativecommons.org/publicdomain/zero/1.0/", "credit": "c", "page": "p", "url": "https://immersivemap.dev/api/models/files/00000000000000000000000000000000000000000000000000000000000000aa.glb", "sha256": "00000000000000000000000000000000000000000000000000000000000000aa", "bytes": 1}]}"#,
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

fn one_world(bbox: [f64; 4], origin_lat: f64, origin_lon: f64) -> crate::args::Args {
    use clap::Parser;
    let mut args = crate::args::Args::parse_from([
        "arnis".to_string(),
        format!("--bbox={},{},{},{}", bbox[0], bbox[1], bbox[2], bbox[3]),
    ]);
    args.one_world_run = Some(crate::one_world::RunContext {
        world_dir: std::path::PathBuf::from("unused"),
        origin_lat,
        origin_lon,
        extending: false,
        elevation: None,
        replaced_chunks: 0,
        area_id: 0,
        piece: None,
        unit: None,
    });
    args
}

#[test]
fn in_a_one_world_far_from_its_origin_the_model_fills_its_outline_in_every_piece() {
    let (lat, lon) = (51.8343, 6.6133);
    // The world's origin lies 15 degrees of latitude south, where a metre is fewer blocks.
    let (origin_lat, origin_lon) = (lat - 15.0, 6.0);
    let idx = Index::parse(&format!(
        r#"{{"models": [
        {{"id": "a", "title": "A", "lat": {lat}, "lon": {lon}, "replaced": [["way", 1]],
         "bounds": [-15, -6, 0, 15, 6, 8], "outline": [[[-15, -6], [15, -6], [15, 6], [-15, 6]]],
         "license": "CC0 1.0", "license_url": "https://creativecommons.org/publicdomain/zero/1.0/", "credit": "c", "page": "p", "url": "https://immersivemap.dev/api/models/files/00000000000000000000000000000000000000000000000000000000000000aa.glb",
         "sha256": "00000000000000000000000000000000000000000000000000000000000000aa", "bytes": 1, "kind": "tower"}}]}}"#
    ))
    .unwrap();
    let model = glb(&[(
        "lm_brick",
        [0.58, 0.29, 0.23],
        [-15.0, 0.0, -6.0],
        [15.0, 8.0, 6.0],
    )]);
    // Two pieces of different size meeting near the anchor.
    let pieces = [
        [lat - 0.0010, lon - 0.0030, lat + 0.0015, lon - 0.0001],
        [lat - 0.0020, lon - 0.0001, lat + 0.0005, lon + 0.0020],
    ];
    let placed: Vec<Vec<[i32; 3]>> = pieces
        .iter()
        .map(|&b| {
            let args = one_world(b, origin_lat, origin_lon);
            let ll = args.bbox.unwrap();
            let r = prescan_with(
                &idx,
                &[way(1)],
                &HashSet::new(),
                area_of(ll, &args),
                |e, t| build(&model, t, e).map_err(Some),
                |e| transform_for(e, ll, &args),
            );
            assert_eq!(r.placement_count(), 1, "piece {b:?}");
            let mut v: Vec<[i32; 3]> = r.placements[0].voxels.iter().map(|(p, _)| *p).collect();
            v.sort_unstable();
            v
        })
        .collect();
    assert_eq!(
        placed[0], placed[1],
        "both pieces put it in the same blocks"
    );
    // Where the world's own projection puts the outline's edges.
    let proj =
        crate::projection::web_mercator::WebMercatorProjection::new(origin_lat, origin_lon, 1.0);
    let (dlon, dlat) = (15.0 / (111_320.0 * lat.to_radians().cos()), 6.0 / 111_320.0);
    let (w, e) = (proj.x_for_lon(lon - dlon), proj.x_for_lon(lon + dlon));
    let (n, s) = (proj.z_for_lat(lat + dlat), proj.z_for_lat(lat - dlat));
    let xs = placed[0].iter().map(|p| f64::from(p[0]));
    let zs = placed[0].iter().map(|p| f64::from(p[2]));
    let (x0, x1) = (
        xs.clone().fold(f64::MAX, f64::min),
        xs.fold(f64::MIN, f64::max) + 1.0,
    );
    let (z0, z1) = (
        zs.clone().fold(f64::MAX, f64::min),
        zs.fold(f64::MIN, f64::max) + 1.0,
    );
    assert!(
        (x1 - x0 - (e - w)).abs() <= 2.0,
        "width {} for {}",
        x1 - x0,
        e - w
    );
    assert!(
        (z1 - z0 - (s - n)).abs() <= 2.0,
        "depth {} for {}",
        z1 - z0,
        s - n
    );
    assert!(
        (x0 - w).abs() <= 1.5 && (z0 - n).abs() <= 1.5,
        "at {x0},{z0} for {w},{n}"
    );
    // Up it keeps the world's scale, as the buildings around it do.
    let top = placed[0].iter().map(|p| p[1]).max().unwrap();
    assert!((7..=8).contains(&top), "8 m tall, top layer {top}");
}

fn shaped_way(id: u64, tags: &[(&str, &str)], at: [i32; 2], side: i32) -> ProcessedElement {
    let node = |n: u64, x: i32, z: i32| crate::osm_parser::ProcessedNode {
        id: n,
        tags: HashMap::new(),
        x,
        z,
    };
    let [x, z] = at;
    ProcessedElement::Way(ProcessedWay {
        id,
        nodes: vec![
            node(id * 10, x, z),
            node(id * 10 + 1, x + side, z),
            node(id * 10 + 2, x + side, z + side),
            node(id * 10 + 3, x, z + side),
        ],
        tags: tags
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect(),
    })
}

#[test]
fn building_parts_and_unlisted_outlines_under_the_model_are_hidden_too() {
    // A 40 m square outline with the outline of a part in its middle, as a relation gives them.
    let idx = Index::parse(
        r#"{"models": [
        {"id": "a", "title": "A", "lat": 0, "lon": 0, "replaced": [["way", 1]],
         "bounds": [0, -40, 0, 40, 0, 20],
         "outline": [[[0, 0], [40, 0], [40, -40], [0, -40]], [[15, -15], [25, -15], [25, -25], [15, -25]]],
         "license": "CC0 1.0", "license_url": "https://creativecommons.org/publicdomain/zero/1.0/", "credit": "c", "page": "p", "url": "https://immersivemap.dev/api/models/files/00000000000000000000000000000000000000000000000000000000000000aa.glb",
         "sha256": "00000000000000000000000000000000000000000000000000000000000000aa", "bytes": 1}]}"#,
    )
    .unwrap();
    let part = [("building:part", "yes")];
    let building = [("building", "yes")];
    let elements = [
        shaped_way(1, &building, [0, 0], 40),
        // The nave and the tower, mapped as parts.
        shaped_way(10, &part, [2, 2], 10),
        shaped_way(11, &part, [28, 28], 8),
        // An outline the index does not list.
        shaped_way(12, &building, [2, 28], 8),
        // Claimed by another source, within the inner outline, outside, not a building.
        shaped_way(13, &building, [28, 2], 8),
        shaped_way(14, &part, [17, 17], 4),
        shaped_way(15, &building, [50, 50], 8),
        shaped_way(16, &[("amenity", "bench")], [5, 30], 2),
    ];
    let claimed = HashSet::from([("way", 13)]);
    let r = prescan_with(
        &idx,
        &elements,
        &claimed,
        ANYWHERE,
        |_, _| Ok(cube()),
        |_| Some(at(0, 0, 0.0)),
    );
    let mut hidden: Vec<u64> = r.suppressed_ids.iter().map(|k| k.1).collect();
    hidden.sort_unstable();
    assert_eq!(hidden, vec![1, 10, 11, 12, 14]);
    // A model without outline hides what it lists and nothing else under it.
    let mut bare = idx.models.clone();
    bare[0].outline.clear();
    let bare = Index::of(bare);
    let r = prescan_with(
        &bare,
        &elements,
        &claimed,
        ANYWHERE,
        |_, _| Ok(cube()),
        |_| Some(at(0, 0, 0.0)),
    );
    assert_eq!(r.suppressed_ids, HashSet::from([("way", 1)]));
}

#[test]
fn offline_a_model_not_in_the_cache_leaves_its_buildings_and_records_no_miss() {
    use clap::Parser;
    let _floor = crate::world_editor::FLOOR_TEST_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    // A model the built-in list holds with the bake's verdict that it passes.
    let seed = &super::super::list::SEED_LIST;
    let passes = |r: &&Record| {
        matches!(
            verdicts::known(Path::new("/nowhere"), r),
            Some(Verdict::Pass(_))
        )
    };
    let record = seed
        .records
        .iter()
        .find(passes)
        .expect("a model that passes");
    let (kind, id) = (record.replaced[0].0.clone(), record.replaced[0].1);
    let element = match kind.as_str() {
        "way" => way(id),
        "node" => ProcessedElement::Node(crate::osm_parser::ProcessedNode {
            id,
            tags: HashMap::from([("historic".to_string(), "memorial".to_string())]),
            x: 0,
            z: 0,
        }),
        _ => ProcessedElement::Relation(crate::osm_parser::ProcessedRelation {
            id,
            tags: HashMap::from([("building".to_string(), "yes".to_string())]),
            members: vec![],
        }),
    };
    let args = crate::args::Args::parse_from([
        "arnis".to_string(),
        format!(
            "--bbox={},{},{},{}",
            record.lat - 0.002,
            record.lon - 0.003,
            record.lat + 0.002,
            record.lon + 0.003
        ),
    ]);
    let tmp = tempfile::tempdir().unwrap();
    let list = List::of(seed.records.iter().cloned());
    crate::net::set_offline(true);
    let before = crate::net::offline_misses();
    let r = prescan_cached(
        tmp.path(),
        &list,
        &HashMap::new(),
        &Decisions::default(),
        &[element],
        &HashSet::new(),
        args.bbox.unwrap(),
        &args,
    );
    let after = crate::net::offline_misses();
    crate::net::set_offline(false);
    assert_eq!(r.placement_count(), 0);
    assert!(r.suppressed_ids.is_empty(), "the generator builds them");
    assert_eq!(before, after, "the offline run is not stopped for it");
    assert_eq!(std::fs::read_dir(tmp.path()).unwrap().count(), 0);
}

/// A listed model 12 m square and 24 m high, its file, and the square way 1 it replaces as the
/// map data of an area holds it.
fn listed_tower(tags: &[(&str, &str)]) -> (List, Vec<u8>, HashMap<String, Seen>) {
    use sha2::{Digest, Sha256};
    let prims: Vec<Prim> = (0..48)
        .map(|i| {
            let y = i as f32 * 0.5;
            ("lm_stone", [0.6; 3], [0.0, y, -12.0], [12.0, y + 0.5, 0.0])
        })
        .collect();
    let model = glb(&prims);
    let sum: String = Sha256::digest(&model)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    let record = Record {
        id: "15/1/2/tower".into(),
        title: "Tower".into(),
        lat: 51.8343,
        lon: 6.6133,
        replaced: vec![("way".into(), 1)],
        license: "CC BY 4.0".into(),
        license_url: "https://creativecommons.org/licenses/by/4.0/".into(),
        credit: "c".into(),
        page: "https://immersivemap.dev/models/1/2/tower/".into(),
        url: format!("https://immersivemap.dev/api/models/files/{sum}.glb"),
        sha256: sum,
        bytes: model.len() as u64,
        updated: String::new(),
    };
    let ring = vec![
        [0.0, 0.0],
        [12.0, 0.0],
        [12.0, 12.0],
        [0.0, 12.0],
        [0.0, 0.0],
    ];
    let seen = Seen {
        whole: true,
        tags: vec![tags
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()],
        rings: vec![(false, ring.clone())],
        outline: vec![ring],
    };
    let seen = HashMap::from([(record.id.clone(), seen)]);
    (List::of([record]), model, seen)
}

/// `judged` on way 1 with nothing claimed and everything near; how often the file was asked for.
fn judge_tower(
    dir: &Path,
    list: &List,
    seen: &HashMap<String, Seen>,
    model: &[u8],
) -> (Index, usize) {
    let asked = AtomicUsize::new(0);
    let fetch = |_: &Entry| {
        asked.fetch_add(1, Ordering::SeqCst);
        Ok(model.to_vec())
    };
    let index = judged(
        dir,
        list,
        seen,
        &Decisions::default(),
        &[way(1)],
        &HashSet::new(),
        |_| true,
        fetch,
        &Mutex::new(Vec::new()),
    );
    (index, asked.into_inner())
}

#[test]
fn a_new_model_is_measured_once_and_every_later_run_reads_its_verdict() {
    let (list, model, seen) = listed_tower(&[("man_made", "tower")]);
    let tmp = tempfile::tempdir().unwrap();
    let (index, asked) = judge_tower(tmp.path(), &list, &seen, &model);
    assert_eq!((index.models.len(), asked), (1, 1));
    let e = &index.models[0];
    assert_eq!(e.bounds, [0.0, 0.0, 0.0, 12.0, 12.0, 24.0]);
    assert_eq!(
        (e.kind, e.outline.len(), e.asks_credit()),
        (Kind::Tower, 1, true)
    );
    assert_eq!(
        std::fs::read_dir(tmp.path().join("verdicts"))
            .unwrap()
            .count(),
        1
    );
    // Another area, with only a part of the building or none of its map data: the same verdict,
    // and nothing is measured.
    for later in [HashMap::new(), seen.clone()] {
        let (again, asked) = judge_tower(tmp.path(), &list, &later, b"another file");
        assert_eq!((again.models.len(), asked), (1, 0));
        assert_eq!(again.models[0].bounds, e.bounds);
    }
    // The file listed with other elements is another question.
    let mut moved = list.records[0].clone();
    moved.replaced.push(("way".into(), 2));
    let (index, asked) = judge_tower(tmp.path(), &List::of([moved]), &HashMap::new(), &model);
    assert_eq!(
        (index.models.len(), asked),
        (0, 0),
        "not whole, so not judged"
    );
}

type Fetch<'a> = &'a (dyn Fn(&Entry) -> Result<Vec<u8>, Miss> + Sync);

/// One piece's pass over the ways it holds, as `prescan` makes it, with the download played.
fn piece(
    cache: &Path,
    list: &List,
    seen: &HashMap<String, Seen>,
    job: &Decisions,
    model: Option<&[u8]>,
    held: &[u64],
) -> usize {
    let fetch = |_: &Entry| model.map(<[u8]>::to_vec).ok_or(Miss::Offline);
    piece_while(cache, list, seen, job, &fetch, held, &|| {})
}

/// `piece`, with what happens `meanwhile`: after its first pass and before it settles.
fn piece_while(
    cache: &Path,
    list: &List,
    seen: &HashMap<String, Seen>,
    job: &Decisions,
    fetch: Fetch,
    held: &[u64],
    meanwhile: &(dyn Fn() + Sync),
) -> usize {
    let elements: Vec<ProcessedElement> = held.iter().map(|&i| way(i)).collect();
    let passes = AtomicUsize::new(0);
    let pass = || {
        let missed = Mutex::new(Vec::new());
        let none = HashSet::new();
        let index = judged(
            cache,
            list,
            seen,
            job,
            &elements,
            &none,
            |_| true,
            fetch,
            &missed,
        );
        let mut r = prescan_with(
            &index,
            &elements,
            &none,
            [-1e6, -1e6, 1e6, 1e6],
            |e, t| build(&fetch(e).map_err(said)?, t, e).map_err(Some),
            |_| Some(at(0, 0, 0.0)),
        );
        r.missed.extend(missed.into_inner().unwrap());
        if passes.fetch_add(1, Ordering::SeqCst) == 0 {
            meanwhile();
        }
        assert!(passes.load(Ordering::SeqCst) < 5, "the passes do not end");
        r
    };
    agreed(job, pass).placement_count()
}

#[test]
fn pieces_at_work_on_a_model_at_the_same_time_agree_in_every_order_of_events() {
    let (list, model, whole) = listed_tower(&[("man_made", "tower")]);
    let mut record = list.records[0].clone();
    record.replaced.push(("way".into(), 2));
    let list = List::of([record]);
    let part: HashMap<String, Seen> = whole
        .iter()
        .map(|(id, s)| {
            let cut = Seen {
                whole: false,
                ..s.clone()
            };
            (id.clone(), cut)
        })
        .collect();
    let got = |_: &Entry| Ok(model.clone());
    let lost = |_: &Entry| Err(Miss::Offline);
    // What the other piece places while the first is between its pass and its decision.
    let west = AtomicUsize::new(9);
    let job_of = |tmp: &tempfile::TempDir| Decisions::in_dir(&tmp.path().join("job"));
    // East holds way 2 alone and finds the model cut; west then judges and places it.
    let tmp = tempfile::tempdir().unwrap();
    let job = job_of(&tmp);
    let west_places = || {
        let placed = piece(tmp.path(), &list, &whole, &job, Some(&model), &[1, 2]);
        west.store(placed, Ordering::SeqCst);
    };
    let east = piece_while(tmp.path(), &list, &part, &job, &got, &[2], &west_places);
    assert_eq!(
        (west.load(Ordering::SeqCst), east),
        (1, 1),
        "cut, then placed"
    );
    // East's download fails; west places; the file is in the shared cache when east looks again.
    let tmp = tempfile::tempdir().unwrap();
    let job = job_of(&tmp);
    let cached = std::sync::atomic::AtomicBool::new(false);
    let west_places = || {
        let placed = piece(tmp.path(), &list, &whole, &job, Some(&model), &[1, 2]);
        west.store(placed, Ordering::SeqCst);
        cached.store(true, Ordering::SeqCst);
    };
    let later = |e: &Entry| match cached.load(Ordering::SeqCst) {
        true => got(e),
        false => lost(e),
    };
    let east = piece_while(tmp.path(), &list, &whole, &job, &later, &[2], &west_places);
    assert_eq!(
        (west.load(Ordering::SeqCst), east),
        (1, 1),
        "not downloaded"
    );
    // The verdict is known and east cannot build the model at first; west places it.
    let tmp = tempfile::tempdir().unwrap();
    let job = job_of(&tmp);
    let record = &list.records[0];
    verdicts::keep(
        tmp.path(),
        record,
        &rules::verdict(record, &whole[&record.id], &model),
    );
    cached.store(false, Ordering::SeqCst);
    let west_places = || {
        let placed = piece(tmp.path(), &list, &whole, &job, Some(&model), &[1, 2]);
        west.store(placed, Ordering::SeqCst);
        cached.store(true, Ordering::SeqCst);
    };
    let east = piece_while(tmp.path(), &list, &part, &job, &later, &[2], &west_places);
    assert_eq!((west.load(Ordering::SeqCst), east), (1, 1), "not built");
    // West would place it; east, which cannot get the file, decides first: neither does.
    let tmp = tempfile::tempdir().unwrap();
    let job = job_of(&tmp);
    let east = AtomicUsize::new(9);
    let east_misses = || {
        let placed = piece(tmp.path(), &list, &part, &job, None, &[2]);
        east.store(placed, Ordering::SeqCst);
    };
    let west = piece_while(tmp.path(), &list, &whole, &job, &got, &[1, 2], &east_misses);
    assert_eq!((west, east.load(Ordering::SeqCst)), (0, 0), "overruled");
    // A piece that still cannot get what the job places looks once more and no further.
    let tmp = tempfile::tempdir().unwrap();
    let job = job_of(&tmp);
    let west_places = || {
        piece(tmp.path(), &list, &whole, &job, Some(&model), &[1, 2]);
    };
    let east = piece_while(tmp.path(), &list, &whole, &job, &lost, &[2], &west_places);
    assert_eq!(east, 0);
}

#[test]
fn a_file_a_run_died_judging_is_refused_and_one_another_run_is_judging_is_left_to_it() {
    let (list, model, seen) = listed_tower(&[("man_made", "tower")]);
    let record = &list.records[0];
    // Another run is at it: this one leaves the model out and keeps nothing.
    let tmp = tempfile::tempdir().unwrap();
    let other = verdicts::begin(tmp.path(), record).ok().unwrap();
    let missed = Mutex::new(Vec::new());
    let index = judged(
        tmp.path(),
        &list,
        &seen,
        &Decisions::default(),
        &[way(1)],
        &HashSet::new(),
        |_| true,
        |_| Ok(model.clone()),
        &missed,
    );
    assert!(index.models.is_empty());
    assert_eq!(
        missed.into_inner().unwrap(),
        [(record.id.clone(), "being judged by another run")]
    );
    assert_eq!(verdicts::known(tmp.path(), record), None);
    other.keep(
        tmp.path(),
        record,
        &rules::verdict(record, &seen[&record.id], &model),
    );
    let (index, asked) = judge_tower(tmp.path(), &list, &seen, &model);
    assert_eq!((index.models.len(), asked), (1, 0));
    // A run was stopped or died judging it: it is judged once more, and passes as it would have.
    let tmp = tempfile::tempdir().unwrap();
    verdicts::left_by_a_dead_run(tmp.path(), record, 3600, 1);
    let (index, asked) = judge_tower(tmp.path(), &list, &seen, &model);
    assert_eq!((index.models.len(), asked), (1, 1));
    assert!(matches!(
        verdicts::known(tmp.path(), record),
        Some(Verdict::Pass(_))
    ));
    // The second try died too: the file is refused for good, though it would pass.
    let tmp = tempfile::tempdir().unwrap();
    verdicts::left_by_a_dead_run(tmp.path(), record, 3600, 2);
    let (index, _) = judge_tower(tmp.path(), &list, &seen, &model);
    assert!(index.models.is_empty());
    let kept = verdicts::known(tmp.path(), record);
    assert_eq!(kept, Some(Verdict::Refused(verdicts::UNFINISHED.into())));
    let (index, asked) = judge_tower(tmp.path(), &list, &seen, &model);
    assert_eq!((index.models.len(), asked), (0, 0));
}

/// Another piece that holds the record's marker, and keeps `verdict` when the returned is called.
fn judging_elsewhere<'a>(
    dir: &'a Path,
    record: &'a Record,
    verdict: Verdict,
) -> impl Fn() + Sync + 'a {
    let judging = Mutex::new(verdicts::begin(dir, record).ok());
    move || {
        let judging = judging.lock().unwrap().take().unwrap();
        judging.keep(dir, record, &verdict);
    }
}

#[test]
fn a_piece_that_finds_a_model_being_judged_by_another_looks_again_before_it_counts_as_missed() {
    let (list, model, seen) = listed_tower(&[("man_made", "tower")]);
    let record = &list.records[0];
    let got = |_: &Entry| Ok(model.clone());
    let job_of = |tmp: &tempfile::TempDir| Decisions::in_dir(&tmp.path().join("job"));
    // The other piece passes the file: this one picks the verdict up and places the model.
    let tmp = tempfile::tempdir().unwrap();
    let job = job_of(&tmp);
    let pass = rules::verdict(record, &seen[&record.id], &model);
    let passes = judging_elsewhere(tmp.path(), record, pass);
    let placed = piece_while(tmp.path(), &list, &seen, &job, &got, &[1], &passes);
    assert_eq!((placed, job.get(&record.id)), (1, Some(true)));
    // The other piece refuses it: this one leaves it out, and nothing was missed.
    let tmp = tempfile::tempdir().unwrap();
    let job = job_of(&tmp);
    let refuses = judging_elsewhere(tmp.path(), record, Verdict::Refused("R6 plain box".into()));
    let placed = piece_while(tmp.path(), &list, &seen, &job, &got, &[1], &refuses);
    assert_eq!((placed, job.get(&record.id)), (0, None));
    // The other piece died a moment ago: still no verdict at the second look, so a miss for all.
    let tmp = tempfile::tempdir().unwrap();
    let job = job_of(&tmp);
    verdicts::left_by_a_dead_run(tmp.path(), record, 1, 1);
    let looks = AtomicUsize::new(0);
    let counted = |e: &Entry| {
        looks.fetch_add(1, Ordering::SeqCst);
        got(e)
    };
    let placed = piece_while(tmp.path(), &list, &seen, &job, &counted, &[1], &|| {});
    assert_eq!((placed, job.get(&record.id)), (0, Some(false)));
    assert_eq!(looks.swap(0, Ordering::SeqCst), 2);
    assert_eq!(verdicts::known(tmp.path(), record), None);
    let later = piece(tmp.path(), &list, &seen, &job, Some(&model), &[1]);
    assert_eq!(later, 0, "the job is of one mind");
    // A run that is no piece of a job does not make its pass twice for it.
    let tmp = tempfile::tempdir().unwrap();
    verdicts::left_by_a_dead_run(tmp.path(), record, 1, 1);
    let alone = Decisions::default();
    let placed = piece_while(tmp.path(), &list, &seen, &alone, &counted, &[1], &|| {});
    assert_eq!((placed, looks.into_inner()), (0, 1));
}

#[test]
fn the_pieces_of_a_job_agree_on_a_model_only_one_of_them_can_judge() {
    let (list, model, whole) = listed_tower(&[("man_made", "tower")]);
    let mut record = list.records[0].clone();
    record.replaced.push(("way".into(), 2));
    let list = List::of([record]);
    // The piece east of the seam holds way 2 alone and cannot judge a model it has no verdict on.
    let part: HashMap<String, Seen> = whole
        .iter()
        .map(|(id, s)| {
            let cut = Seen {
                whole: false,
                ..s.clone()
            };
            (id.clone(), cut)
        })
        .collect();
    let model = Some(&model[..]);
    let job_of = |tmp: &tempfile::TempDir| Decisions::in_dir(&tmp.path().join("job"));
    // East first: the job leaves the model out, and the west piece does not ask for the file.
    let tmp = tempfile::tempdir().unwrap();
    let job = job_of(&tmp);
    let east = piece(tmp.path(), &list, &part, &job, model, &[2]);
    let west = piece(tmp.path(), &list, &whole, &job, model, &[1, 2]);
    assert_eq!((east, west), (0, 0));
    assert!(!tmp.path().join("verdicts").exists(), "never measured");
    // West first: both place it.
    let tmp = tempfile::tempdir().unwrap();
    let job = job_of(&tmp);
    let west = piece(tmp.path(), &list, &whole, &job, model, &[1, 2]);
    let east = piece(tmp.path(), &list, &part, &job, model, &[2]);
    assert_eq!((west, east), (1, 1));
    // A piece whose download fails decides for the job as well.
    let tmp = tempfile::tempdir().unwrap();
    let job = job_of(&tmp);
    let west = piece(tmp.path(), &list, &whole, &job, None, &[1, 2]);
    let east = piece(tmp.path(), &list, &whole, &job, model, &[2]);
    assert_eq!((west, east), (0, 0));
    // Two runs that are no pieces of a job each go by what they hold.
    let tmp = tempfile::tempdir().unwrap();
    let alone = Decisions::default();
    let east = piece(tmp.path(), &list, &part, &alone, model, &[2]);
    let west = piece(tmp.path(), &list, &whole, &alone, model, &[1, 2]);
    assert_eq!((east, west), (0, 1));
}

#[test]
fn a_piece_overruled_by_another_makes_its_pass_again_under_the_jobs_decision() {
    let (list, model, seen) = listed_tower(&[("man_made", "tower")]);
    let tmp = tempfile::tempdir().unwrap();
    let job = Decisions::in_dir(&tmp.path().join("job"));
    // Another piece decides while this one is at work.
    let passes = AtomicUsize::new(0);
    let pass = || {
        let missed = Mutex::new(Vec::new());
        let none = HashSet::new();
        let fetch = |_: &Entry| Ok(model.clone());
        let index = judged(
            tmp.path(),
            &list,
            &seen,
            &job,
            &[way(1)],
            &none,
            |_| true,
            fetch,
            &missed,
        );
        let r = prescan_with(
            &index,
            &[way(1)],
            &none,
            [-1e6, -1e6, 1e6, 1e6],
            |e, t| build(&model, t, e).map_err(Some),
            |_| Some(at(0, 0, 0.0)),
        );
        if passes.fetch_add(1, Ordering::SeqCst) == 0 {
            assert!(!job.settle(&list.records[0].id, false, "not downloaded"));
        }
        r
    };
    let r = agreed(&job, pass);
    assert_eq!((r.placement_count(), passes.into_inner()), (0, 2));
    assert!(
        r.suppressed_ids.is_empty(),
        "the generator builds it here too"
    );
}

#[test]
fn a_model_that_is_refused_is_not_downloaded_again() {
    // An ordinary building by its tags: the gate holds its blind walls against it.
    let (list, model, seen) = listed_tower(&[("building", "yes"), ("tourism", "attraction")]);
    let tmp = tempfile::tempdir().unwrap();
    let (index, asked) = judge_tower(tmp.path(), &list, &seen, &model);
    assert_eq!((index.models.len(), asked), (0, 1));
    let kept = verdicts::known(tmp.path(), &list.records[0]);
    let Some(Verdict::Refused(why)) = kept else {
        panic!("{kept:?}");
    };
    assert!(why.starts_with("R8 ") && why.contains("blind"), "{why}");
    for later in [seen.clone(), HashMap::new()] {
        let (index, asked) = judge_tower(tmp.path(), &list, &later, &model);
        assert_eq!((index.models.len(), asked), (0, 0));
    }
    // A file that cannot be read as a model is refused for good too, and stops nothing.
    let other = tempfile::tempdir().unwrap();
    let (list, _, seen) = listed_tower(&[("man_made", "tower")]);
    let (index, asked) = judge_tower(other.path(), &list, &seen, b"glTF, it says");
    assert_eq!((index.models.len(), asked), (0, 1));
    let (_, asked) = judge_tower(other.path(), &list, &seen, &model);
    assert_eq!(asked, 0);
}

#[test]
fn a_model_is_downloaded_only_when_the_map_data_and_its_place_allow() {
    let tmp = tempfile::tempdir().unwrap();
    let none = |index: Index, asked: usize, what: &str| {
        assert_eq!((index.models.len(), asked), (0, 0), "{what}");
        assert!(
            !tmp.path().join("verdicts").exists(),
            "{what}: no verdict is kept"
        );
    };
    // Not notable by its tags: the bake's rule before any download.
    let (list, model, seen) = listed_tower(&[("building", "yes")]);
    let (index, asked) = judge_tower(tmp.path(), &list, &seen, &model);
    none(index, asked, "not notable");
    // The area holds only a part of its buildings: the bake may have seen what rules it out.
    let (list, model, mut seen) = listed_tower(&[("man_made", "tower")]);
    seen.get_mut("15/1/2/tower").unwrap().whole = false;
    let (index, asked) = judge_tower(tmp.path(), &list, &seen, &model);
    none(index, asked, "cut by the area's edge");
    let (index, asked) = judge_tower(tmp.path(), &list, &HashMap::new(), &model);
    none(index, asked, "no map data");
    // Its building is claimed by another source, or it stands outside the area.
    seen.get_mut("15/1/2/tower").unwrap().whole = true;
    let asked = AtomicUsize::new(0);
    let fetch = |_: &Entry| {
        asked.fetch_add(1, Ordering::SeqCst);
        Ok(model.clone())
    };
    let claimed = HashSet::from([("way", 1)]);
    let index = judged(
        tmp.path(),
        &list,
        &seen,
        &Decisions::default(),
        &[way(1)],
        &claimed,
        |_| true,
        fetch,
        &Mutex::new(Vec::new()),
    );
    none(index, asked.load(Ordering::SeqCst), "claimed");
    let far = |e: &Entry| {
        assert_eq!(
            e.bounds,
            [-30.0, -30.0, 0.0, 42.0, 42.0, 0.0],
            "its buildings and 30 m"
        );
        false
    };
    let index = judged(
        tmp.path(),
        &list,
        &seen,
        &Decisions::default(),
        &[way(1)],
        &HashSet::new(),
        far,
        fetch,
        &Mutex::new(Vec::new()),
    );
    none(index, asked.load(Ordering::SeqCst), "outside the area");
    // A download that fails leaves the question open for the next run.
    let fails = |_: &Entry| Err(Miss::Offline);
    let index = judged(
        tmp.path(),
        &list,
        &seen,
        &Decisions::default(),
        &[way(1)],
        &HashSet::new(),
        |_| true,
        fails,
        &Mutex::new(Vec::new()),
    );
    none(index, 0, "not downloaded");
    let (index, asked) = judge_tower(tmp.path(), &list, &seen, &model);
    assert_eq!((index.models.len(), asked), (1, 1));
}

#[test]
fn a_model_judged_by_a_run_is_placed_where_its_buildings_stand() {
    use clap::Parser;
    let _floor = crate::world_editor::FLOOR_TEST_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let (list, model, seen) = listed_tower(&[("man_made", "tower")]);
    let tmp = tempfile::tempdir().unwrap();
    // The file is in the cache, as after its download.
    std::fs::write(
        tmp.path().join(format!("{}.glb", list.records[0].sha256)),
        &model,
    )
    .unwrap();
    let args = crate::args::Args::parse_from([
        "arnis".to_string(),
        "--bbox=51.8335,6.6119,51.8352,6.6147".to_string(),
    ]);
    let ll = args.bbox.unwrap();
    crate::net::set_offline(true);
    let runs: Vec<PrescanResult> = [&seen, &HashMap::new()]
        .into_iter()
        .map(|seen| {
            prescan_cached(
                tmp.path(),
                &list,
                seen,
                &Decisions::default(),
                &[way(1)],
                &HashSet::new(),
                ll,
                &args,
            )
        })
        .collect();
    crate::net::set_offline(false);
    for r in &runs {
        assert_eq!(r.placement_count(), 1);
        assert_eq!(r.suppressed_ids, HashSet::from([("way", 1)]));
    }
    let blocks = |r: &PrescanResult| r.placements[0].voxels.clone();
    assert_eq!(
        blocks(&runs[0]),
        blocks(&runs[1]),
        "the same blocks from the kept verdict"
    );
    let high = blocks(&runs[0]).iter().map(|(p, _)| p[1]).max().unwrap();
    assert!((23..=24).contains(&high), "24 m tall: {high}");
}

#[test]
fn a_model_larger_than_its_indexed_bounds_or_the_world_allows_is_not_voxelised() {
    let model = glb(&[(
        "lm_stone",
        [0.6, 0.6, 0.6],
        [0.0, 0.0, -10.0],
        [10.0, 30.0, 0.0],
    )]);
    let fitted = Entry {
        bounds: [0.0, 0.0, 0.0, 10.0, 10.0, 30.0],
        ..entry(vec![])
    };
    assert!(build(&model, at(0, 0, 0.0), &fitted).is_ok());
    let short = Entry {
        bounds: [0.0, 0.0, 0.0, 10.0, 10.0, 20.0],
        ..fitted.clone()
    };
    let why = build(&model, at(0, 0, 0.0), &short).unwrap_err();
    assert!(why.contains("past its indexed bounds"), "{why}");
    let huge = glb(&[(
        "lm_stone",
        [0.6, 0.6, 0.6],
        [0.0, 0.0, -1200.0],
        [1200.0, 10.0, 0.0],
    )]);
    let wide = Entry {
        bounds: [0.0, 0.0, 0.0, 1200.0, 1200.0, 10.0],
        ..fitted
    };
    let why = build(&huge, at(0, 0, 0.0), &wide).unwrap_err();
    assert!(why.contains("too big"), "{why}");
    // Its whole height counts, and how far it reaches below its origin.
    let deep = glb(&[(
        "lm_stone",
        [0.6, 0.6, 0.6],
        [0.0, -8.0, -10.0],
        [10.0, 1015.0, 0.0],
    )]);
    let tall = Entry {
        bounds: [0.0, 0.0, -8.0, 10.0, 10.0, 1015.0],
        ..entry(vec![])
    };
    let why = build(&deep, at(0, 0, 0.0), &tall).unwrap_err();
    assert!(why.contains("too big"), "{why}");
    let sunk = Entry {
        bounds: [0.0, 0.0, -40.0, 10.0, 10.0, 30.0],
        ..entry(vec![])
    };
    let why = build(&model, at(0, 0, 0.0), &sunk).unwrap_err();
    assert!(why.contains("below its origin"), "{why}");
}

#[test]
fn the_colour_factor_is_read_as_the_srgb_it_stores() {
    // As stored in the catalogue's files; read as linear it would come out mid grey.
    let model = glb(&[(
        "lm_black",
        [0.2078, 0.2078, 0.2353],
        [0.0, 0.0, -4.0],
        [4.0, 4.0, 0.0],
    )]);
    let (_, materials) = voxelize_glb_materials(&model, at(0, 0, 0.0), &Work::new()).unwrap();
    assert_eq!(materials[0].factor, (53, 53, 60));
}

fn sloped_editor(bbox: &crate::coordinate_system::cartesian::XZBBox) -> WorldEditor<'_> {
    use crate::ground::test_support::ground_with_land_cover_and_heights;
    use crate::land_cover::LandCoverData;
    let side = 41;
    let lc = LandCoverData {
        grid: vec![vec![0u8; side]; side],
        water_distance: vec![vec![0u8; side]; side],
        water_blend_cache: once_cell::sync::OnceCell::new(),
        beach_tiles: once_cell::sync::OnceCell::new(),
        inland_water: Default::default(),
        width: side,
        height: side,
        cells_per_meter: 1.0,
    };
    // Rising one block every two eastward.
    let heights = vec![(0..side).map(|x| 10.0 + (x / 2) as f32).collect(); side];
    let ground = ground_with_land_cover_and_heights(lc, heights, side, side);
    let llbbox = LLBBox::new(54.6, 9.9, 54.61, 9.91).unwrap();
    let mut editor = WorldEditor::new(std::path::PathBuf::from("/dev/null/unused"), bbox, llbbox);
    editor.set_ground(std::sync::Arc::new(ground));
    editor
}

#[test]
fn a_model_on_a_slope_stands_at_its_middle_ground_on_a_foundation() {
    let bbox =
        crate::coordinate_system::cartesian::XZBBox::rect_from_min_max(0, 0, 40, 40).unwrap();
    let mut editor = sloped_editor(&bbox);
    let mut voxels = Vec::new();
    for x in 10..20 {
        for z in 10..16 {
            for y in 0..5 {
                voxels.push(([x, y, z], BRICK));
            }
        }
    }
    let prescan = PrescanResult {
        suppressed_ids: HashSet::new(),
        placements: vec![Placement {
            entry: entry(vec![]),
            footprint: [10, 10, 19, 15],
            voxels,
        }],
        missed: Vec::new(),
    };
    let ground: Vec<i32> = (10..20).map(|x| editor.get_ground_level(x, 12)).collect();
    let mut sorted = ground.clone();
    sorted.sort_unstable();
    let base = sorted[sorted.len() / 2];
    assert!(
        ground[0] < base && ground[9] > base,
        "the test needs a slope: {ground:?}"
    );
    place_catalogue_models(&mut editor, &prescan, &[0]);
    for (i, x) in (10..20).enumerate() {
        for z in 10..16 {
            let filled = |y: i32| editor.get_block_absolute(x, y, z) == Some(BRICK);
            // The model's own five layers from the base.
            assert!((base..base + 5).all(filled), "column {x},{z}");
            assert!(!filled(base + 5), "column {x},{z} top");
            // Downhill, a foundation from just above the ground to the base.
            assert!(
                (ground[i] + 1..base).all(filled),
                "column {x},{z} foundation"
            );
            assert!(
                !filled(ground[i].min(base - 1)),
                "column {x},{z} below the ground"
            );
        }
    }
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
        let across = map_scale_at(lat0, lon0, ll, &args).unwrap();
        let v = build(
            &model,
            world_transform(&args, ax, az, across),
            &entry(vec![]),
        )
        .unwrap();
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
            let over = overreach(&glb, &entry, &Work::new()).ok();
            if let Err(e) = fits(&glb, &entry, Scale::ONE, &Work::new()) {
                return serde_json::json!({"id": entry.id, "over": over, "gate": e});
            }
            match convert(&glb, at(0, 0, 0.0), &entry, &Work::new()) {
                Ok((v, m, outline)) => {
                    let positions: Vec<[i32; 3]> = v.iter().map(|(p, _)| *p).collect();
                    let f = m.fronts;
                    serde_json::json!({"id": entry.id, "blocks": v.len(), "wall_cells": m.wall_cells,
                        "lit_wall_cells": m.lit_wall_cells, "unmapped": m.unmapped, "over": over,
                        "height": m.height, "fronts": {"cells": f.cells, "glass": f.glass,
                            "wide_glass": f.wide_glass, "top_wall": f.top_wall, "wall_kinds": f.wall_kinds,
                            "painted": f.painted, "grey": f.grey, "pairs": f.pairs, "unlike": f.unlike,
                            "columns": f.columns, "high_columns": f.high_columns},
                        "gate": super::gate::check(&positions, &outline, &m, Scale::ONE).err()})
                }
                Err(e) => serde_json::json!({"id": entry.id, "gate": e}),
            }
        })
        .collect();
    let mut path = std::path::PathBuf::from(list);
    path.set_extension("out.json");
    std::fs::write(path, serde_json::to_vec_pretty(&out).unwrap()).unwrap();
}

/// What a step of the budget takes in the gate at worst: walls a block thick, one pane far off.
#[test]
#[ignore]
fn the_time_the_gate_takes_a_step() {
    let planes = 20;
    let (mut corners, mut tris) = (Vec::new(), Vec::new());
    for k in 0..planes {
        let z = -3.0 * k as f32;
        let at = corners.len() as u32;
        corners.extend([
            [0.0, 0.0, z],
            [900.0, 0.0, z],
            [900.0, 100.0, z],
            [0.0, 100.0, z],
        ]);
        tris.extend([at, at + 1, at + 2, at, at + 2, at + 3]);
    }
    let pane = vec![
        [950.0, 0.0, 0.0],
        [952.0, 0.0, 0.0],
        [952.0, 2.0, 0.0],
        [950.0, 2.0, 0.0],
    ];
    let model = glb_of(&[
        ("lm_brick", [0.6, 0.3, 0.2], corners, tris),
        ("lm_glass", [0.5, 0.6, 0.7], pane, vec![0, 1, 2, 0, 2, 3]),
    ]);
    let mut walls = entry(vec![]);
    walls.bounds = [0.0, 0.0, 0.0, 952.0, 3.0 * planes as f64, 100.0];
    walls.kind = Kind::Building;
    let free = u64::MAX / 2;
    let (work, started) = (Work::of(free), std::time::Instant::now());
    let said = gate_at_one(&model, &walls, &work);
    let (steps, took) = (free - work.left(), started.elapsed());
    println!(
        "the gate ({said:?}): {steps} steps in {took:?}, {:.3} ns a step; a whole budget {:.1} s",
        took.as_nanos() as f64 / steps as f64,
        took.as_secs_f64() * crate::models_3d::voxelize::WORK as f64 / steps as f64
    );
}

#[test]
fn wall_cells_near_a_pane_are_counted_as_cell_by_cell() {
    // Scattered blocks, one in seven of them glass, by a fixed sequence.
    let mut seed = 0x2545_f491_4f6c_dd1du64;
    let mut next = |below: i32| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed % below as u64) as i32
    };
    let sets = [
        (4000, 7, (4, 2)),
        (4000, 400, (4, 2)),
        (900, 30, (8, 4)),
        (2000, 50, (1, 1)),
    ];
    for (cells, glass_in, reach) in sets {
        let mut at: HashMap<[i32; 3], bool> = HashMap::new();
        for _ in 0..cells {
            at.insert([next(40), next(14), next(40)], next(glass_in) == 0);
        }
        let out: Vec<([i32; 3], Block)> = at.keys().map(|p| (*p, STONE_BRICKS)).collect();
        let glass: Vec<bool> = out.iter().map(|(p, _)| at[p]).collect();
        let top = |x: i32, z: i32| {
            at.keys()
                .filter(|q| q[0] == x && q[2] == z)
                .map(|q| q[1])
                .max()
        };
        let (r, ry) = reach;
        let (mut walls, mut lit) = (0, 0);
        for (p, _) in &out {
            let open = [(1, 0), (-1, 0), (0, 1), (0, -1)]
                .iter()
                .any(|(dx, dz)| !at.contains_key(&[p[0] + dx, p[1], p[2] + dz]));
            if !open || top(p[0], p[2]) <= Some(p[1]) {
                continue;
            }
            walls += 1;
            let pane =
                |d: [i32; 3]| at.get(&[p[0] + d[0], p[1] + d[1], p[2] + d[2]]) == Some(&true);
            let near =
                (-ry..=ry).any(|dy| (-r..=r).any(|dx| (-r..=r).any(|dz| pane([dx, dy, dz]))));
            lit += usize::from(near);
        }
        assert!(walls > 20 && lit > 0 && lit < walls, "{walls} {lit}");
        assert_eq!(wall_openings(&out, &glass, reach), (walls, lit));
    }
}
