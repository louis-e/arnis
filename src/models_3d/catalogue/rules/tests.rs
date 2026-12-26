use super::super::placement::tests::glb;
use super::*;

fn tags(pairs: &[(&str, &str)]) -> Tags {
    pairs
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect()
}

fn record(replaced: &[(&str, u64)]) -> Record {
    Record {
        id: "15/1/2/a".into(),
        title: "A".into(),
        lat: 50.0,
        lon: 10.0,
        replaced: replaced.iter().map(|(k, i)| (k.to_string(), *i)).collect(),
        license: "CC0 1.0".into(),
        license_url: "https://creativecommons.org/publicdomain/zero/1.0/".into(),
        credit: "c".into(),
        page: "https://immersivemap.dev/models/1/2/a/".into(),
        url: "u".into(),
        sha256: "s".into(),
        bytes: 1,
        updated: String::new(),
    }
}

fn seen(sets: &[&[(&str, &str)]]) -> Seen {
    Seen {
        tags: sets.iter().map(|t| tags(t)).collect(),
        ..Seen::default()
    }
}

/// A model `side` metres square and `h` high with its south-west corner at the anchor.
fn boxed(side: f64, h: f64, triangles: usize) -> Measured {
    Measured {
        bounds: [0.0, 0.0, 0.0, side, side, h],
        triangles,
        overlap: None,
    }
}

fn drawn(r: &Raster) -> String {
    let rows: Vec<String> = r
        .cells
        .chunks(r.side)
        .map(|row| row.iter().map(|&c| if c { '#' } else { '.' }).collect())
        .collect();
    rows.join("/")
}

fn raster(rows: &str) -> Raster {
    let side = rows.split('/').count();
    Raster {
        side,
        cells: rows
            .chars()
            .filter(|c| *c != '/')
            .map(|c| c == '#')
            .collect(),
    }
}

#[test]
fn polygons_are_drawn_as_the_bakes_drawing_library_draws_them() {
    // Each as Pillow 13 fills it on a 12 by 12 image.
    let cases: [(&[[f64; 2]], &str); 7] = [
        (&[[1.7, 1.2], [9.9, 2.6], [4.5, 9.8]], "............/.#........../.#########../..#######.../..#######.../...#####..../...####...../...###....../....##....../....#......./............/............"),
        (&[[0.0, 3.0], [6.0, 4.0], [9.0, 4.0]], "............/............/............/######....../......####../............/............/............/............/............/............/............"),
        (&[[8.0, 4.0], [8.0, 5.0], [0.0, 6.0]], "............/............/............/............/........#.../....#####.../####......../............/............/............/............/............"),
        (&[[0.0, 11.0], [11.0, 6.0], [1.0, 9.0]], "............/............/............/............/............/............/..........##/........##../....####..../.####......./.##........./#..........."),
        (&[[2.0, 9.0], [8.0, 5.0], [9.0, 8.0]], "............/............/............/............/............/........#.../.......##.../.....#####../....######../..##......../............/............"),
        (&[[4.0, 1.0], [10.0, 5.0], [0.0, 3.0]], "............/....#......./..####....../########..../.....####.../..........#./............/............/............/............/............/............"),
        (&[[1.0, 1.0], [10.0, 1.0], [10.0, 10.0], [6.0, 10.0], [6.0, 5.0], [3.0, 5.0], [3.0, 10.0], [1.0, 10.0], [1.0, 1.0]], "............/.##########./.##########./.##########./.##########./.##########./.###..#####./.###..#####./.###..#####./.###..#####./.###..#####./............"),
    ];
    for (pts, want) in cases {
        let mut r = Raster::new(12);
        let cells: Vec<(i32, i32)> = pts.iter().map(|p| (p[0] as i32, p[1] as i32)).collect();
        r.polygon(&cells, true);
        assert_eq!(drawn(&r), want, "{pts:?}");
    }
    // An inner ring is drawn empty over what is there; past the grid nothing is drawn.
    let mut r = Raster::new(6);
    r.polygon(&[(0, 0), (5, 0), (5, 5), (0, 5)], true);
    r.polygon(&[(2, 2), (3, 2), (3, 3), (2, 3)], false);
    r.polygon(&[(4, 4), (9, 4), (9, 9), (4, 9)], true);
    assert_eq!(drawn(&r), "######/######/##..##/##..##/######/######");
}

