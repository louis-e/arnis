//! A skylight in open ground is whole glass wherever it stands among the map's elements.
use fastanvil::{Chunk, JavaChunk, Region};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::Command;

type Way<'a> = (u64, &'a str, Vec<[f64; 2]>);

const BBOX: &str = "48.0,11.0,48.0012,11.0017";
const PANE: (u64, &str, [f64; 4]) = (
    1,
    r#"{"building:part": "yes", "window": "skylight"}"#,
    [48.0004, 11.0006, 48.0007, 11.0011],
);
const GARDEN: (u64, &str, [f64; 4]) = (
    2,
    r#"{"leisure": "garden"}"#,
    [48.0001, 11.0001, 48.0010, 11.0015],
);
const PAVED: (u64, &str, [f64; 4]) = (
    3,
    r#"{"highway": "pedestrian", "area": "yes"}"#,
    [48.0003, 11.0008, 48.0009, 11.0014],
);

/// A closed way round a box of south, west, north and east.
fn area((id, tags, [s, w, n, e]): (u64, &str, [f64; 4])) -> Way<'_> {
    (id, tags, vec![[s, w], [s, e], [n, e], [n, w], [s, w]])
}

fn map(ways: &[Way]) -> String {
    let mut elements = Vec::new();
    for (id, tags, points) in ways {
        let open = &points[..points.len() - usize::from(points.first() == points.last())];
        for (i, [lat, lon]) in open.iter().enumerate() {
            elements.push(format!(
                r#"{{"type": "node", "id": {id}{i}, "lat": {lat}, "lon": {lon}}}"#
            ));
        }
        let nodes: Vec<String> = (0..points.len())
            .map(|i| format!("{id}{}", i % open.len()))
            .collect();
        elements.push(format!(
            r#"{{"type": "way", "id": {id}, "tags": {tags}, "nodes": [{}]}}"#,
            nodes.join(",")
        ));
    }
    format!(r#"{{"elements": [{}]}}"#, elements.join(","))
}

fn regions(dir: &Path, found: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap().flatten() {
        let path = entry.path();
        if path.is_dir() {
            regions(&path, found);
        } else if path.extension().is_some_and(|e| e == "mca")
            && dir.file_name().is_some_and(|n| n == "region")
        {
            found.push(path);
        }
    }
}

type Blocks = BTreeMap<(i64, isize, i64), String>;

/// Every block but air of the world made from `ways` in `bbox`.
fn world_in(bbox: &str, more: &[&str], ways: &[Way]) -> Blocks {
    let tmp = tempfile::tempdir().unwrap();
    let (file, out) = (tmp.path().join("map.json"), tmp.path().join("out"));
    std::fs::create_dir_all(&out).unwrap();
    std::fs::write(&file, map(ways)).unwrap();
    // A proxy nobody listens at: without land cover the ground is plain and nothing is fetched.
    let mut arnis = Command::new(env!("CARGO_BIN_EXE_arnis"));
    for var in ["NO_PROXY", "no_proxy", "ALL_PROXY", "all_proxy"] {
        arnis.env_remove(var);
    }
    let run = arnis
        .env("ARNIS_CACHE_ROOT", tmp.path().join("cache"))
        .env("HTTPS_PROXY", "http://127.0.0.1:1")
        .env("HTTP_PROXY", "http://127.0.0.1:1")
        .env("https_proxy", "http://127.0.0.1:1")
        .env("http_proxy", "http://127.0.0.1:1")
        .args(["--no-update-check", "--overture=false"])
        .args(more)
        .args(["--canopy-height=false", "--christmas", "off"])
        .args(["--mode", "geo-only", "--bbox", bbox])
        .arg("--file")
        .arg(&file)
        .arg("--output-dir")
        .arg(&out)
        .output()
        .expect("run arnis");
    let said = String::from_utf8_lossy(&run.stderr);
    assert!(run.status.success(), "{said}");
    let mut files = Vec::new();
    regions(&out, &mut files);
    let mut found = Blocks::new();
    for path in files {
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        let at: Vec<i64> = name.split('.').filter_map(|n| n.parse().ok()).collect();
        let mut region = Region::from_stream(std::fs::File::open(&path).unwrap()).unwrap();
        for chunk in region.iter() {
            let chunk = chunk.unwrap();
            let blocks = JavaChunk::from_bytes(&chunk.data).unwrap();
            let x0 = at[0] * 512 + chunk.x as i64 * 16;
            let z0 = at[1] * 512 + chunk.z as i64 * 16;
            for (x, z) in (0..256).map(|i| (i / 16, i % 16)) {
                for y in blocks.y_range() {
                    let block = blocks.block(x, y, z);
                    if let Some(b) = block.filter(|b| b.name() != "minecraft:air") {
                        let b = b.encoded_description().to_string();
                        found.insert((x0 + x as i64, y, z0 + z as i64), b);
                    }
                }
            }
        }
    }
    found
}

fn world(ways: &[Way]) -> Blocks {
    world_in(BBOX, &["--no-3d"], ways)
}

/// The columns of the glass, each checked for the floor under it and open air over it.
fn glass(world: &Blocks) -> BTreeSet<(i64, i64)> {
    let is = |at: (i64, isize, i64), name: &str| world.get(&at).is_some_and(|b| b.contains(name));
    let panes = world.keys().filter(|&&(x, y, z)| {
        is((x, y, z), "light_gray_stained_glass") && is((x, y - 1, z), "gray_concrete")
    });
    panes
        .map(|&(x, y, z)| {
            assert!((1..4).all(|up| !world.contains_key(&(x, y + up, z))));
            (x, z)
        })
        .collect()
}

#[test]
fn a_skylight_is_whole_before_and_after_a_garden_and_a_square() {
    let first = glass(&world(&[area(PANE), area(GARDEN), area(PAVED)]));
    let last = glass(&world(&[area(PAVED), area(GARDEN), area(PANE)]));
    assert_eq!(first, last);
    let span = |of: fn(&(i64, i64)) -> i64| {
        let (lo, hi) = (first.iter().map(of).min(), first.iter().map(of).max());
        (hi.unwrap() - lo.unwrap() + 1) as usize
    };
    let (wide, deep) = (span(|c| c.0), span(|c| c.1));
    assert!(wide > 30 && deep > 30, "{wide} by {deep}");
    assert_eq!(first.len(), wide * deep, "holes in the glass");
}

#[test]
fn what_crosses_a_skylight_stays_as_it_is_without_one() {
    let bare = world(&[]);
    let whole = glass(&world(&[area(PANE)])).len();
    for tags in [
        r#"{"railway": "tram"}"#,
        r#"{"railway": "rail"}"#,
        r#"{"highway": "residential", "sidewalk": "no"}"#,
        r#"{"barrier": "fence"}"#,
        r#"{"barrier": "wall"}"#,
    ] {
        let line = (5, tags, vec![[48.00055, 11.0002], [48.00055, 11.0015]]);
        let alone = world(std::slice::from_ref(&line));
        let across = world(&[area(PANE), line]);
        let own: Vec<_> = alone
            .iter()
            .filter(|(at, b)| bare.get(at) != Some(b))
            .collect();
        assert!(own.len() > 60, "{tags}");
        for (at, block) in own {
            assert_eq!(across.get(at), Some(block), "{tags} at {at:?}");
        }
        let left = glass(&across).len();
        assert!(
            left < whole && left * 2 > whole,
            "{tags}: {left} of {whole}"
        );
    }
}

#[test]
fn a_landmark_over_a_skylight_stands_as_without_it() {
    // The Elizabeth Tower, on its built-in model, in a square of glass.
    let bbox = "51.5002,-0.1254,51.5012,-0.1238";
    let square = (
        1,
        r#"{"building:part": "yes", "window": "skylight"}"#,
        [51.50055, -0.12481, 51.50085, -0.12433],
    );
    let with = world_in(bbox, &[], &[area(square)]);
    let without = world_in(bbox, &[], &[]);
    assert!(without.keys().any(|at| at.1 > 0), "no tower");
    assert!(with == without);
}

#[test]
fn a_skylight_on_a_building_is_built_as_the_part_without_the_tag() {
    let (id, _, at) = PANE;
    let on = [48.0002, 11.0003, 48.0009, 11.0014];
    for house in [
        r#"{"building": "yes", "building:levels": "4"}"#,
        r#"{"building:part": "yes", "building:levels": "2"}"#,
    ] {
        let house = (9, house, on);
        let tagged = world(&[area(house), area(PANE)]);
        let plain = world(&[area(house), area((id, r#"{"building:part": "yes"}"#, at))]);
        assert!(tagged == plain, "{}", house.1);
        assert!(tagged.keys().any(|k| k.1 > -55));
    }
}