#[test]
fn closing_and_growing_follow_the_four_cells_beside_each() {
    let src = raster(
        "........#/........./..##.##../..##.##../..##.##../..##.##../..##.##../........./.........",
    );
    let closed = src.stepped(true).stepped(false);
    assert_eq!(
        drawn(&closed),
        "........./........./..##.##../..#####../..#####../..#####../..##.##../........./........."
    );
    assert_eq!(
        drawn(&src.grown(3)),
        ".########/#########/#########/#########/#########/#########/#########/#########/.#######."
    );
}

#[test]
fn a_footprint_is_measured_against_the_outlines_it_replaces() {
    // A 20 m box, as the two triangles of its roof.
    let roof = |x0: f32, x1: f32| -> Vec<[[f32; 3]; 3]> {
        vec![
            [[x0, 8.0, 0.0], [x1, 8.0, 0.0], [x1, 0.0, -20.0]],
            [[x0, 8.0, 0.0], [x1, 0.0, -20.0], [x0, 8.0, -20.0]],
        ]
    };
    let square = |e0: f64, e1: f64| vec![[e0, 0.0], [e1, 0.0], [e1, 20.0], [e0, 20.0], [e0, 0.0]];
    let m = measure(
        &roof(0.0, 20.0),
        &[(false, square(0.0, 20.0))],
        &Work::new(),
    )
    .unwrap();
    assert_eq!(m.bounds, [0.0, 0.0, 0.0, 20.0, 20.0, 8.0]);
    assert_eq!(m.triangles, 2);
    let (iou, outside) = m.overlap.unwrap();
    assert!(iou > 0.97 && outside == 0.0, "{iou} {outside}");
    // Half off its outline: a third in common, and most of the other half beyond its reach.
    let m = measure(
        &roof(10.0, 30.0),
        &[(false, square(0.0, 20.0))],
        &Work::new(),
    )
    .unwrap();
    let (iou, outside) = m.overlap.unwrap();
    assert!((iou - 1.0 / 3.0).abs() < 0.02, "{iou}");
    assert!((outside - 0.42).abs() < 0.03, "{outside}");
    // A courtyard is no part of the outline.
    let yard = vec![
        [5.0, 5.0],
        [15.0, 5.0],
        [15.0, 15.0],
        [5.0, 15.0],
        [5.0, 5.0],
    ];
    let rings = [(false, square(0.0, 20.0)), (true, yard)];
    let (iou, _) = measure(&roof(0.0, 20.0), &rings, &Work::new())
        .unwrap()
        .overlap
        .unwrap();
    assert!((iou - 0.75).abs() < 0.03, "{iou}");
    // No outline, or one too short to enclose anything: nothing to measure against.
    assert_eq!(
        measure(&roof(0.0, 20.0), &[], &Work::new())
            .unwrap()
            .overlap,
        None
    );
    let line = [(false, vec![[0.0, 0.0], [20.0, 0.0]])];
    assert_eq!(
        measure(&roof(0.0, 20.0), &line, &Work::new())
            .unwrap()
            .overlap,
        None
    );
    assert!(measure(&[], &[], &Work::new()).is_err());
    // Drawing the footprint is work a file can lengthen: it comes out of the model's budget.
    let within = Work::new();
    assert!(measure(&roof(0.0, 20.0), &rings, &within).is_ok());
    let cost = crate::models_3d::voxelize::WORK - within.left();
    let short = measure(&roof(0.0, 20.0), &rings, &Work::of(cost - 1));
    assert!(short.unwrap_err().contains("work"));
    let often: Vec<_> = roof(0.0, 20.0).repeat(500);
    assert!(measure(&often, &rings, &Work::of(3 * cost)).is_err());
    let far = [(false, square(0.0, 4000.0))];
    assert!(measure(&roof(0.0, 20.0), &far, &Work::new())
        .unwrap_err()
        .contains("too large"));
}

#[test]
fn lengths_are_read_as_the_tags_spell_them() {
    for (text, want) in [
        ("12", Some(12.0)),
        (" 12.5 m", Some(12.5)),
        ("12,5", Some(12.5)),
        ("9;12", Some(9.0)),
        ("-3", Some(-3.0)),
        ("12 ft", None),
        ("", None),
        ("high", None),
    ] {
        assert_eq!(parse_m(text), want, "{text:?}");
    }
    let sets = [
        tags(&[("height", "9")]),
        tags(&[("height", "tall")]),
        tags(&[("height", "14 m"), ("building:part", "yes")]),
        tags(&[("building:levels", "3")]),
    ];
    assert_eq!(largest_of(sets.iter(), "height"), 14.0);
    assert_eq!(largest_of(sets.iter(), "building:levels"), 3.0);
    assert_eq!(largest_of(sets.iter(), "roof:height"), 0.0);
    let f = tag_facts(&sets);
    assert_eq!(
        (f.parts, f.part_height, f.landmark, f.listed),
        (1, 14.0, false, false)
    );
    assert_eq!(tenth(12.25), 12.2);
    assert_eq!(tenth(0.15), 0.1);
    assert_eq!(tenth(-3.06), -3.1);
}

#[test]
fn tags_alone_rule_a_model_out_before_it_is_downloaded() {
    let r = record(&[("way", 1)]);
    let none: Vec<String> = Vec::new();
    assert_eq!(
        early(&seen(&[&[("amenity", "place_of_worship")]]), &r),
        none
    );
    assert_eq!(
        early(&seen(&[&[("building", "yes"), ("wikidata", "Q1")]]), &r),
        none
    );
    assert_eq!(
        early(&seen(&[&[("building", "yes"), ("wikipedia", "")]]), &r),
        none
    );
    assert_eq!(
        early(&seen(&[&[("building", "yes")]]), &r),
        ["R4 not notable"]
    );
    assert_eq!(early(&seen(&[]), &r), ["R2 overlap", "R4 not notable"]);
    let part: &[(&str, &str)] = &[("building:part", "yes")];
    let church: &[(&str, &str)] = &[("building", "church")];
    let many = [church, part, part, part, part, part, part, part, part];
    assert_eq!(early(&seen(&many), &r), ["R5 OSM parts"]);
    let mut high = many.to_vec();
    high[3] = &[("building:part", "yes"), ("height", "20")];
    assert_eq!(early(&seen(&high), &r), none);
    assert_eq!(early(&seen(&many[..8]), &r), none, "seven parts");
    // What another source of Arnis builds.
    let dmr: &[(&str, &str)] = &[("building", "church"), ("3dmr", "120")];
    assert_eq!(early(&seen(&[dmr]), &r), ["covered"]);
    let unreviewed: &[(&str, &str)] = &[("building", "church"), ("3dmr", "109")];
    assert_eq!(early(&seen(&[unreviewed]), &r), none);
    let school: &[(&str, &str)] = &[("man_made", "tower"), ("wikidata", " Q1000623 ")];
    assert!(crate::models_3d::wikidata::has_model("Q1000623"));
    assert_eq!(early(&seen(&[school]), &r), ["covered"]);
    let stadium = record(&[("way", 419_656_920)]);
    assert_eq!(early(&seen(&[church]), &stadium), ["covered"]);
}

#[test]
fn a_measured_model_is_judged_rule_by_rule() {
    let r = record(&[("way", 1)]);
    let church: &[(&str, &str)] = &[("building", "church")];
    let judged = |s: &Seen, m: &Measured| judge(&r, s, m).0;
    let none: Vec<String> = Vec::new();
    assert_eq!(judged(&seen(&[church]), &boxed(20.0, 30.0, 5000)), none);
    // R2: the footprint against the outlines.
    let off = |iou, outside| Measured {
        overlap: Some((iou, outside)),
        ..boxed(20.0, 30.0, 5000)
    };
    assert_eq!(judged(&seen(&[church]), &off(0.59, 0.0)), ["R2 overlap"]);
    assert_eq!(judged(&seen(&[church]), &off(0.9, 0.16)), ["R2 overlap"]);
    assert_eq!(judged(&seen(&[church]), &off(0.6, 0.15)), none);
    // R3: the mapped height, else the mapped levels.
    let tall: &[(&str, &str)] = &[("building", "church"), ("height", "40")];
    assert_eq!(
        judged(&seen(&[tall]), &boxed(20.0, 30.0, 5000)),
        ["R3 height"]
    );
    assert_eq!(judged(&seen(&[tall]), &boxed(20.0, 32.0, 5000)), none);
    assert_eq!(judged(&seen(&[tall]), &boxed(20.0, 50.0, 5000)), none);
    assert_eq!(
        judged(&seen(&[tall]), &boxed(20.0, 50.1, 5000)),
        ["R3 height"]
    );
    let floors: &[(&str, &str)] = &[("building", "church"), ("building:levels", "2")];
    assert_eq!(
        judged(&seen(&[floors]), &boxed(20.0, 30.0, 5000)),
        ["R3 height"]
    );
    assert_eq!(judged(&seen(&[floors]), &boxed(20.0, 16.0, 5000)), none);
    let both: &[(&str, &str)] = &[
        ("building", "church"),
        ("height", "30"),
        ("building:levels", "2"),
    ];
    assert_eq!(
        judged(&seen(&[both]), &boxed(20.0, 30.0, 5000)),
        none,
        "height first"
    );
    let unread: &[(&str, &str)] = &[("building", "church"), ("height", "nan")];
    assert_eq!(
        judged(&seen(&[unread]), &boxed(20.0, 30.0, 5000)),
        ["R3 height"]
    );
    // R4: a building that is only listed must be large, and no curtain-wall tower.
    let listed: &[(&str, &str)] = &[("building", "yes"), ("wikidata", "Q1")];
    assert_eq!(
        judged(&seen(&[listed]), &boxed(20.0, 30.0, 5000)),
        ["R4 not notable"]
    );
    assert_eq!(judged(&seen(&[listed]), &boxed(20.0, 40.0, 5000)), none);
    assert_eq!(judged(&seen(&[listed]), &boxed(50.0, 30.0, 5000)), none);
    assert_eq!(
        judged(&seen(&[listed]), &boxed(50.0, 60.0, 5000)),
        ["R4 not notable"]
    );
    // R5: many mapped parts, unless the model stands well above them.
    let part: &[(&str, &str)] = &[("building:part", "yes"), ("height", "20")];
    let parts = [church, part, part, part, part, part, part, part, part];
    assert_eq!(
        judged(&seen(&parts), &boxed(20.0, 24.0, 5000)),
        ["R5 OSM parts"]
    );
    assert_eq!(
        judged(&seen(&parts), &boxed(20.0, 26.5, 5000)),
        ["R3 height"]
    );
    // R6: a plain box.
    assert_eq!(
        judged(&seen(&[church]), &boxed(20.0, 30.0, 499)),
        ["R6 plain box"]
    );
    assert_eq!(
        judged(&seen(&[church]), &boxed(20.0, 5.9, 5000)),
        ["R6 plain box"]
    );
    // Every rule that holds is named, in the bake's order.
    let poor: &[(&str, &str)] = &[("building", "yes"), ("height", "90")];
    assert_eq!(
        judged(&seen(&[poor]), &off(0.2, 0.5)),
        ["R2 overlap", "R3 height", "R4 not notable"]
    );
    // Where a bundled landmark stands (Olympiastadion München).
    let munich = Record {
        lat: 48.173_102_3,
        lon: 11.546_496_1,
        ..record(&[("way", 1)])
    };
    assert_eq!(
        judge(&munich, &seen(&[church]), &boxed(20.0, 30.0, 5000)).0,
        ["covered"]
    );
}

#[test]
fn the_kind_and_the_measures_of_a_model_that_passes() {
    let b = [0.0, 0.0, 0.0, 20.0, 20.0, 30.0];
    let kind = |t: &[(&str, &str)], b: &[f64; 6]| kind_of(&[tags(t)], b);
    assert_eq!(kind(&[("amenity", "place_of_worship")], &b), Kind::Worship);
    assert_eq!(
        kind(&[("building", "chapel"), ("historic", "memorial")], &b),
        Kind::Worship
    );
    assert_eq!(kind(&[("memorial", "statue")], &b), Kind::Monument);
    assert_eq!(kind(&[("tourism", "artwork")], &b), Kind::Monument);
    assert_eq!(kind(&[("man_made", "tower")], &b), Kind::Tower);
    assert_eq!(kind(&[("building", "yes")], &b), Kind::Building);
    assert_eq!(
        kind(&[("building", "yes")], &[0.0, 0.0, 0.0, 10.0, 12.0, 30.1]),
        Kind::Tower
    );
    let s = Seen {
        outline: vec![vec![[0.04, -0.06], [20.25, 0.15], [20.0, 20.0]]],
        ..seen(&[&[("building", "church")]])
    };
    let m = Measured {
        bounds: [-0.04, 0.26, -1.25, 19.96, 20.0, 30.349],
        ..boxed(20.0, 30.0, 5000)
    };
    let facts = judge(&record(&[("way", 1)]), &s, &m).1.unwrap();
    assert_eq!(facts.bounds, [-0.0, 0.3, -1.2, 20.0, 20.0, 30.3]);
    assert_eq!(facts.outline, [[[0.0, -0.1], [20.2, 0.1], [20.0, 20.0]]]);
    assert_eq!(facts.kind, Kind::Worship);
}

fn osm(elements: serde_json::Value) -> OsmData {
    serde_json::from_value(serde_json::json!({ "elements": elements })).unwrap()
}

#[test]
fn the_map_data_of_an_area_gives_the_tags_and_outlines_of_the_listed_elements() {
    let node = |id: u64, lat: f64, lon: f64| serde_json::json!({"type": "node", "id": id, "lat": lat, "lon": lon});
    let (lat, lon) = (50.0, 10.0);
    let north = 20.0 / 110_540.0;
    let east = 20.0 / (111_320.0 * 50.0f64.to_radians().cos());
    let data = osm(serde_json::json!([
        node(1, lat, lon), node(2, lat, lon + east), node(3, lat + north, lon + east), node(4, lat + north, lon),
        node(5, lat + north / 4.0, lon + east / 4.0), node(6, lat + north / 4.0, lon + east / 2.0),
        node(7, lat + north / 2.0, lon + east / 2.0),
        {"type": "node", "id": 8, "lat": lat, "lon": lon, "tags": {"historic": "memorial"}},
        {"type": "way", "id": 10, "nodes": [1, 2, 3], "tags": {"building": "church", "height": "30"}},
        {"type": "way", "id": 11, "nodes": [3, 4, 1]},
        {"type": "way", "id": 12, "nodes": [5, 6, 7, 5], "tags": {"building:part": "yes"}},
        {"type": "way", "id": 13, "nodes": [1, 2, 3, 4, 1], "tags": {"building": "yes"}},
        {"type": "way", "id": 13, "nodes": [1, 2], "tags": {"building": "twice"}},
        {"type": "way", "id": 14, "nodes": [1, 2, 99, 1], "tags": {"building": "yes"}},
        {"type": "relation", "id": 20, "tags": {"type": "multipolygon", "building": "yes", "wikidata": "Q1"},
            "members": [{"type": "way", "ref": 10, "role": "outer"}, {"type": "way", "ref": 11, "role": ""},
                {"type": "way", "ref": 12, "role": "inner"}, {"type": "node", "ref": 8, "role": "label"}]},
        {"type": "relation", "id": 21, "tags": {"type": "building"},
            "members": [{"type": "way", "ref": 13, "role": "outline"}, {"type": "way", "ref": 12, "role": "part"}]},
        {"type": "relation", "id": 22, "tags": {"type": "multipolygon"},
            "members": [{"type": "way", "ref": 13, "role": "outer"}, {"type": "way", "ref": 98, "role": "outer"}]},
    ]));
    let of = |replaced: &[(&str, u64)]| {
        let r = record(replaced);
        survey(&data, [&r].into_iter()).remove(&r.id)
    };
    // A relation: its ways joined into rings by role, its own tags only.
    let s = of(&[("relation", 20)]).unwrap();
    assert_eq!(
        s.tags,
        [tags(&[
            ("type", "multipolygon"),
            ("building", "yes"),
            ("wikidata", "Q1")
        ])]
    );
    assert_eq!(
        (s.rings.len(), s.rings[0].0, s.rings[1].0),
        (2, false, true)
    );
    assert_eq!(
        (s.rings[0].1.len(), s.rings[1].1.len(), s.outline.len()),
        (5, 4, 1)
    );
    let corner = s.rings[0]
        .1
        .iter()
        .fold([0.0f64; 2], |m, p| [m[0].max(p[0]), m[1].max(p[1])]);
    assert!(
        (corner[0] - 20.0).abs() < 1e-6 && (corner[1] - 20.0).abs() < 1e-6,
        "{corner:?}"
    );
    // A building relation gives its members' tags too; a part's ring is no outline.
    let s = of(&[("relation", 21), ("way", 12), ("node", 8)]).unwrap();
    assert_eq!(s.tags.len(), 5);
    assert_eq!(
        s.tags[1],
        tags(&[("building", "yes")]),
        "the first copy of a way"
    );
    assert_eq!(s.tags[4], tags(&[("historic", "memorial")]));
    assert_eq!(
        (s.rings.len(), s.outline.len()),
        (3, 2),
        "the part's own ring is no outline"
    );
    // Only parts: their rings are the outline.
    let s = of(&[("way", 12)]).unwrap();
    assert_eq!((s.rings.len(), s.outline.len()), (1, 1));
    // An open way has tags and no ring.
    let s = of(&[("way", 10)]).unwrap();
    assert!(s.rings.is_empty() && s.tags.len() == 1);
    // Whatever the map data lacks, an element, a member, a node: what is there is read.
    for part in [
        &[("way", 13), ("way", 77)][..],
        &[("relation", 22)],
        &[("way", 14)],
        &[("way", 13), ("node", 9)],
    ] {
        let s = of(part).unwrap();
        assert!(!s.tags.is_empty(), "{part:?}");
    }
    assert!(
        of(&[("way", 77), ("relation", 10)]).is_none(),
        "nothing of it in the map data"
    );
}

#[test]
fn ways_are_joined_end_to_end_into_rings() {
    let rings = join_rings(vec![
        vec![1, 2, 3],
        vec![5, 4, 3],
        vec![5, 6, 1],
        vec![7, 8, 9, 7],
        vec![],
    ]);
    assert_eq!(rings.len(), 2);
    assert_eq!(rings[0], [7, 8, 9, 7]);
    assert_eq!(
        (rings[1].len(), rings[1].first(), rings[1].last()),
        (7, Some(&5), Some(&5))
    );
    assert!(
        join_rings(vec![vec![1, 2, 3], vec![3, 4]]).is_empty(),
        "never closed"
    );
}

#[test]
fn a_file_is_judged_whole_and_a_model_that_passes_carries_its_measures() {
    // A tower 12 m square and 24 m high on its outline, of more triangles than a plain box.
    let mut prims: Vec<super::super::placement::tests::Prim> = Vec::new();
    for i in 0..48 {
        let y = i as f32 * 0.5;
        prims.push((
            "lm_stone",
            [0.6, 0.6, 0.6],
            [0.0, y, -12.0],
            [12.0, y + 0.5, 0.0],
        ));
    }
    let model = glb(&prims);
    let outline = vec![
        [0.0, 0.0],
        [12.0, 0.0],
        [12.0, 12.0],
        [0.0, 12.0],
        [0.0, 0.0],
    ];
    let tower = Seen {
        rings: vec![(false, outline.clone())],
        outline: vec![outline],
        ..seen(&[&[("man_made", "tower")]])
    };
    let r = record(&[("way", 1)]);
    let verdict = verdict(&r, &tower, &model);
    let Verdict::Pass(facts) = verdict else {
        panic!("{verdict:?}");
    };
    assert_eq!(facts.bounds, [0.0, 0.0, 0.0, 12.0, 12.0, 24.0]);
    assert_eq!((facts.kind, facts.outline.len()), (Kind::Tower, 1));
    // The same file for an ordinary building: the map's rules pass, the gate holds its blind walls against it.
    let hall = Seen {
        tags: vec![tags(&[("building", "yes"), ("tourism", "attraction")])],
        ..tower.clone()
    };
    let verdict = super::verdict(&r, &hall, &model);
    let Verdict::Refused(why) = verdict else {
        panic!("{verdict:?}");
    };
    assert!(why.starts_with("R8 ") && why.contains("blind"), "{why}");
    // A rule of the map data ends it before the conversion.
    let plain = Seen {
        tags: vec![tags(&[("building", "yes")])],
        ..tower
    };
    let verdict = super::verdict(&r, &plain, &model);
    assert_eq!(verdict, Verdict::Refused("R4 not notable".into()));
    let verdict = super::verdict(&r, &plain, b"not a model");
    assert!(matches!(verdict, Verdict::Refused(_)));
}

#[test]
fn a_file_that_outruns_its_budget_at_any_step_is_refused() {
    let prims: Vec<super::super::placement::tests::Prim> = (0..48)
        .map(|i| {
            let y = i as f32 * 0.5;
            ("lm_stone", [0.6; 3], [0.0, y, -12.0], [12.0, y + 0.5, 0.0])
        })
        .collect();
    let model = glb(&prims);
    let outline = vec![
        [0.0, 0.0],
        [12.0, 0.0],
        [12.0, 12.0],
        [0.0, 12.0],
        [0.0, 0.0],
    ];
    let tower = Seen {
        rings: vec![(false, outline.clone())],
        outline: vec![outline],
        ..seen(&[&[("man_made", "tower")]])
    };
    let r = record(&[("way", 1)]);
    // What reading, measuring and the gate take of the budget, one after the other.
    let work = Work::new();
    let tris = crate::models_3d::voxelize::glb_triangles(&model, &work).unwrap();
    let read = crate::models_3d::voxelize::WORK - work.left();
    measure(&tris, &tower.rings, &work).unwrap();
    let measured = crate::models_3d::voxelize::WORK - work.left();
    assert!(matches!(
        verdict_within(&r, &tower, &model, &work),
        Verdict::Pass(_)
    ));
    let whole = verdict_within(&r, &tower, &model, &Work::new());
    assert!(matches!(whole, Verdict::Pass(_)));
    for (steps, said) in [
        (read - 1, "it takes too much work"),
        (measured - 1, "it takes too much work"),
        (measured + 1, "R8 it takes too much work"),
    ] {
        let verdict = verdict_within(&r, &tower, &model, &Work::of(steps));
        assert_eq!(verdict, Verdict::Refused(said.into()), "{steps}");
    }
}

#[test]
fn the_rule_version_stands_for_the_numbers_a_verdict_hangs_on() {
    use sha2::{Digest, Sha256};
    let sum = Sha256::digest(numbers().as_bytes());
    let print: String = sum.iter().take(8).map(|b| format!("{b:02x}")).collect();
    assert_eq!(
        (RULES, print.as_str()),
        (1, "e53759f5bf4e480e"),
        "a number that decides a verdict has changed: raise RULES in rules.rs, rebuild the \
         built-in list, and write the new pair here"
    );
}

/// Run over the files of the bake this one replaced: `ARNIS_CATALOGUE_CHECK=<input.json>` names
/// every listed model with that bake's verdict on it, the elements it read and the model files
/// at hand. Each is judged here by the rules; what differs is written beside the input and fails.
#[test]
#[ignore]
fn the_bakes_verdicts() {
    use rayon::prelude::*;
    let Some(input) = std::env::var_os("ARNIS_CATALOGUE_CHECK") else {
        return;
    };
    let input: serde_json::Value = serde_json::from_slice(&std::fs::read(&input).unwrap()).unwrap();
    let data: OsmData =
        serde_json::from_slice(&std::fs::read(input["osm"].as_str().unwrap()).unwrap()).unwrap();
    let models = input["models"].as_array().unwrap();
    let records: Vec<Record> = models
        .iter()
        .map(|m| serde_json::from_value(m["record"].clone()).unwrap())
        .collect();
    let seen = survey(&data, records.iter());
    let kept: HashMap<String, Verdict> = super::super::list::SEED_LIST.verdicts().collect();
    let rows: Vec<serde_json::Value> = models
        .par_iter()
        .zip(&records)
        .map(|(m, record)| {
            let bake = &m["bake"];
            let blank = Seen::default();
            let s = seen.get(&record.id).unwrap_or(&blank);
            let mut row = serde_json::json!({"id": record.id});
            let reasons: Vec<String> = if let Some(fault) = record.fault() {
                vec![format!("R1 {fault}")]
            } else if let Some(path) = m["glb"].as_str() {
                let glb = std::fs::read(path).unwrap();
                let (work, started) = (Work::new(), std::time::Instant::now());
                let tris = crate::models_3d::voxelize::glb_triangles(&glb, &work).unwrap();
                let measured = measure(&tris, &s.rings, &work).unwrap();
                let (mut reasons, facts) = judge(record, s, &measured);
                let first = early(s, record);
                row["early_holds"] = first.iter().all(|r| reasons.contains(r)).into();
                row["triangles"] = measured.triangles.into();
                row["bounds"] = serde_json::json!(measured.bounds);
                row["overlap"] = serde_json::json!(measured.overlap);
                if let Some(facts) = facts {
                    let entry = Entry::new(record, &facts);
                    if let Err(why) = super::super::placement::gate_at_one(&glb, &entry, &work) {
                        reasons.push(format!("R8 {why}"));
                    }
                    row["facts"] = serde_json::to_value(&facts).unwrap();
                }
                row["work"] = (crate::models_3d::voxelize::WORK - work.left()).into();
                row["seconds"] = started.elapsed().as_secs_f64().into();
                // The built-in list holds this verdict under the file's key.
                let kept = kept.get(&record.verdict_key());
                row["kept"] = match kept {
                    Some(Verdict::Pass(_)) => reasons.is_empty(),
                    Some(Verdict::Refused(why)) => *why == reasons.join(", "),
                    None => false,
                }
                .into();
                reasons
            } else {
                early(s, record)
            };
            // A record of more elements than a building has is refused unjudged; that bake judged it.
            let crowded = record.fault().is_some_and(|f| f.contains("more elements"));
            row["same"] = (serde_json::json!(reasons) == bake["reject"]
                || crowded
                || reasons.first().is_some_and(|r| r.starts_with("R1 "))
                    && bake["reject"][0]
                        .as_str()
                        .is_some_and(|b| b.starts_with("R1 ")))
            .into();
            row["reasons"] = reasons.into();
            row["bake"] = bake["reject"].clone();
            row
        })
        .collect();
    let differ = rows.iter().filter(|r| r["same"] != true).count();
    let unkept = rows.iter().filter(|r| r["kept"] == false).count();
    let out = std::env::var_os("ARNIS_CATALOGUE_CHECK").unwrap();
    let mut path = std::path::PathBuf::from(out);
    path.set_extension("out.json");
    std::fs::write(&path, serde_json::to_vec_pretty(&rows).unwrap()).unwrap();
    println!(
        "{} models judged, {differ} verdicts differ from the bake's",
        rows.len()
    );
    println!("{unkept} verdicts are not in the built-in list as judged here");
    let costliest = rows.iter().max_by_key(|r| r["work"].as_u64());
    if let Some(r) = costliest {
        println!(
            "the costliest verdict took {} steps of {} ({}, {:.2} s)",
            r["work"],
            crate::models_3d::voxelize::WORK,
            r["id"],
            r["seconds"].as_f64().unwrap_or(0.0)
        );
    }
    assert_eq!((differ, unkept), (0, 0), "see {}", path.display());
}
