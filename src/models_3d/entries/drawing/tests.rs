use super::*;
use crate::building_values::ENTRY;
use crate::element_processing::building_test_support::rect_way;
use crate::models_3d::catalogue::client::tests::{ok_body, serve_with};
use crate::models_3d::catalogue::client::{sha256_hex, Turns};
use crate::osm_parser::ProcessedWay;
use crate::structures::schematic::test_schem;
use clap::Parser;
use std::io::Write;
use std::net::TcpStream;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

const BBOX: &str = "40.7432,-73.9983,40.7454,-73.9953";
const TURN: f64 = -29.0;
const LAT: f64 = 40.7443;
const LON: f64 = -73.9968;

/// Held by a test that asks a host: it takes request permits and may set the run offline.
fn floor() -> [std::sync::MutexGuard<'static, ()>; 2] {
    let lock = |m: &'static std::sync::Mutex<()>| m.lock().unwrap_or_else(|e| e.into_inner());
    [
        lock(&crate::net::PERMIT_TEST_LOCK),
        lock(&crate::world_editor::FLOOR_TEST_LOCK),
    ]
}

fn llbbox() -> LLBBox {
    LLBBox::new(40.7432, -73.9983, 40.7454, -73.9953).unwrap()
}

fn world_turned(rotation: f64) -> Args {
    Args::parse_from([
        "arnis".to_string(),
        format!("--bbox={BBOX}"),
        format!("--rotation={rotation}"),
    ])
}

/// A small house as a drawing, `marked` by a block of its own so that two are two files.
fn house(marked: &str) -> Vec<u8> {
    let mut cells = vec![([1i16, 1, 1], marked)];
    for x in 0..3 {
        for z in 0..3 {
            cells.push(([x, 0, z], "minecraft:bricks"));
        }
    }
    test_schem([3, 2, 3], &cells)
}

/// An entry `id` for the building `way` whose drawing is `schem`, published under `home`.
fn entry_json(id: &str, way: u64, schem: &[u8], home: &str) -> String {
    format!(
        r#"{{"id": "{id}", "name": "House {id}", "level": 1,
        "replaces": [{{"type": "way", "id": {way}}}],
        "anchor": {{"lat": {LAT}, "lon": {LON}}},
        "values": [{{"osm": "way/{way}", "levels": 5}}],
        "drawing": {{"level": 1, "turn": {TURN}, "url": "{home}files/{sum}.schem",
            "sha256": "{sum}", "bytes": {bytes}, "size": [3, 2, 3], "origin": [0, 0, 0]}},
        "credits": [{{"text": "Photo: A. Person (CC BY-SA 4.0)", "url": "https://example.org/p"}}]}}"#,
        sum = sha256_hex(schem),
        bytes = schem.len()
    )
}

fn list_of(entries: &[String], home: &str) -> Entries {
    let raw = format!(
        r#"{{"format": 1, "as_of": "2027-01-14T00:00:00Z", "entries": [{}]}}"#,
        entries.join(",")
    );
    let list = Entries::read(&raw, home);
    assert!(list.notes.is_empty(), "{:?}", list.notes);
    list
}

/// A host for drawings: `answer` writes the reply to a path; the home it is, and how often
/// it was asked.
fn serve(answer: impl Fn(&str, &mut TcpStream) + Send + 'static) -> (String, Arc<AtomicUsize>) {
    let asked = Arc::new(AtomicUsize::new(0));
    let count = asked.clone();
    let base = serve_with(move |path, s| {
        count.fetch_add(1, Ordering::SeqCst);
        answer(path, s);
    });
    (format!("{base}/"), asked)
}

/// A host that serves `files` by their checksum.
fn serve_files(files: Vec<Vec<u8>>) -> (String, Arc<AtomicUsize>) {
    serve(move |path, s| {
        let file = files
            .iter()
            .find(|f| path == format!("/files/{}.schem", sha256_hex(f)));
        let reply = match file {
            Some(file) => ok_body(file),
            None => b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n".to_vec(),
        };
        let _ = s.write_all(&reply);
    })
}

/// A run of the tests: its cache folder, its host's state, and when its downloads end.
struct Run {
    cache: tempfile::TempDir,
    host: Host,
    turns: Turns,
    budget: Duration,
    end: Instant,
}

impl Run {
    fn new() -> Run {
        Run {
            cache: tempfile::tempdir().unwrap(),
            host: Host::new(),
            turns: Turns::new(),
            budget: Duration::from_secs(5),
            end: Instant::now() + Duration::from_secs(60),
        }
    }

    fn rules(&self) -> Rules<'_> {
        Rules {
            host: &self.host,
            turns: &self.turns,
            allowed: |url| url.starts_with("http://127.0.0.1:"),
            budget: self.budget,
            gap: Duration::ZERO,
            end: Some(self.end),
            ..run_rules(0)
        }
    }

    /// What the entries of `list` do in a world of `args` holding `elements`: the landmarks
    /// after it and the buildings held for the generator.
    fn prescan(
        &self,
        list: &Entries,
        job: &Decisions,
        args: &Args,
        elements: &[ProcessedElement],
    ) -> (LandmarkPrescan, Vec<u64>) {
        self.prescan_on(list, job, args, elements, &|_, _| 0)
    }

    /// As `prescan`, on the ground `ground`.
    fn prescan_on(
        &self,
        list: &Entries,
        job: &Decisions,
        args: &Args,
        elements: &[ProcessedElement],
        ground: &dyn Fn(i32, i32) -> i32,
    ) -> (LandmarkPrescan, Vec<u64>) {
        self.prescan_parts(list, job, args, elements, ground, &HashSet::new())
    }

    /// As `prescan_on`, the elements `outlines` built from their parts.
    fn prescan_parts(
        &self,
        list: &Entries,
        job: &Decisions,
        args: &Args,
        elements: &[ProcessedElement],
        ground: &dyn Fn(i32, i32) -> i32,
        outlines: &HashSet<ElementKey>,
    ) -> (LandmarkPrescan, Vec<u64>) {
        let xzbbox = XZBBox::rect_from_min_max(-4096, -4096, 4096, 4096).unwrap();
        let world = World {
            elements,
            llbbox: llbbox(),
            xzbbox: &xzbbox,
            outlines,
            args,
            ground,
            job: None,
        };
        self.prescan_in(list, job, &world)
    }

    /// One area of a job, a piece or its single run, on flat ground.
    fn prescan_area(
        &self,
        list: &Entries,
        job: &Decisions,
        args: &Args,
        area: &Area,
    ) -> (LandmarkPrescan, Vec<u64>) {
        let world = World {
            elements: &area.elements,
            llbbox: llbbox(),
            xzbbox: &area.clip,
            outlines: &HashSet::new(),
            args,
            ground: &area.ground,
            job: area.job.as_ref(),
        };
        self.prescan_in(list, job, &world)
    }

    fn prescan_in(
        &self,
        list: &Entries,
        job: &Decisions,
        world: &World,
    ) -> (LandmarkPrescan, Vec<u64>) {
        let fetch = |e: &Entry, d: &list::Drawing| fetch(self.cache.path(), e, d, &self.rules());
        let relief_rules = Rules {
            format: &RELIEF,
            ..self.rules()
        };
        let fetch_relief =
            |e: &Entry, r: &list::Variant| fetch_relief(self.cache.path(), e, r, &relief_rules);
        let fetches = Fetches {
            drawing: &fetch,
            relief: &fetch_relief,
            groups: Default::default(),
            said_alone: Default::default(),
        };
        let mut landmarks = LandmarkPrescan::default();
        let out = prescan_with(list, job, &fetches, world, &mut landmarks);
        let mut held: Vec<u64> = out.held().iter().map(|k| k.1).collect();
        held.sort_unstable();
        (landmarks, held)
    }
}

/// The building `way` under the house at the anchor, turned with the world, marked by `entry`.
fn building(way: u64, args: &Args, entry: Option<&str>) -> ProcessedElement {
    let (x, z) = landmarks::world_anchor(LAT, LON, llbbox(), args).unwrap();
    let quarters = quarter_turns(TURN, args.rotation).unwrap_or(0);
    let (dx, dz) = [(2, 2), (-2, 2), (-2, -2), (2, -2)][usize::from(quarters)];
    let mut tags = vec![("building", "yes")];
    tags.extend(entry.map(|id| (ENTRY, id)));
    let (x0, z0, x1, z1) = (x.min(x + dx), z.min(z + dz), x.max(x + dx), z.max(z + dz));
    ProcessedElement::Way(rect_way(way, x0, z0, x1, z1, &tags))
}

fn replaced(landmarks: &LandmarkPrescan) -> Vec<u64> {
    let mut ids: Vec<u64> = landmarks.suppressed().iter().map(|k| k.1).collect();
    ids.sort_unstable();
    ids
}

#[test]
fn a_drawing_is_fetched_once_and_placed_where_the_worlds_turn_fits() {
    let _floor = floor();
    let schem = house("minecraft:glass");
    let (home, asked) = serve_files(vec![schem.clone()]);
    let list = list_of(&[entry_json("Q1", 7, &schem, &home)], &home);
    let job = Decisions::default();
    for (rotation, fits) in [
        (TURN, true),
        (TURN + 2.5, true),
        (TURN + 90.0, true),
        (TURN + 180.0, true),
        (TURN - 90.0, true),
        (0.0, false),
        (30.0, false),
        (TURN + 45.0, false),
    ] {
        let (run, before) = (Run::new(), asked.load(Ordering::SeqCst));
        let args = world_turned(rotation);
        let elements = [building(7, &args, Some("Q1"))];
        let (landmarks, held) = run.prescan(&list, &job, &args, &elements);
        let fetched = asked.load(Ordering::SeqCst) - before;
        if fits {
            // The drawing replaces the building, which nothing else then builds.
            assert_eq!(landmarks.placement_count(), 1, "{rotation}");
            assert_eq!((replaced(&landmarks), held, fetched), (vec![7], vec![], 1));
            // Again in the same cache folder nothing is asked.
            let (again, _) = run.prescan(&list, &job, &args, &elements);
            assert_eq!(again.placement_count(), 1);
            assert_eq!(
                asked.load(Ordering::SeqCst) - before,
                1,
                "kept by its checksum"
            );
        } else {
            // The generator builds it from the values, and nothing of the drawing is asked for.
            assert_eq!(landmarks.placement_count(), 0, "{rotation}");
            assert_eq!((replaced(&landmarks), held, fetched), (vec![], vec![7], 0));
        }
    }
}

// Every column of a long drawing with an off-centre hole, and the block round it, at each quarter turn.
#[test]
fn a_placed_drawing_holds_its_columns_and_the_block_round_them() {
    let _floor = floor();
    let hole = |x: i16, z: i16| (4..=6).contains(&x) && (1..=3).contains(&z);
    let drawn: Vec<(i16, i16)> = (0..8)
        .flat_map(|x| (0..5).map(move |z| (x, z)))
        .filter(|&(x, z)| !hole(x, z))
        .collect();
    let cells: Vec<([i16; 3], &str)> = drawn
        .iter()
        .map(|&(x, z)| ([x, 0, z], "minecraft:bricks"))
        .collect();
    let schem = test_schem([8, 1, 5], &cells);
    let (home, _) = serve_files(vec![schem.clone()]);
    let entry = entry_json("Q1", 7, &schem, &home).replace("[3, 2, 3]", "[8, 1, 5]");
    let list = list_of(&[entry], &home);
    for rotation in [TURN, TURN + 90.0, TURN + 180.0, TURN - 90.0, 0.0] {
        let args = world_turned(rotation);
        let elements = [building(7, &args, Some("Q1"))];
        let (landmarks, _) = Run::new().prescan(&list, &Decisions::default(), &args, &elements);
        let masks = landmarks.drawn_masks(&args);
        let Some(quarters) = quarter_turns(TURN, rotation) else {
            assert!(masks.is_empty());
            continue;
        };
        assert_eq!(masks.len(), 1, "{rotation}");
        let (x, z) = landmarks::world_anchor(LAT, LON, llbbox(), &args).unwrap();
        let turned = |mx: i16, mz: i16| {
            let (mx, mz) = (i32::from(mx), i32::from(mz));
            let (dx, dz) = [(mx, mz), (-mz, mx), (-mx, -mz), (mz, -mx)][usize::from(quarters)];
            (x + dx, z + dz)
        };
        let world: Vec<(i32, i32)> = drawn.iter().map(|&(mx, mz)| turned(mx, mz)).collect();
        let near = |wx: i32, wz: i32| {
            world
                .iter()
                .any(|&(x, z)| (x - wx).abs().max((z - wz).abs()) <= 1)
        };
        for wx in x - 11..=x + 11 {
            for wz in z - 11..=z + 11 {
                assert_eq!(
                    masks[0].contains(wx, wz),
                    near(wx, wz),
                    "{rotation}: {wx} {wz}"
                );
            }
        }
        let middle = turned(5, 2);
        assert!(
            !masks[0].contains(middle.0, middle.1),
            "{rotation}: the hole"
        );
    }
}

#[test]
fn every_file_is_asked_for_by_arnis() {
    let _floor = floor();
    let schem = house("minecraft:glass");
    let heads = Arc::new(std::sync::Mutex::new(Vec::new()));
    let kept = heads.clone();
    let file = schem.clone();
    let base = crate::models_3d::catalogue::client::tests::serve_heads(move |_, head, s| {
        kept.lock().unwrap().push(head.to_lowercase());
        let _ = s.write_all(&ok_body(&file));
    });
    let home = format!("{base}/");
    let list = list_of(&[entry_json("Q1", 7, &schem, &home)], &home);
    let (entry, run) = (&list.entries[0], Run::new());
    let drawing = entry.drawing.as_ref().unwrap();
    assert!(fetch(run.cache.path(), entry, drawing, &run.rules()).is_ok());
    let agent = format!("user-agent: {}", list::agent()).to_lowercase();
    let heads = heads.lock().unwrap();
    assert_eq!(heads.len(), 1);
    assert!(heads[0].contains(&agent), "{}", heads[0]);
}

#[test]
fn a_world_a_drawing_cannot_go_into_asks_for_nothing() {
    let _floor = floor();
    let schem = house("minecraft:glass");
    let (home, asked) = serve_files(vec![schem.clone()]);
    let list = list_of(&[entry_json("Q1", 7, &schem, &home)], &home);
    let job = Decisions::default();
    let mut scaled = world_turned(TURN);
    scaled.scale = 2.0;
    let mut bare = world_turned(TURN);
    bare.use_3d = false;
    let mut no_landmarks = world_turned(TURN);
    no_landmarks.props = Some(crate::structures::PropSet::NONE);
    for args in [scaled, no_landmarks] {
        let elements = [building(7, &args, Some("Q1"))];
        let (landmarks, held) = Run::new().prescan(&list, &job, &args, &elements);
        assert_eq!((landmarks.placement_count(), held), (0, vec![7]));
    }
    assert!(!crate::models_3d::entries::active(&bare));
    // Without values on the building the entry holds nothing: a later source may take it.
    let args = world_turned(30.0);
    let (landmarks, held) = Run::new().prescan(&list, &job, &args, &[building(7, &args, None)]);
    assert_eq!((landmarks.placement_count(), held), (0, vec![]));
    assert_eq!(asked.load(Ordering::SeqCst), 0);
}

/// The run goes on without the drawing, for the reason `why`, and the values stand.
fn left_out(run: &Run, list: &Entries, why: &str) {
    let args = world_turned(TURN);
    let elements = [building(7, &args, Some("Q1"))];
    let started = Instant::now();
    let (landmarks, held) = run.prescan(list, &Decisions::default(), &args, &elements);
    assert!(started.elapsed() < Duration::from_secs(4), "{why}");
    assert_eq!((landmarks.placement_count(), held), (0, vec![7]), "{why}");
    let entry = &list.entries[0];
    let drawing = entry.drawing.as_ref().unwrap();
    let said = fetch(run.cache.path(), entry, drawing, &run.rules()).unwrap_err();
    assert!(said.contains(why), "{said}, not {why}");
}

#[test]
fn a_host_that_fails_in_any_way_leaves_the_building_to_the_generator() {
    let _floor = floor();
    let schem = house("minecraft:glass");
    let listed = |home: &str| list_of(&[entry_json("Q1", 7, &schem, home)], home);
    // Nothing listens.
    let port = {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.local_addr().unwrap().port()
    };
    left_out(
        &Run::new(),
        &listed(&format!("http://127.0.0.1:{port}/")),
        "",
    );
    // The file is not there, or the host is failing.
    let (gone, _) = serve_files(vec![]);
    left_out(&Run::new(), &listed(&gone), "");
    let (failing, _) = serve(|_, s| {
        let _ = s.write_all(b"HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\n\r\n");
    });
    left_out(&Run::new(), &listed(&failing), "failed earlier");
    // Another file at the address: of another checksum, of another size, no drawing at all.
    let other = house("minecraft:stone");
    let (changed, _) = serve(move |_, s| {
        let _ = s.write_all(&ok_body(&other));
    });
    left_out(&Run::new(), &listed(&changed), "not the one listed");
    let long = [schem.clone(), vec![0u8; 4000]].concat();
    let (longer, _) = serve(move |_, s| {
        let _ = s.write_all(&ok_body(&long));
    });
    left_out(&Run::new(), &listed(&longer), "not the one listed");
    let page = vec![b'x'; schem.len()];
    let (pages, _) = serve(move |_, s| {
        let _ = s.write_all(&ok_body(&page));
    });
    left_out(&Run::new(), &listed(&pages), "failed earlier");
    // A host that accepts and says nothing, and one that trickles past the download's time.
    let (silent, _) = serve(|_, _| std::thread::sleep(Duration::from_secs(3)));
    let hurried = Run {
        budget: Duration::from_millis(400),
        ..Run::new()
    };
    let rules = Rules {
        head: Some(Duration::from_millis(300)),
        ..hurried.rules()
    };
    let list = listed(&silent);
    let drawing = list.entries[0].drawing.as_ref().unwrap();
    let started = Instant::now();
    assert!(fetch(hurried.cache.path(), &list.entries[0], drawing, &rules).is_err());
    assert!(started.elapsed() < Duration::from_secs(2));
    let file = schem.clone();
    let (trickling, _) = serve(move |_, s| {
        let head = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n", file.len());
        let _ = s.write_all(head.as_bytes());
        for b in &file {
            if s.write_all(&[*b]).and_then(|_| s.flush()).is_err() {
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    });
    let hurried = Run {
        budget: Duration::from_millis(400),
        ..Run::new()
    };
    left_out(&hurried, &listed(&trickling), "failed earlier");
}

#[test]
fn a_failed_host_is_left_alone_for_the_run_and_no_download_starts_late() {
    let _floor = floor();
    let (a, b) = (house("minecraft:glass"), house("minecraft:stone"));
    let (home, asked) = serve(|_, s| {
        let _ = s.write_all(b"HTTP/1.1 500 Internal Server Error\r\nContent-Length: 0\r\n\r\n");
    });
    let entries = [
        entry_json("Q1", 7, &a, &home),
        entry_json("Q2", 8, &b, &home),
    ];
    let list = list_of(&entries, &home);
    let args = world_turned(TURN);
    let elements = [
        building(7, &args, Some("Q1")),
        building(8, &args, Some("Q2")),
    ];
    let run = Run::new();
    let (landmarks, held) = run.prescan(&list, &Decisions::default(), &args, &elements);
    assert_eq!((landmarks.placement_count(), held), (0, vec![7, 8]));
    assert_eq!(
        asked.load(Ordering::SeqCst),
        1,
        "the second drawing was not asked for"
    );
    // So too a host that limits or turns away this machine.
    for status in ["429 Too Many Requests", "403 Forbidden"] {
        let (home, asked) = serve(move |_, s| {
            let reply = format!("HTTP/1.1 {status}\r\nContent-Length: 0\r\n\r\n");
            let _ = s.write_all(reply.as_bytes());
        });
        let entries = [
            entry_json("Q1", 7, &a, &home),
            entry_json("Q2", 8, &b, &home),
        ];
        let list = list_of(&entries, &home);
        let (landmarks, held) = Run::new().prescan(&list, &Decisions::default(), &args, &elements);
        assert_eq!((landmarks.placement_count(), held), (0, vec![7, 8]));
        assert_eq!(asked.load(Ordering::SeqCst), 1, "{status}");
    }
    // A run whose time for downloads is spent starts none.
    let (home, asked) = serve_files(vec![a.clone()]);
    let list = list_of(&[entry_json("Q1", 7, &a, &home)], &home);
    let late = Run {
        end: Instant::now() - Duration::from_secs(1),
        ..Run::new()
    };
    left_out(&late, &list, "time for downloads is spent");
    assert_eq!(asked.load(Ordering::SeqCst), 0);
}

#[test]
fn offline_a_drawing_in_the_cache_is_placed_and_one_that_is_not_is_no_miss() {
    let _floor = floor();
    let schem = house("minecraft:glass");
    let (home, asked) = serve_files(vec![schem.clone()]);
    let list = list_of(&[entry_json("Q1", 7, &schem, &home)], &home);
    let args = world_turned(TURN);
    let elements = [building(7, &args, Some("Q1"))];
    let job = Decisions::default();
    let run = Run::new();
    assert_eq!(
        run.prescan(&list, &job, &args, &elements)
            .0
            .placement_count(),
        1
    );
    crate::net::set_offline(true);
    let before = crate::net::offline_misses();
    let cached = run.prescan(&list, &job, &args, &elements);
    let missing = Run::new().prescan(&list, &job, &args, &elements);
    let after = crate::net::offline_misses();
    crate::net::set_offline(false);
    assert_eq!(cached.0.placement_count(), 1);
    assert_eq!((missing.0.placement_count(), missing.1), (0, vec![7]));
    assert_eq!(before, after, "nothing is recorded as missing");
    assert_eq!(asked.load(Ordering::SeqCst), 1);
}

#[test]
fn a_drawing_with_a_block_this_build_does_not_know_is_not_placed_at_all() {
    let _floor = floor();
    let later = house("minecraft:block_of_tomorrow");
    let (home, asked) = serve_files(vec![later.clone()]);
    let listed = entry_json("Q1", 7, &later, &home);
    let list = list_of(std::slice::from_ref(&listed), &home);
    let args = world_turned(TURN);
    let elements = [building(7, &args, Some("Q1"))];
    let (landmarks, held) = Run::new().prescan(&list, &Decisions::default(), &args, &elements);
    assert_eq!(
        (landmarks.placement_count(), replaced(&landmarks)),
        (0, vec![])
    );
    assert_eq!((held, asked.load(Ordering::SeqCst)), (vec![7], 1));
    // Where the list names the drawing's blocks, such a drawing is not even asked for.
    let origin = r#""origin": [0, 0, 0]"#;
    let named = format!(r#"{origin}, "blocks": ["bricks", "block_of_tomorrow"]"#);
    let list = list_of(&[listed.replace(origin, &named)], &home);
    let (landmarks, held) = Run::new().prescan(&list, &Decisions::default(), &args, &elements);
    assert_eq!((landmarks.placement_count(), held), (0, vec![7]));
    assert_eq!(asked.load(Ordering::SeqCst), 1);
}

#[test]
fn a_drawing_with_a_block_beyond_the_table_goes_only_into_a_world_that_takes_it() {
    let _floor = floor();
    let later = house("minecraft:dried_kelp_block");
    let (home, asked) = serve_files(vec![later.clone()]);
    let origin = r#""origin": [0, 0, 0]"#;
    let named = format!(r#"{origin}, "blocks": ["bricks", "dried_kelp_block"]"#);
    let listed = entry_json("Q1", 7, &later, &home);
    let job = Decisions::default();
    let mut bedrock = world_turned(TURN);
    bedrock.bedrock = true;
    for (entry, asked_for) in [(listed.replace(origin, &named), 0), (listed, 1)] {
        let list = list_of(&[entry], &home);
        let before = asked.load(Ordering::SeqCst);
        let elements = [building(7, &bedrock, Some("Q1"))];
        let (landmarks, held) = Run::new().prescan(&list, &job, &bedrock, &elements);
        assert_eq!((landmarks.placement_count(), held), (0, vec![7]));
        assert_eq!(asked.load(Ordering::SeqCst) - before, asked_for);
        let java = world_turned(TURN);
        let elements = [building(7, &java, Some("Q1"))];
        let (landmarks, held) = Run::new().prescan(&list, &job, &java, &elements);
        assert_eq!((landmarks.placement_count(), held), (1, vec![]));
    }
}

#[test]
fn a_building_a_drawing_before_it_covers_is_not_built_twice() {
    let _floor = floor();
    let (a, b) = (house("minecraft:glass"), house("minecraft:stone"));
    let (home, asked) = serve_files(vec![a.clone(), b.clone()]);
    let entries = [
        entry_json("Q1", 7, &a, &home),
        entry_json("Q2", 8, &b, &home),
    ];
    let list = list_of(&entries, &home);
    let args = world_turned(TURN);
    // The second entry's element is a part the first one's drawing stands on.
    let (x, z) = landmarks::world_anchor(LAT, LON, llbbox(), &args).unwrap();
    let part = rect_way(
        8,
        x,
        z,
        x + 2,
        z + 2,
        &[("building:part", "yes"), (ENTRY, "Q2")],
    );
    let elements = [building(7, &args, Some("Q1")), ProcessedElement::Way(part)];
    let (landmarks, held) = Run::new().prescan(&list, &Decisions::default(), &args, &elements);
    assert_eq!(landmarks.placement_count(), 1);
    assert_eq!((replaced(&landmarks), held), (vec![7, 8], vec![]));
    assert_eq!(asked.load(Ordering::SeqCst), 1);
}

#[test]
fn the_pieces_of_a_job_place_a_drawing_or_leave_it_together() {
    let _floor = floor();
    let schem = house("minecraft:glass");
    let (home, asked) = serve_files(vec![schem.clone()]);
    let list = list_of(&[entry_json("Q1", 7, &schem, &home)], &home);
    let args = world_turned(TURN);
    let elements = [building(7, &args, Some("Q1"))];
    let tmp = tempfile::tempdir().unwrap();
    // The first piece places it; a second whose downloads are over reads the first one's file.
    let job = Decisions::in_dir(&tmp.path().join("a"));
    let first = Run::new();
    assert_eq!(
        first
            .prescan(&list, &job, &args, &elements)
            .0
            .placement_count(),
        1
    );
    assert_eq!(job.get("entry/Q1"), Some(true));
    let second = Run {
        end: Instant::now() - Duration::from_secs(1),
        ..Run::new()
    };
    let alone = second.prescan(&list, &Decisions::default(), &args, &elements);
    assert_eq!(
        alone.0.placement_count(),
        0,
        "on its own it has no time left"
    );
    let dir = second.cache.path();
    for file in std::fs::read_dir(first.cache.path()).unwrap().flatten() {
        std::fs::copy(file.path(), dir.join(file.file_name())).unwrap();
    }
    let (landmarks, held) = second.prescan(&list, &job, &args, &elements);
    assert_eq!((landmarks.placement_count(), held), (1, vec![]));
    // A piece that could not place it decides for the job: the next asks for nothing.
    let job = Decisions::in_dir(&tmp.path().join("b"));
    let late = Run {
        end: Instant::now() - Duration::from_secs(1),
        ..Run::new()
    };
    assert_eq!(late.prescan(&list, &job, &args, &elements).1, vec![7]);
    assert_eq!(job.get("entry/Q1"), Some(false));
    let before = asked.load(Ordering::SeqCst);
    let (landmarks, held) = Run::new().prescan(&list, &job, &args, &elements);
    assert_eq!((landmarks.placement_count(), held), (0, vec![7]));
    assert_eq!(asked.load(Ordering::SeqCst), before);
}

// A piece places what its job placed: the deciding piece judged the ground and the building.
#[test]
fn a_piece_places_what_its_job_placed_whatever_its_own_ground() {
    let _floor = floor();
    let schem = house("minecraft:glass");
    let (home, _) = serve_files(vec![schem.clone()]);
    let list = list_of(&[entry_json("Q1", 7, &schem, &home)], &home);
    let args = world_turned(TURN);
    let elements = [building(7, &args, Some("Q1"))];
    let (x, z) = landmarks::world_anchor(LAT, LON, llbbox(), &args).unwrap();
    let slope = move |wx: i32, _: i32| 3 * (wx - x);
    let run = Run::new();
    let (alone, held) = run.prescan_on(&list, &Decisions::default(), &args, &elements, &slope);
    assert_eq!((alone.placement_count(), held), (0, vec![7]), "on its own");
    let tmp = tempfile::tempdir().unwrap();
    let job = Decisions::in_dir(tmp.path());
    assert_eq!(
        run.prescan(&list, &job, &args, &elements)
            .0
            .placement_count(),
        1
    );
    // This piece holds the east of the building, mostly beyond the drawing, on a slope.
    let east = rect_way(
        7,
        x + 2,
        z,
        x + 6,
        z + 2,
        &[("building", "yes"), (ENTRY, "Q1")],
    );
    let east = [ProcessedElement::Way(east)];
    let (piece, held) = run.prescan_on(&list, &job, &args, &east, &slope);
    assert_eq!((piece.placement_count(), held), (1, vec![]));
    let (alone, held) = run.prescan_on(&list, &Decisions::default(), &args, &east, &|_, _| 0);
    assert_eq!((alone.placement_count(), held), (0, vec![7]), "on its own");
}

// An anchor off the building leaves the drawing out; the building stands, from its values.
#[test]
fn a_drawing_whose_anchor_is_off_its_building_is_left_and_the_values_stand() {
    let _floor = floor();
    let schem = house("minecraft:glass");
    let (home, _) = serve_files(vec![schem.clone()]);
    let list = list_of(&[entry_json("Q1", 7, &schem, &home)], &home);
    let args = world_turned(TURN);
    let (x, z) = landmarks::world_anchor(LAT, LON, llbbox(), &args).unwrap();
    let away = rect_way(
        7,
        x + 30,
        z,
        x + 32,
        z + 2,
        &[("building", "yes"), (ENTRY, "Q1")],
    );
    let (landmarks, held) = Run::new().prescan(
        &list,
        &Decisions::default(),
        &args,
        &[ProcessedElement::Way(away)],
    );
    assert_eq!((landmarks.placement_count(), held), (0, vec![7]));
    assert!(replaced(&landmarks).is_empty());
}

#[test]
fn a_drawing_alone_left_out_for_the_worlds_scale_or_turn_says_so() {
    let _floor = floor();
    let schem = house("minecraft:glass");
    let (home, asked) = serve_files(vec![schem.clone()]);
    let mut scaled = world_turned(TURN);
    scaled.scale = 2.0;
    let without_landmarks = |rotation: f64, scale: f64| {
        let mut args = world_turned(rotation);
        (args.props, args.scale) = (Some(crate::structures::PropSet::NONE), scale);
        args
    };
    // Landmarks turned off leave every drawing out, and that is said nowhere, at any scale or turn.
    for (id, args, said) in [
        ("Q906101", scaled, Some(UNFIT[1])),
        ("Q906102", world_turned(30.0), Some(UNFIT[2])),
        ("Q906103", without_landmarks(TURN, 1.0), None),
        ("Q906104", without_landmarks(TURN, 0.8), None),
        ("Q906105", without_landmarks(30.0, 1.0), None),
    ] {
        let list = list_of(&[entry_json(id, 7, &schem, &home)], &home);
        let elements = [building(7, &args, None)];
        Run::new().prescan(&list, &Decisions::default(), &args, &elements);
        for why in UNFIT {
            let line = format!("  Left the drawing of House {id} out: {why}");
            assert_eq!(say(line), said != Some(why), "{id}: {why}");
        }
    }
    assert_eq!(asked.load(Ordering::SeqCst), 0);
}

#[test]
fn a_line_is_said_once_in_a_run() {
    let line = "  Left the drawing of a test's own house out: it is said once".to_string();
    assert!(say(line.clone()));
    assert!(!say(line));
}

#[test]
fn no_test_asks_the_projects_host_and_an_empty_list_does_nothing() {
    let schem = house("minecraft:glass");
    let home = list::HOME;
    let list = list_of(&[entry_json("Q1", 7, &schem, home)], home);
    let (run, entry) = (Run::new(), &list.entries[0]);
    let drawing = entry.drawing.as_ref().unwrap();
    let said = fetch(run.cache.path(), entry, drawing, &run_rules(drawing.bytes));
    assert_eq!(said.unwrap_err(), "not asked for in a test");
    // A run without entries: no element is looked at and nothing is held.
    let args = world_turned(TURN);
    let mut landmarks = LandmarkPrescan::default();
    let elements = [building(7, &args, Some("Q1"))];
    let xzbbox = XZBBox::rect_from_min_max(-4096, -4096, 4096, 4096).unwrap();
    let none = HashSet::new();
    let out = prescan(
        &elements,
        llbbox(),
        &xzbbox,
        &none,
        &args,
        &mut landmarks,
        &|_, _| 0,
    );
    assert!(out.held().is_empty() && landmarks.placement_count() == 0);
    assert!(crate::models_3d::entries::tall_models_in(
        &crate::osm_parser::OsmData::empty(),
        &args,
        None
    )
    .is_empty());
}

/// The geographic point of the world point (x, z) of a world turned as the drawing's.
fn geo(x: f64, z: f64) -> (f64, f64) {
    let args = world_turned(TURN);
    let spec = crate::projection::ProjectionSpec::from_args(&args);
    let (t, before) = spec.transformer(&llbbox()).unwrap();
    let (fx, fz) = crate::map_transformation::rotate::rotate_xz_f64(x, z, -TURN, &before);
    t.untransform_point_f64(fx, fz)
}

/// A building 11 by 7 blocks south-east of the anchor in the drawing's world, its south side
/// the front: its corners on the map, the front's first.
fn corners() -> Vec<(f64, f64)> {
    let (x, z) = landmarks::world_anchor(LAT, LON, llbbox(), &world_turned(TURN)).unwrap();
    let (x, z) = (f64::from(x), f64::from(z));
    [(0.0, 7.0), (11.0, 7.0), (11.0, 0.0), (0.0, 0.0)]
        .map(|(dx, dz)| geo(x + dx, z + dz))
        .to_vec()
}

/// That building in a world of `args`, marked by `entry`.
fn outlined(way: u64, args: &Args, entry: Option<&str>) -> ProcessedElement {
    let mut points = corners();
    points.push(points[0]);
    let nodes = points
        .iter()
        .enumerate()
        .map(|(i, &(lat, lon))| {
            let (_, (x, z)) = landmarks::world_point(lat, lon, llbbox(), args).unwrap();
            crate::osm_parser::ProcessedNode {
                id: way * 10 + (i % 4) as u64,
                tags: Default::default(),
                x,
                z,
            }
        })
        .collect();
    let mut tags = vec![("building", "yes")];
    tags.extend(entry.map(|id| (ENTRY, id)));
    ProcessedElement::Way(crate::osm_parser::ProcessedWay {
        id: way,
        nodes,
        tags: crate::element_processing::building_test_support::tag_map(&tags),
    })
}

/// The building's floor as a drawing, its origin on the anchor.
fn floor_drawing() -> Vec<u8> {
    let mut cells = vec![([5i16, 1, 3], "minecraft:glass")];
    for x in 0..12 {
        for z in 0..8 {
            cells.push(([x, 0, z], "minecraft:bricks"));
        }
    }
    test_schem([12, 2, 8], &cells)
}

/// The front relief of that building, made for a front `front_m` long.
fn front_relief(front_m: f64) -> Vec<u8> {
    super::relief::tests::gz(&super::relief::tests::relief_text(11, front_m, ""))
}

/// An entry `id` for that building `way` with a drawing (if any) and its relief.
fn relieved_json(id: &str, way: u64, schem: Option<&[u8]>, relief: &[u8], home: &str) -> String {
    let drawing = schem.map_or(String::new(), |schem| {
        format!(
            r#""drawing": {{"level": 1, "turn": {TURN}, "url": "{home}files/{sum}.schem",
            "sha256": "{sum}", "bytes": {bytes}, "size": [12, 2, 8], "origin": [0, 0, 0]}},"#,
            sum = sha256_hex(schem),
            bytes = schem.len()
        )
    });
    let front: Vec<String> = corners()[..2]
        .iter()
        .map(|(lat, lon)| format!("[{lat}, {lon}]"))
        .collect();
    format!(
        r#"{{"id": "{id}", "level": 1, "replaces": [{{"type": "way", "id": {way}}}],
        "anchor": {{"lat": {LAT}, "lon": {LON}}}, "values": [{{"osm": "way/{way}", "levels": 3}}],
        {drawing}
        "relief": {{"level": 1, "url": "{home}files/{sum}.relief", "sha256": "{sum}",
            "bytes": {bytes}, "front": [{front}]}}}}"#,
        sum = sha256_hex(relief),
        bytes = relief.len(),
        front = front.join(", ")
    )
}

/// A host that serves drawings and reliefs by their checksum.
fn serve_any(files: Vec<Vec<u8>>) -> (String, Arc<AtomicUsize>) {
    serve(move |path, s| {
        let file = files.iter().find(|f| {
            let sum = sha256_hex(f);
            path == format!("/files/{sum}.schem") || path == format!("/files/{sum}.relief")
        });
        let reply = match file {
            Some(file) => ok_body(file),
            None => b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n".to_vec(),
        };
        let _ = s.write_all(&reply);
    })
}

#[test]
fn the_drawing_where_its_turn_fits_else_the_relief_else_the_values() {
    let _floor = floor();
    let (schem, relief) = (floor_drawing(), front_relief(11.0));
    let (home, asked) = serve_any(vec![schem.clone(), relief.clone()]);
    // Square to neither axis: the relief only if the limit reaches that far.
    let diagonal = TURN + 45.0;
    let front = corners();
    let at = |(lat, lon): (f64, f64)| {
        landmarks::world_point(lat, lon, llbbox(), &world_turned(diagonal))
            .unwrap()
            .0
    };
    let off = relief::off_grid(at(front[0]), at(front[1]));
    assert!(off > 44.0);
    for (way, rotation, drawn, relieved) in [
        (8_801, TURN, 1, false),
        (8_802, TURN + 90.0, 1, false),
        (8_803, TURN + 20.0, 0, true),
        (8_804, TURN - 25.0, 0, true),
        (8_805, diagonal, 0, off <= relief::MAX_ANGLE_DEG),
    ] {
        let list = list_of(
            &[relieved_json("Q1", way, Some(&schem), &relief, &home)],
            &home,
        );
        let args = world_turned(rotation);
        let before = asked.load(Ordering::SeqCst);
        let elements = [outlined(way, &args, Some("Q1"))];
        let (landmarks, held) = Run::new().prescan(&list, &Decisions::default(), &args, &elements);
        assert_eq!(landmarks.placement_count(), drawn, "{rotation}");
        assert_eq!(relief::plan_for(way).is_some(), relieved, "{rotation}");
        // Never both, never neither: the building is the drawing's or the generator's.
        assert_eq!(
            held,
            if drawn == 1 { vec![] } else { vec![way] },
            "{rotation}"
        );
        // One file asked for: the drawing's or the relief's, none for the values alone.
        let fetched = asked.load(Ordering::SeqCst) - before;
        assert_eq!(fetched, usize::from(drawn == 1 || relieved), "{rotation}");
    }
}

#[test]
fn a_drawing_that_turns_freely_goes_before_the_relief_at_any_turn() {
    let _floor = floor();
    let (schem, relief) = (floor_drawing(), front_relief(11.0));
    let (home, _) = serve_any(vec![schem.clone(), relief.clone()]);
    for (way, rotation) in [(8_811, TURN), (8_812, TURN + 20.0), (8_813, TURN - 44.0)] {
        let entry = relieved_json("Q1", way, Some(&schem), &relief, &home);
        let turn = format!(r#""turn": {TURN}"#);
        let entry = entry.replace(&turn, &format!(r#"{turn}, "turns": "any""#));
        let list = list_of(&[entry], &home);
        let args = world_turned(rotation);
        let elements = [outlined(way, &args, Some("Q1"))];
        let (landmarks, held) = Run::new().prescan(&list, &Decisions::default(), &args, &elements);
        assert_eq!(landmarks.placement_count(), 1, "{rotation}");
        assert_eq!((relief::plan_for(way).is_some(), held), (false, vec![]));
    }
}

#[test]
fn a_moved_drawings_line_says_how_far() {
    for (degrees, said) in [
        (20.0, ", turned 20 degrees"),
        (-33.02, ", turned -33 degrees"),
        (45.25, ", turned 45.3 degrees"),
        (200.0, ", turned -160 degrees"),
    ] {
        assert_eq!(turned_by(degrees), said);
    }
}

#[test]
fn a_relief_that_does_not_hold_leaves_the_building_to_its_values() {
    let _floor = floor();
    let (good, long) = (front_relief(11.0), front_relief(20.0));
    let (home, asked) = serve_any(vec![good.clone(), long.clone()]);
    let args = world_turned(TURN + 20.0);
    let run = |way: u64, relief: &[u8], args: &Args, ground: &dyn Fn(i32, i32) -> i32| {
        let list = list_of(&[relieved_json("Q1", way, None, relief, &home)], &home);
        let elements = [outlined(way, args, Some("Q1"))];
        let (landmarks, held) =
            Run::new().prescan_on(&list, &Decisions::default(), args, &elements, ground);
        (
            landmarks.placement_count(),
            held,
            relief::plan_for(way).is_some(),
        )
    };
    assert_eq!(run(8_811, &good, &args, &|_, _| 0), (0, vec![8_811], true));
    // At another scale nothing is asked for.
    let before = asked.load(Ordering::SeqCst);
    let mut scaled = world_turned(TURN + 20.0);
    scaled.scale = 2.0;
    assert_eq!(
        run(8_812, &good, &scaled, &|_, _| 0),
        (0, vec![8_812], false)
    );
    assert_eq!(asked.load(Ordering::SeqCst), before);
    // A front of another length than the wall's, uneven ground under it.
    assert_eq!(run(8_813, &long, &args, &|_, _| 0), (0, vec![8_813], false));
    let steep = |x: i32, _: i32| 3 * x;
    assert_eq!(run(8_814, &good, &args, &steep), (0, vec![8_814], false));
    // A front the outline does not hold asks for nothing.
    let list = list_of(&[relieved_json("Q1", 8_815, None, &good, &home)], &home);
    let away = rect_way(
        8_815,
        -400,
        -400,
        -390,
        -390,
        &[("building", "yes"), (ENTRY, "Q1")],
    );
    let before = asked.load(Ordering::SeqCst);
    let (_, held) = Run::new().prescan(
        &list,
        &Decisions::default(),
        &args,
        &[ProcessedElement::Way(away)],
    );
    assert_eq!(
        (held, relief::plan_for(8_815).is_some()),
        (vec![8_815], false)
    );
    assert_eq!(asked.load(Ordering::SeqCst), before);
}

#[test]
fn the_pieces_of_a_job_lay_a_relief_or_leave_it_together() {
    let _floor = floor();
    let relief = front_relief(11.0);
    let (home, _) = serve_any(vec![relief.clone()]);
    let args = world_turned(TURN + 20.0);
    let tmp = tempfile::tempdir().unwrap();
    let steep = |x: i32, _: i32| 3 * x;
    // The first piece lays it; a later one lays it too on whatever ground it holds.
    let job = Decisions::in_dir(&tmp.path().join("a"));
    let list = list_of(&[relieved_json("Q1", 8_821, None, &relief, &home)], &home);
    let elements = [outlined(8_821, &args, Some("Q1"))];
    Run::new().prescan(&list, &job, &args, &elements);
    assert_eq!(job.get("relief/Q1"), Some(true));
    let list = list_of(&[relieved_json("Q1", 8_822, None, &relief, &home)], &home);
    let elements = [outlined(8_822, &args, Some("Q1"))];
    Run::new().prescan_on(&list, &job, &args, &elements, &steep);
    assert!(relief::plan_for(8_822).is_some());
    // A first piece that could not lay it decides for the job.
    let job = Decisions::in_dir(&tmp.path().join("b"));
    let list = list_of(&[relieved_json("Q1", 8_823, None, &relief, &home)], &home);
    let elements = [outlined(8_823, &args, Some("Q1"))];
    Run::new().prescan_on(&list, &job, &args, &elements, &steep);
    assert_eq!(job.get("relief/Q1"), Some(false));
    let list = list_of(&[relieved_json("Q1", 8_824, None, &relief, &home)], &home);
    let elements = [outlined(8_824, &args, Some("Q1"))];
    let (_, held) = Run::new().prescan(&list, &job, &args, &elements);
    assert_eq!(
        (held, relief::plan_for(8_824).is_some()),
        (vec![8_824], false)
    );
}

/// The front's points in a world of `args`.
fn front_in(args: &Args) -> Vec<(f64, f64)> {
    corners()[..2]
        .iter()
        .map(|&(lat, lon)| landmarks::world_point(lat, lon, llbbox(), args).unwrap().0)
        .collect()
}

/// An entry for that building with its relief made in several widths.
fn widths_json(id: &str, way: u64, files: &[(usize, Vec<u8>)], home: &str) -> String {
    let variants: Vec<String> = files
        .iter()
        .map(|(columns, file)| {
            format!(
                r#"{{"columns": {columns}, "url": "{home}files/{sum}.relief", "sha256": "{sum}", "bytes": {bytes}}}"#,
                sum = sha256_hex(file),
                bytes = file.len()
            )
        })
        .collect();
    let front: Vec<String> = corners()[..2]
        .iter()
        .map(|(lat, lon)| format!("[{lat}, {lon}]"))
        .collect();
    format!(
        r#"{{"id": "{id}", "level": 1, "replaces": [{{"type": "way", "id": {way}}}],
        "anchor": {{"lat": {LAT}, "lon": {LON}}}, "values": [{{"osm": "way/{way}", "levels": 3}}],
        "relief": {{"level": 1, "front": [{}], "span": [0, 11], "variants": [{}]}}}}"#,
        front.join(", "),
        variants.join(", ")
    )
}

#[test]
fn the_width_the_wall_has_is_fetched_alone_and_laid_one_to_one() {
    let _floor = floor();
    let args = world_turned(TURN + 25.0);
    let wall = relief::wall_columns(&front_in(&args), (0.0, 11.0));
    assert!(wall < 11);
    let width = |columns: usize| {
        let text = super::relief::tests::relief_text_over(columns, 11.0, 11.0, "");
        (columns, super::relief::tests::gz(&text))
    };
    let files = vec![width(wall - 1), width(wall), width(wall + 1)];
    let (home, asked) = serve_any(files.iter().map(|f| f.1.clone()).collect());
    let list = list_of(&[widths_json("Q1", 8_831, &files, &home)], &home);
    let elements = [outlined(8_831, &args, Some("Q1"))];
    let (_, held) = Run::new().prescan(&list, &Decisions::default(), &args, &elements);
    let plan = relief::plan_for(8_831).unwrap();
    assert_eq!(
        (held, plan.tally.exact, plan.tally.shown),
        (vec![8_831], true, wall)
    );
    assert_eq!(asked.load(Ordering::SeqCst), 1);
    // Without the wall's own width the nearest wider one, its columns left out by the rules.
    let files = vec![width(wall - 1), width(wall + 1), width(wall + 3)];
    let (home, _) = serve_any(files.iter().map(|f| f.1.clone()).collect());
    let list = list_of(&[widths_json("Q1", 8_832, &files, &home)], &home);
    let elements = [outlined(8_832, &args, Some("Q1"))];
    Run::new().prescan(&list, &Decisions::default(), &args, &elements);
    let plan = relief::plan_for(8_832).unwrap();
    assert_eq!((plan.tally.exact, plan.tally.columns), (false, wall + 1));
    assert_eq!(plan.shown().len(), wall);
    // Only narrower ones: the values, nothing fetched.
    let files = vec![width(wall - 2), width(wall - 1)];
    let (home, asked) = serve_any(files.iter().map(|f| f.1.clone()).collect());
    let list = list_of(&[widths_json("Q1", 8_833, &files, &home)], &home);
    let elements = [outlined(8_833, &args, Some("Q1"))];
    let (_, held) = Run::new().prescan(&list, &Decisions::default(), &args, &elements);
    assert_eq!(
        (held, relief::plan_for(8_833).is_some()),
        (vec![8_833], false)
    );
    assert_eq!(asked.load(Ordering::SeqCst), 0);
    // At 44 degrees the wall's own width, else a wider one with columns left out.
    let args = world_turned(TURN + 44.0);
    let front = front_in(&args);
    let wall = relief::wall_columns(&front, (0.0, 11.0));
    for (way, widths, laid) in [
        (8_834, [wall, wall + 1], true),
        (8_835, [wall + 1, wall + 2], true),
    ] {
        let files: Vec<_> = widths.iter().map(|&c| width(c)).collect();
        let (home, asked) = serve_any(files.iter().map(|f| f.1.clone()).collect());
        let list = list_of(&[widths_json("Q1", way, &files, &home)], &home);
        let elements = [outlined(way, &args, Some("Q1"))];
        let (_, held) = Run::new().prescan(&list, &Decisions::default(), &args, &elements);
        assert_eq!((held, relief::plan_for(way).is_some()), (vec![way], laid));
        assert_eq!(asked.load(Ordering::SeqCst), usize::from(laid));
    }
}

#[test]
fn a_piece_that_cannot_lay_the_relief_decides_for_its_job_and_landmarks_off_lay_none() {
    let _floor = floor();
    let relief = front_relief(11.0);
    let (home, asked) = serve_any(vec![relief.clone()]);
    let args = world_turned(TURN + 20.0);
    let tmp = tempfile::tempdir().unwrap();
    let job = Decisions::in_dir(&tmp.path().join("a"));
    // The first piece holds the building's parts, so its outline is built from them.
    let list = list_of(&[relieved_json("Q1", 8_841, None, &relief, &home)], &home);
    let elements = [outlined(8_841, &args, Some("Q1"))];
    let parts: HashSet<ElementKey> = [("way", 8_841)].into();
    Run::new().prescan_parts(&list, &job, &args, &elements, &|_, _| 0, &parts);
    assert_eq!(job.get("relief/Q1"), Some(false));
    let list = list_of(&[relieved_json("Q1", 8_842, None, &relief, &home)], &home);
    let elements = [outlined(8_842, &args, Some("Q1"))];
    let (_, held) = Run::new().prescan(&list, &job, &args, &elements);
    assert_eq!(
        (held, relief::plan_for(8_842).is_some()),
        (vec![8_842], false)
    );
    // With landmarks off the relief is neither fetched nor laid.
    let mut off = world_turned(TURN + 20.0);
    off.props = Some(crate::structures::PropSet::NONE);
    let before = asked.load(Ordering::SeqCst);
    let list = list_of(&[relieved_json("Q1", 8_843, None, &relief, &home)], &home);
    let elements = [outlined(8_843, &off, Some("Q1"))];
    Run::new().prescan(&list, &Decisions::default(), &off, &elements);
    assert!(relief::plan_for(8_843).is_none());
    assert_eq!(asked.load(Ordering::SeqCst), before);
}

#[test]
#[cfg_attr(not(unix), allow(unused_variables))]
fn every_piece_follows_its_job_drawing_relief_or_shell_and_a_file_counts_once_kept() {
    let _floor = floor();
    let relief = front_relief(11.0);
    let (home, asked) = serve_any(vec![relief.clone()]);
    let args = world_turned(TURN + 20.0);
    let tmp = tempfile::tempdir().unwrap();
    // The job placed the drawing: no piece lays the relief.
    let job = Decisions::in_dir(&tmp.path().join("a"));
    job.settle("entry/Q1", true, "placed");
    let list = list_of(&[relieved_json("Q1", 8_851, None, &relief, &home)], &home);
    let elements = [outlined(8_851, &args, Some("Q1"))];
    Run::new().prescan(&list, &job, &args, &elements);
    assert!(relief::plan_for(8_851).is_none());
    // The job laid the relief: it is said on laying, and a ring that holds no front takes none.
    let job = Decisions::in_dir(&tmp.path().join("b"));
    let list = list_of(&[relieved_json("Q1", 8_852, None, &relief, &home)], &home);
    let elements = [outlined(8_852, &args, Some("Q1"))];
    Run::new().prescan(&list, &job, &args, &elements);
    let laid = relief::plan_for(8_852).unwrap();
    assert!(say(laid.line.clone()), "said before it was laid");
    let tags = [("building", "yes"), (ENTRY, "Q1")];
    let away = rect_way(8_853, -400, -400, -390, -390, &tags);
    let list = list_of(&[relieved_json("Q1", 8_853, None, &relief, &home)], &home);
    let (_, held) = Run::new().prescan(&list, &job, &args, &[ProcessedElement::Way(away)]);
    assert_eq!(
        (held, relief::plan_for(8_853).is_none()),
        (vec![8_853], true)
    );
    // A file the cache cannot keep is no file to lay: the job leaves the relief out.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let run = Run::new();
        let locked = std::fs::Permissions::from_mode(0o555);
        std::fs::set_permissions(run.cache.path(), locked).unwrap();
        let job = Decisions::in_dir(&tmp.path().join("c"));
        let list = list_of(&[relieved_json("Q1", 8_854, None, &relief, &home)], &home);
        let elements = [outlined(8_854, &args, Some("Q1"))];
        run.prescan(&list, &job, &args, &elements);
        let open = std::fs::Permissions::from_mode(0o755);
        std::fs::set_permissions(run.cache.path(), open).unwrap();
        assert_eq!(job.get("relief/Q1"), Some(false));
        assert!(relief::plan_for(8_854).is_none());
        assert!(asked.load(Ordering::SeqCst) >= 2);
    }
}

/// One run of a job: its single run, or a piece whose map data holds the listed elements uncut.
struct Area {
    elements: Vec<ProcessedElement>,
    clip: XZBBox,
    job: Option<Job>,
    ground: fn(i32, i32) -> i32,
}

fn anchor() -> (i32, i32) {
    landmarks::world_anchor(LAT, LON, llbbox(), &world_turned(TURN)).unwrap()
}

/// `rect` grown by the clip pad, as a One World run clips its map data.
fn padded(rect: &XZBBox) -> XZBBox {
    let p = crate::one_world::CLIP_PAD_BLOCKS;
    let (x0, z0) = (rect.min_x() - p, rect.min_z() - p);
    XZBBox::rect_from_min_max(x0, z0, rect.max_x() + p, rect.max_z() + p).unwrap()
}

/// A job 1200 by 600 blocks about the anchor: its single run, then its pieces west and east of
/// x = `seam`, each building past its own rect and clipping its map data as a piece does.
fn job_areas(whole: &[ProcessedElement], seam: i32) -> [Area; 3] {
    let (ax, az) = anchor();
    let rect = |x0, x1| XZBBox::rect_from_min_max(x0, az - 300, x1, az + 300).unwrap();
    let job = rect(ax - 600, ax + 600);
    let viewed = || Job::within(whole.to_vec(), &job, padded(&job));
    let single = Area {
        elements: viewed().views,
        clip: padded(&job),
        job: None,
        ground: |_, _| 0,
    };
    let piece = |own: XZBBox| {
        let build = crate::one_world::piece_build_rect(&own, &job);
        let clip = padded(&build);
        let elements = Job::within(whole.to_vec(), &build, clip.clone()).views;
        Area {
            elements,
            clip,
            job: Some(Job { own, ..viewed() }),
            ground: |_, _| 0,
        }
    };
    [
        single,
        piece(rect(ax - 600, seam - 1)),
        piece(rect(seam, ax + 600)),
    ]
}

/// A way through `corners`, closed.
fn ring_way(way: u64, corners: &[(i32, i32)], tags: &[(&str, &str)]) -> ProcessedWay {
    let mut nodes: Vec<crate::osm_parser::ProcessedNode> = corners
        .iter()
        .enumerate()
        .map(|(i, &(x, z))| crate::osm_parser::ProcessedNode {
            id: way * 100 + i as u64,
            tags: Default::default(),
            x,
            z,
        })
        .collect();
    nodes.push(nodes[0].clone());
    ProcessedWay {
        id: way,
        nodes,
        tags: crate::element_processing::building_test_support::tag_map(tags),
    }
}

/// A building 221 blocks along x from `x0` and 8 deep, a node 11 blocks short of its south-east
/// corner, so that the end of its south side is a front.
fn long_building(way: u64, x0: i32) -> ProcessedWay {
    let (_, az) = anchor();
    let x1 = x0 + 220;
    let corners = [
        (x0, az + 7),
        (x1 - 11, az + 7),
        (x1, az + 7),
        (x1, az),
        (x0, az),
    ];
    ring_way(way, &corners, &[("building", "yes")])
}

/// A drawing of a brick floor over `columns` (x, z) of a `size`d box, a glass block on top.
fn floor_of(size: [i32; 3], columns: impl Iterator<Item = (i16, i16)>) -> Vec<u8> {
    let mut cells = vec![([0i16, 1, 0], "minecraft:glass")];
    cells.extend(columns.map(|(x, z)| ([x, 0, z], "minecraft:bricks")));
    test_schem(size.map(|s| s as i16), &cells)
}

/// A drawing's file, size and origin; a relief's file and front.
type Drawn<'a> = (&'a [u8], [i32; 3], [i32; 3]);
type Fronted<'a> = (&'a [u8], [(i32, i32); 2]);

/// An entry replacing `replaces`, with a drawing and a relief (file, front from the west end to
/// the east end in the drawing's world), either if given.
fn entry_with(
    replaces: &[(&str, u64)],
    drawing: Option<Drawn>,
    relief: Option<Fronted>,
    home: &str,
) -> String {
    let drawing = drawing.map_or(String::new(), |(schem, size, origin)| {
        format!(
            r#""drawing": {{"level": 1, "turn": {TURN}, "url": "{home}files/{sum}.schem",
            "sha256": "{sum}", "bytes": {bytes}, "size": {size:?}, "origin": {origin:?}}},"#,
            sum = sha256_hex(schem),
            bytes = schem.len()
        )
    });
    let relief = relief.map_or(String::new(), |(file, front)| {
        let front: Vec<String> = front
            .iter()
            .map(|&(x, z)| geo(f64::from(x), f64::from(z)))
            .map(|(lat, lon)| format!("[{lat}, {lon}]"))
            .collect();
        format!(
            r#""relief": {{"level": 1, "url": "{home}files/{sum}.relief", "sha256": "{sum}",
            "bytes": {bytes}, "front": [{front}]}},"#,
            sum = sha256_hex(file),
            bytes = file.len(),
            front = front.join(", ")
        )
    });
    let keys: Vec<String> = replaces
        .iter()
        .map(|(kind, id)| format!(r#"{{"type": "{kind}", "id": {id}}}"#))
        .collect();
    format!(
        r#"{{"id": "Q1", "level": 1, "replaces": [{keys}], {drawing} {relief}
        "anchor": {{"lat": {LAT}, "lon": {LON}}},
        "values": [{{"osm": "{kind}/{id}", "levels": 3}}]}}"#,
        keys = keys.join(", "),
        kind = replaces[0].0,
        id = replaces[0].1
    )
}

/// What a run does with the entry: drawings placed, and the plan it keeps for `ring`.
type Outcome = (usize, Option<(String, Vec<(i32, i32)>)>);

fn outcome(run: &Run, list: &Entries, job: &Decisions, area: &Area, ring: u64) -> Outcome {
    relief::forget();
    let (landmarks, _) = run.prescan_area(list, job, &world_turned(TURN), area);
    let plan = relief::plan_for(ring).map(|p| {
        let mut plain: Vec<(i32, i32)> = p.plain().iter().copied().collect();
        plain.sort_unstable();
        (format!("{:?}", p.shown()), plain)
    });
    (landmarks.placement_count(), plan)
}

/// The single run's outcome, and each piece's with the west piece built first, then the east.
fn in_both_orders(list: &Entries, areas: &[Area; 3], ring: u64) -> (Outcome, [[Outcome; 2]; 2]) {
    let single = outcome(&Run::new(), list, &Decisions::default(), &areas[0], ring);
    let orders = [[1, 2], [2, 1]].map(|order| {
        let tmp = tempfile::tempdir().unwrap();
        let (run, job) = (Run::new(), Decisions::in_dir(tmp.path()));
        let mut got = [(0, None), (0, None)];
        for i in order {
            got[i - 1] = outcome(&run, list, &job, &areas[i], ring);
        }
        got
    });
    (single, orders)
}

/// How the west piece judges alone on its own map data, as each piece did before.
fn west_alone(list: &Entries, areas: &[Area; 3], ring: u64) -> Outcome {
    let west = Area {
        elements: areas[1].elements.clone(),
        clip: areas[1].clip.clone(),
        job: None,
        ground: areas[1].ground,
    };
    outcome(&Run::new(), list, &Decisions::default(), &west, ring)
}

#[test]
fn a_relief_whose_front_lies_past_a_pieces_clip_box_is_laid_alike_in_either_order() {
    let _floor = floor();
    let (ax, az) = anchor();
    let (house, relief) = (house("minecraft:glass"), front_relief(11.0));
    let (home, _) = serve_any(vec![house.clone(), relief.clone()]);
    // The west piece holds the building's west end; its clip box ends 40 blocks short of the front.
    let way = long_building(9_101, ax - 10);
    let front = [(ax + 199, az + 7), (ax + 210, az + 7)];
    // A drawing that lies on no piece's building, so the relief decides in all of them.
    let drawing = (&house[..], [3, 2, 3], [0, 0, 0]);
    let entry = entry_with(
        &[("way", 9_101)],
        Some(drawing),
        Some((&relief, front)),
        &home,
    );
    let list = list_of(&[entry], &home);
    let areas = job_areas(&[ProcessedElement::Way(way)], ax + 10);
    let (single, orders) = in_both_orders(&list, &areas, 9_101);
    assert!(single.1.is_some() && single.0 == 0, "{single:?}");
    for got in orders {
        assert_eq!(got, [single.clone(), single.clone()]);
    }
    assert_eq!(
        west_alone(&list, &areas, 9_101),
        (0, None),
        "cut, as before"
    );
}

#[test]
fn a_drawing_past_a_pieces_clip_box_is_placed_alike_in_either_order_and_its_relief_never() {
    let _floor = floor();
    let (ax, az) = anchor();
    let size = [221, 2, 8];
    let schem = floor_of(size, (0..221).flat_map(|x| (0..8).map(move |z| (x, z))));
    let relief = front_relief(11.0);
    let (home, _) = serve_any(vec![schem.clone(), relief.clone()]);
    let way = long_building(9_111, ax - 10);
    let front = [(ax + 199, az + 7), (ax + 210, az + 7)];
    let drawing = (&schem[..], size, [10, 0, 0]);
    let entry = entry_with(
        &[("way", 9_111)],
        Some(drawing),
        Some((&relief, front)),
        &home,
    );
    let list = list_of(&[entry], &home);
    let areas = job_areas(&[ProcessedElement::Way(way)], ax + 10);
    let (single, orders) = in_both_orders(&list, &areas, 9_111);
    assert_eq!(single, (1, None));
    for got in orders {
        assert_eq!(got, [(1, None), (1, None)]);
    }
    assert_eq!(
        west_alone(&list, &areas, 9_111),
        (0, None),
        "cut, as before"
    );
}

#[test]
fn a_building_relation_of_parts_cut_by_a_piece_is_placed_alike_in_either_order() {
    let _floor = floor();
    let (ax, az) = anchor();
    let size = [221, 2, 8];
    let schem = floor_of(size, (0..221).flat_map(|x| (0..8).map(move |z| (x, z))));
    let (home, _) = serve_any(vec![schem.clone()]);
    let (x0, x1) = (ax - 10, ax + 210);
    let member = |way: u64, role, (a, b): (i32, i32), tags: &[(&str, &str)]| {
        let corners = [(a, az), (b, az), (b, az + 7), (a, az + 7)];
        crate::osm_parser::ProcessedMember {
            role,
            way: Arc::new(ring_way(way, &corners, tags)),
        }
    };
    use crate::osm_parser::ProcessedMemberRole::{Outer, Part};
    let part = [("building:part", "yes")];
    let relation = crate::osm_parser::ProcessedRelation {
        id: 9_120,
        tags: crate::element_processing::building_test_support::tag_map(&[
            ("type", "building"),
            ("building", "yes"),
        ]),
        members: vec![
            member(9_121, Outer, (x0, x1), &[]),
            member(9_122, Part, (x0, ax + 100), &part),
            member(9_123, Part, (ax + 100, x1), &part),
        ],
    };
    let drawing = (&schem[..], size, [10, 0, 0]);
    let list = list_of(
        &[entry_with(
            &[("relation", 9_120)],
            Some(drawing),
            None,
            &home,
        )],
        &home,
    );
    let areas = job_areas(&[ProcessedElement::Relation(relation)], ax + 10);
    let (single, orders) = in_both_orders(&list, &areas, 9_121);
    assert_eq!(single, (1, None));
    for got in orders {
        assert_eq!(got, [(1, None), (1, None)]);
    }
    assert_eq!(
        west_alone(&list, &areas, 9_121),
        (0, None),
        "cut, as before"
    );
}

#[test]
fn a_drawing_over_three_ways_one_beyond_a_pieces_build_rect_is_placed_alike_in_either_order() {
    let _floor = floor();
    let (ax, az) = anchor();
    let size = [81, 2, 16];
    let schem = floor_of(size, (0..81).flat_map(|x| (0..16).map(move |z| (x, z))));
    let (home, _) = serve_any(vec![schem.clone()]);
    let tags = [("building", "yes")];
    let ways = [
        rect_way(9_131, ax - 20, az, ax, az + 7, &tags),
        rect_way(9_132, ax - 20, az + 8, ax, az + 15, &tags),
        // Beyond the west piece's build rect (ends at ax - 9); its map data holds it all the same.
        rect_way(9_133, ax + 40, az, ax + 60, az + 15, &tags),
    ];
    let keys = ways.each_ref().map(|w| ("way", w.id));
    let drawing = (&schem[..], size, [20, 0, 0]);
    let list = list_of(&[entry_with(&keys, Some(drawing), None, &home)], &home);
    let whole = ways.map(ProcessedElement::Way);
    let areas = job_areas(&whole, ax - 40);
    assert_eq!(
        areas[1].elements.len(),
        2,
        "the west piece builds two of them"
    );
    let (single, orders) = in_both_orders(&list, &areas, 9_131);
    assert_eq!(single, (1, None));
    for got in orders {
        assert_eq!(got, [(1, None), (1, None)]);
    }
    assert_eq!(
        west_alone(&list, &areas, 9_131),
        (0, None),
        "two of three, as before"
    );
}

#[test]
fn a_drawing_reaching_20_blocks_into_the_next_piece_is_placed_by_both_in_either_order() {
    let _floor = floor();
    let (ax, az) = anchor();
    let size = [46, 2, 8];
    // The building ends 5 west of the seam; a walk of the drawing's runs on 20 blocks past it.
    let floor = (0..26).flat_map(|x| (0..8).map(move |z| (x, z)));
    let schem = floor_of(size, floor.chain((26..46).map(|x| (x, 0))));
    let (home, _) = serve_any(vec![schem.clone()]);
    let way = rect_way(9_141, ax - 30, az, ax - 5, az + 7, &[("building", "yes")]);
    let drawing = (&schem[..], size, [30, 0, 0]);
    let list = list_of(
        &[entry_with(&[("way", 9_141)], Some(drawing), None, &home)],
        &home,
    );
    let areas = job_areas(&[ProcessedElement::Way(way)], ax);
    assert_eq!(
        areas[2].elements.len(),
        1,
        "the east piece holds the building"
    );
    let (single, orders) = in_both_orders(&list, &areas, 9_141);
    assert_eq!(single, (1, None));
    for got in orders {
        assert_eq!(got, [(1, None), (1, None)]);
    }
}

#[test]
fn a_piece_out_of_reach_of_a_relation_it_holds_neither_judges_nor_decides_it() {
    let _floor = floor();
    let (ax, az) = anchor();
    let relief = front_relief(11.0);
    let (home, _) = serve_any(vec![relief.clone()]);
    // A multipolygon keeps its rings whole, so the west piece holds it 300 blocks away.
    let ProcessedWay { nodes, .. } = long_building(9_151, ax - 10);
    let outer = ProcessedWay {
        id: 9_151,
        nodes,
        tags: Default::default(),
    };
    let relation = crate::osm_parser::ProcessedRelation {
        id: 9_150,
        tags: crate::element_processing::building_test_support::tag_map(&[
            ("type", "multipolygon"),
            ("building", "yes"),
        ]),
        members: vec![crate::osm_parser::ProcessedMember {
            role: crate::osm_parser::ProcessedMemberRole::Outer,
            way: Arc::new(outer),
        }],
    };
    let front = [(ax + 199, az + 7), (ax + 210, az + 7)];
    let entry = entry_with(&[("relation", 9_150)], None, Some((&relief, front)), &home);
    let list = list_of(&[entry], &home);
    let mut areas = job_areas(&[ProcessedElement::Relation(relation)], ax - 300);
    assert_eq!(areas[1].elements.len(), 1, "the west piece holds it");
    // Its ground there is no ground of the building's.
    areas[1].ground = |x, _| 3 * x;
    let ring = crate::element_processing::buildings::relation_ring_id(9_150, 0);
    let single = outcome(&Run::new(), &list, &Decisions::default(), &areas[0], ring);
    assert!(single.1.is_some(), "{single:?}");
    for order in [[1, 2], [2, 1]] {
        let tmp = tempfile::tempdir().unwrap();
        let (run, job) = (Run::new(), Decisions::in_dir(tmp.path()));
        for i in order {
            let got = outcome(&run, &list, &job, &areas[i], ring);
            let decided = job.get("relief/Q1");
            match i {
                1 => assert_eq!((got, decided.is_some()), ((0, None), order[0] == 2)),
                _ => assert_eq!((&got, decided), (&single, Some(true))),
            }
        }
    }
}

#[test]
fn every_piece_stands_a_drawing_on_the_layer_its_job_settled_whatever_its_own_ground() {
    let _floor = floor();
    let (ax, _) = anchor();
    let size = [221, 2, 8];
    let schem = floor_of(size, (0..221).flat_map(|x| (0..8).map(move |z| (x, z))));
    let (home, _) = serve_any(vec![schem.clone()]);
    let way = long_building(9_161, ax - 10);
    let drawing = (&schem[..], size, [10, 0, 0]);
    let list = list_of(
        &[entry_with(&[("way", 9_161)], Some(drawing), None, &home)],
        &home,
    );
    let mut areas = job_areas(&[ProcessedElement::Way(way)], ax + 10);
    // The east piece's ground rises a block every 100: on its own it stands the drawing higher.
    areas[2].ground = |x, _| x.div_euclid(100);
    let args = world_turned(TURN);
    let alone = |i: usize| Run::new().prescan_area(&list, &Decisions::default(), &args, &areas[i]);
    assert_eq!(
        alone(0).0.bases(),
        [None],
        "a single run reads its ground on placing"
    );
    for order in [[1, 2], [2, 1]] {
        let tmp = tempfile::tempdir().unwrap();
        let (run, job) = (Run::new(), Decisions::in_dir(tmp.path()));
        let bases: Vec<Vec<Option<i32>>> = order
            .iter()
            .map(|&i| run.prescan_area(&list, &job, &args, &areas[i]).0.bases())
            .collect();
        assert_eq!(bases[0], bases[1], "{order:?}");
        match order[0] {
            1 => assert_eq!(bases[0], [Some(1)]),
            _ => assert!(bases[0][0].is_some_and(|b| b > 1), "{bases:?}"),
        }
    }
}

#[test]
fn a_pieces_views_are_its_single_runs_parse_and_its_rings_go_by_its_generators_ids() {
    use crate::element_processing::buildings::relation_outer_rings;
    use crate::osm_parser::{parse_osm_data, OsmData, ProcessedMember, ProcessedRelation};
    let spec = crate::projection::ProjectionSpec {
        kind: crate::projection::ProjectionKind::WebMercator,
        origin: Some((48.0, 11.0)),
        scale: 1.0,
        clip_pad: crate::one_world::CLIP_PAD_BLOCKS,
        model_footprints: true,
    };
    let proj = spec.mercator(&llbbox());
    let mut raw: Vec<String> = Vec::new();
    let mut node = |id: u64, (x, z): (i32, i32)| {
        let (lat, lon) = (
            proj.lat_for_z(f64::from(z) + 0.5),
            proj.lon_for_x(f64::from(x) + 0.5),
        );
        raw.push(format!(
            r#"{{"type": "node", "id": {id}, "lat": {lat}, "lon": {lon}}}"#
        ));
        id
    };
    let ids = |nodes: &[u64]| {
        nodes
            .iter()
            .map(u64::to_string)
            .collect::<Vec<_>>()
            .join(", ")
    };
    // A multipolygon past the job's clip box, which ends at x 1151.
    let m = [(900, 100), (1300, 100), (1300, 160), (900, 160)];
    let m: Vec<u64> = (0..4).map(|i| node(100 + i, m[i as usize])).collect();
    // A building relation: two open ways 300 past the piece's clip box (x 671), one closed way.
    let a = [(400, 300), (980, 300), (980, 340), (400, 340)];
    let a: Vec<u64> = (0..4).map(|i| node(200 + i, a[i as usize])).collect();
    let c = [(100, 300), (140, 300), (140, 340), (100, 340)];
    let c: Vec<u64> = (0..4).map(|i| node(300 + i, c[i as usize])).collect();
    let ways = [
        (10, vec![m[0], m[1], m[2], m[3], m[0]]),
        (21, vec![a[0], a[1], a[2]]),
        (22, vec![a[2], a[3], a[0]]),
        (23, vec![c[0], c[1], c[2], c[3], c[0]]),
    ];
    for (id, nodes) in &ways {
        raw.push(format!(
            r#"{{"type": "way", "id": {id}, "nodes": [{}]}}"#,
            ids(nodes)
        ));
    }
    let member = |id: u64| format!(r#"{{"type": "way", "ref": {id}, "role": "outer"}}"#);
    raw.push(format!(
        r#"{{"type": "relation", "id": 7001, "members": [{}],
        "tags": {{"type": "multipolygon", "building": "yes"}}}}"#,
        member(10)
    ));
    raw.push(format!(
        r#"{{"type": "relation", "id": 7002, "members": [{}, {}, {}],
        "tags": {{"type": "building", "building": "yes"}}}}"#,
        member(21),
        member(22),
        member(23)
    ));
    let raw = format!(r#"{{"elements": [{}]}}"#, raw.join(", "));
    let data = || serde_json::from_str::<OsmData>(&raw).unwrap();
    let entries = || {
        let entry = |id: u64| {
            format!(
                r#"{{"id": "Q{id}", "level": 1, "replaces": [{{"type": "relation", "id": {id}}}],
                "anchor": {{"lat": 48.0, "lon": 11.0}},
                "values": [{{"osm": "relation/{id}", "levels": 3}}]}}"#
            )
        };
        list_of(&[entry(7001), entry(7002)], "https://example.org/")
    };
    let job = XZBBox::rect_from_min_max(0, 0, 1023, 511).unwrap();
    let own = XZBBox::rect_from_min_max(0, 0, 511, 511).unwrap();
    let build = crate::one_world::piece_build_rect(&own, &job);
    let parse = |rect: &XZBBox| {
        let bbox = crate::projection::llbbox_for_rect(&proj, rect).unwrap();
        let (elements, xzbbox, ..) = parse_osm_data(data(), bbox, false, &spec);
        assert_eq!(
            [
                xzbbox.min_x(),
                xzbbox.min_z(),
                xzbbox.max_x(),
                xzbbox.max_z()
            ],
            [rect.min_x(), rect.min_z(), rect.max_x(), rect.max_z()]
        );
        elements
    };
    let single = parse(&job);
    whole::set_piece_list(Some(entries()));
    let piece = parse(&build);
    whole::set_piece_list(None);
    let views = Job {
        own: own.clone(),
        ..Job::within(whole::take().unwrap(), &job, padded(&job))
    };
    let relation = |elements: &[ProcessedElement], id: u64| -> ProcessedRelation {
        let found = elements.iter().find_map(|e| match e {
            ProcessedElement::Relation(r) if r.id == id => Some(r.clone()),
            _ => None,
        });
        found.unwrap()
    };
    let shape = |r: &ProcessedRelation| -> Vec<_> {
        let nodes = |m: &ProcessedMember| -> Vec<(u64, i32, i32)> {
            m.way.nodes.iter().map(|n| (n.id, n.x, n.z)).collect()
        };
        r.members
            .iter()
            .map(|m| (m.role.clone(), nodes(m)))
            .collect()
    };
    let rings = |r: &ProcessedRelation| relation_outer_rings(r, &padded(&job));
    for id in [7001, 7002] {
        let (view, run) = (relation(&views.views, id), relation(&single, id));
        assert_eq!(shape(&view), shape(&run), "relation {id}");
        assert_eq!(rings(&view), rings(&run), "relation {id}");
    }
    assert_eq!(rings(&relation(&single, 7002)).len(), 2);
    // The piece builds the closed member's ring alone, under its own id: its plan goes by that id.
    let clip = padded(&build);
    let built = relation_outer_rings(&relation(&piece, 7002), &clip);
    assert_eq!(built.len(), 1);
    let list = entries();
    let entry = &list.entries[list.entry_for("relation", 7002).unwrap()];
    let args = world_turned(TURN);
    let world = World {
        elements: &piece,
        llbbox: llbbox(),
        xzbbox: &clip,
        outlines: &HashSet::new(),
        args: &args,
        ground: &|_, _| 0,
        job: Some(&views),
    };
    let own: Vec<&ProcessedElement> = piece
        .iter()
        .filter(|e| entry.replaces.contains(&(e.kind(), e.id())))
        .collect();
    let on = Replaced {
        all: replaced_by(entry, &own, &world),
        own: &own,
        decides: true,
    };
    let rings = rings_of(&on, &world);
    let keyed: Vec<(u64, Vec<(i32, i32)>)> = rings
        .iter()
        .filter_map(|(id, ring)| id.map(|id| (id, ring.clone())))
        .collect();
    let inner: Vec<(i32, i32)> = built[0].1.iter().map(|n| (n.x, n.z)).collect();
    assert_eq!((rings.len(), keyed), (2, vec![(built[0].0, inner)]));
}

#[test]
fn a_relations_rings_go_by_the_corners_the_piece_builds_of_them() {
    use crate::element_processing::buildings::relation_outer_rings;
    use crate::osm_parser::{
        ProcessedMember, ProcessedMemberRole, ProcessedNode, ProcessedRelation,
    };
    let way = |id: u64, nodes: &[(u64, i32, i32)]| {
        let nodes = nodes.iter().map(|&(id, x, z)| ProcessedNode {
            id,
            tags: Default::default(),
            x,
            z,
        });
        let way = ProcessedWay {
            id,
            tags: Default::default(),
            nodes: nodes.collect(),
        };
        ProcessedMember {
            role: ProcessedMemberRole::Outer,
            way: Arc::new(way),
        }
    };
    let relation = |id: u64, members: Vec<ProcessedMember>| {
        let tags = [("type", "multipolygon"), ("building", "yes")];
        ProcessedElement::Relation(ProcessedRelation {
            id,
            tags: crate::element_processing::building_test_support::tag_map(&tags),
            members,
        })
    };
    // Ring A ends where ring B starts, at node 1; the piece's clip box (x up to 400) holds all of A
    // and of B only that node. A long ring of the second relation has no corner in the box.
    let a = way(
        11,
        &[
            (1, 380, 40),
            (2, 340, 40),
            (3, 340, 0),
            (4, 380, 0),
            (1, 380, 40),
        ],
    );
    let b = way(
        12,
        &[(1, 380, 40), (5, 500, 60), (6, 500, 100), (1, 380, 40)],
    );
    let long = way(
        13,
        &[
            (7, -50, 100),
            (8, 450, 100),
            (9, 450, 110),
            (10, -50, 110),
            (7, -50, 100),
        ],
    );
    let whole = [relation(9_181, vec![a, b]), relation(9_182, vec![long])];
    let clip = XZBBox::rect_from_min_max(0, -200, 400, 200).unwrap();
    let job = XZBBox::rect_from_min_max(-872, -872, 1272, 872).unwrap();
    let views = Job::within(whole.to_vec(), &job, padded(&job));
    let args = world_turned(TURN);
    let world = World {
        elements: &whole,
        llbbox: llbbox(),
        xzbbox: &clip,
        outlines: &HashSet::new(),
        args: &args,
        ground: &|_, _| 0,
        job: Some(&views),
    };
    let corners = |ring: &[(i32, i32)]| -> std::collections::BTreeSet<(i32, i32)> {
        ring.iter().copied().collect()
    };
    for (i, own) in whole.iter().enumerate() {
        let on = Replaced {
            all: vec![&views.views[i]],
            own: &[own],
            decides: true,
        };
        let ProcessedElement::Relation(r) = own else {
            unreachable!()
        };
        let built = relation_outer_rings(r, &clip);
        let cut = |ring: &[(i32, i32)]| {
            let nodes: Vec<ProcessedNode> = ring
                .iter()
                .map(|&(x, z)| ProcessedNode {
                    id: 0,
                    tags: Default::default(),
                    x,
                    z,
                })
                .collect();
            let cut = crate::clipping::clip_way_to_bbox(&nodes, &clip);
            corners(&cut.iter().map(|n| (n.x, n.z)).collect::<Vec<_>>())
        };
        let rings = rings_of(&on, &world);
        assert_eq!(rings.len(), built.len(), "relation {}", r.id);
        // Each job ring is keyed by the ring the piece builds with the same corners.
        for (id, ring) in &rings {
            let here = built.iter().find(|(_, b)| {
                corners(&b.iter().map(|n| (n.x, n.z)).collect::<Vec<_>>()) == cut(ring)
            });
            assert_eq!(*id, here.map(|h| h.0), "relation {}", r.id);
            assert!(id.is_some(), "relation {}", r.id);
        }
    }
}

#[test]
fn a_piece_near_an_entry_whose_blocks_it_cannot_write_follows_its_job_and_never_decides_it() {
    let _floor = floor();
    let (ax, az) = anchor();
    let size = [221, 2, 8];
    let schem = floor_of(size, (0..221).flat_map(|x| (0..8).map(move |z| (x, z))));
    let (home, _) = serve_any(vec![schem.clone()]);
    let tags = [("building", "yes")];
    let w1 = ProcessedElement::Way(rect_way(9_191, ax, az, ax + 50, az + 7, &tags));
    let w2 = ProcessedElement::Way(rect_way(9_192, ax + 150, az, ax + 220, az + 7, &tags));
    let drawing = (&schem[..], size, [0, 0, 0]);
    let keys = [("way", 9_191), ("way", 9_192)];
    let list = list_of(&[entry_with(&keys, Some(drawing), None, &home)], &home);
    let rect = |x0, x1| XZBBox::rect_from_min_max(x0, az - 300, x1, az + 300).unwrap();
    let job = rect(ax - 600, ax + 600);
    let area = |own: XZBBox, held: Vec<ProcessedElement>| {
        let build = crate::one_world::piece_build_rect(&own, &job);
        let clip = padded(&build);
        Area {
            elements: Job::within(held.clone(), &build, clip.clone()).views,
            clip,
            job: Some(Job {
                own,
                ..Job::within(held, &job, padded(&job))
            }),
            ground: |_, _| 0,
        }
    };
    // 64 from the building, with only its west way in its map data; the other piece holds both.
    let band = area(rect(ax - 600, ax - 64), vec![w1.clone()]);
    let near = area(rect(ax - 63, ax + 600), vec![w1, w2]);
    let tmp = tempfile::tempdir().unwrap();
    let (run, decisions) = (Run::new(), Decisions::in_dir(tmp.path()));
    let placed = |area: &Area| outcome(&run, &list, &decisions, area, 0).0;
    assert_eq!((placed(&band), decisions.get("entry/Q1")), (0, None));
    assert_eq!((placed(&near), decisions.get("entry/Q1")), (1, Some(true)));
    assert_eq!(placed(&band), 1, "it follows the job");
}

/// A One World run, its origin at the anchor whatever area it builds.
fn one_world() -> Args {
    let mut args = world_turned(0.0);
    args.one_world_run = Some(crate::one_world::RunContext {
        world_dir: std::path::PathBuf::from("unused"),
        origin_lat: LAT,
        origin_lon: LON,
        extending: false,
        elevation: None,
        replaced_chunks: 0,
        area_id: 0,
        piece: None,
        unit: None,
    });
    args
}

const HOUSE: [i32; 3] = [24, 5, 14];

/// Two houses of `HOUSE` wall to wall, drawn at `TURN` and turning freely, with their buildings.
struct Pair {
    entries: Vec<String>,
    elements: Vec<ProcessedElement>,
}

/// A house whose walls are of `wall`.
fn house_of(wall: &str) -> Vec<u8> {
    let mut cells = Vec::new();
    for (x, z) in (0..24i16).flat_map(|x| (0..14).map(move |z| (x, z))) {
        cells.push(([x, 0, z], "minecraft:stone"));
        if x == 0 || z == 0 || x == 23 || z == 13 {
            cells.extend((1..5).map(|y| ([x, y, z], wall)));
        }
    }
    test_schem(HOUSE.map(|s| s as i16), &cells)
}

fn pair(args: &Args, schems: [&[u8]; 2], home: &str) -> Pair {
    pair_at(args, schems, home, HOUSE[0])
}

/// As `pair`, the second house `step` from the first: one less than its width and they share a wall.
fn pair_at(args: &Args, schems: [&[u8]; 2], home: &str, step: i32) -> Pair {
    let proj = crate::projection::ProjectionSpec::from_args(args).mercator(&llbbox());
    let (ax, az) = landmarks::world_anchor(LAT, LON, llbbox(), args).unwrap();
    // What was drawn in a world turned by `TURN` lies turned back by it here.
    let (sin, cos) = (-TURN).to_radians().sin_cos();
    let here = |x: f64, z: f64| {
        let (a, b) = (x * cos - z * sin, x * sin + z * cos);
        (f64::from(ax) + a, f64::from(az) + b)
    };
    let mut made = Pair {
        entries: Vec::new(),
        elements: Vec::new(),
    };
    for (i, schem) in schems.into_iter().enumerate() {
        let from = f64::from(step) * i as f64;
        let (x, z) = here(from, 0.0);
        let (lat, lon) = (proj.lat_for_z(z + 0.5), proj.lon_for_x(x + 0.5));
        let way = 9_200 + i as u64;
        made.entries.push(format!(
            r#"{{"id": "Q{way}", "name": "House {i}", "level": 1,
            "replaces": [{{"type": "way", "id": {way}}}], "anchor": {{"lat": {lat}, "lon": {lon}}},
            "drawing": {{"level": 1, "turn": {TURN}, "turns": "any",
            "url": "{home}files/{sum}.schem", "sha256": "{sum}", "bytes": {bytes},
            "size": {HOUSE:?}, "origin": [0, 0, 0]}}}}"#,
            sum = sha256_hex(schem),
            bytes = schem.len()
        ));
        let corners = [(0.0, 0.0), (23.0, 0.0), (23.0, 13.0), (0.0, 13.0)];
        let corners = corners.map(|(a, b)| {
            let (x, z) = here(from + a, b);
            (x.round() as i32, z.round() as i32)
        });
        let ring = ring_way(way, &corners, &[("building", "yes")]);
        made.elements.push(ProcessedElement::Way(ring));
    }
    made
}

type PlacedCell = ((i32, i32, i32), String);

/// What a piece building `area` places of the listed drawings about the anchor, by cell.
fn placed_in(
    run: &Run,
    list: &Entries,
    args: &Args,
    elements: &[ProcessedElement],
    area: LLBBox,
) -> (usize, Vec<PlacedCell>) {
    let job = Decisions::default();
    placed_on(run, list, &job, args, elements, area, &|_, _| 0)
}

/// As `placed_in`, with a job's decisions and on the ground `ground`.
fn placed_on(
    run: &Run,
    list: &Entries,
    job: &Decisions,
    args: &Args,
    elements: &[ProcessedElement],
    area: LLBBox,
    ground: &dyn Fn(i32, i32) -> i32,
) -> (usize, Vec<PlacedCell>) {
    let xzbbox = XZBBox::rect_from_min_max(-4096, -4096, 4096, 4096).unwrap();
    let world = World {
        elements,
        llbbox: area,
        xzbbox: &xzbbox,
        outlines: &HashSet::new(),
        args,
        ground,
        job: None,
    };
    let (landmarks, _) = run.prescan_in(list, job, &world);
    let count = landmarks.placement_count();
    let (ax, az) = landmarks::world_anchor(LAT, LON, area, args).unwrap();
    let bbox = XZBBox::rect_from_min_max(ax - 70, az - 70, ax + 70, az + 70).unwrap();
    let path = std::path::PathBuf::from("/dev/null/unused");
    let mut editor = crate::world_editor::WorldEditor::new(path, &bbox, area);
    let row = |z: i32| (-70..=70).map(move |x| ground(ax + x, az + z) as f32);
    let heights = (-70..=70).map(|z| row(z).collect()).collect();
    let land = crate::ground::Ground::new_elevation_test(heights, 141, 141);
    editor.set_ground(Arc::new(land));
    editor.set_ground_origin(ax - 70, az - 70);
    landmarks.place(&mut editor, args, &(0..count).collect::<Vec<_>>());
    let mut cells = Vec::new();
    for (x, z) in (-70..=70).flat_map(|x| (-70..=70).map(move |z| (x, z))) {
        for y in 0..16 {
            if let Some(block) = editor.get_block_absolute(ax + x, y, az + z) {
                cells.push(((x, y, z), block.name().to_string()));
            }
        }
    }
    (count, cells)
}

/// How far along the pair a column about the anchor lies: the first house up to 24.
fn along(x: i32, z: i32) -> f64 {
    let (sin, cos) = (-TURN).to_radians().sin_cos();
    f64::from(x) * cos + f64::from(z) * sin
}

/// How much air of layer `y` the walls keep from the open, in the first house and the second.
fn rooms(cells: &[PlacedCell], y: i32) -> [usize; 2] {
    let walls: HashSet<(i32, i32)> = cells
        .iter()
        .filter(|c| c.0 .1 == y)
        .map(|c| (c.0 .0, c.0 .2))
        .collect();
    let all = || (-70..=70).flat_map(|x| (-70..=70).map(move |z| (x, z)));
    let (mut open, mut todo) = (HashSet::from([(-70i32, -70i32)]), vec![(-70, -70)]);
    while let Some((x, z)) = todo.pop() {
        for c in [(x + 1, z), (x - 1, z), (x, z + 1), (x, z - 1)] {
            let inside = (-70..=70).contains(&c.0) && (-70..=70).contains(&c.1);
            if inside && !walls.contains(&c) && open.insert(c) {
                todo.push(c);
            }
        }
    }
    let shut = all().filter(|c| !walls.contains(c) && !open.contains(c));
    let mut rooms = [0; 2];
    shut.for_each(|(x, z)| rooms[usize::from(along(x, z) > 23.5)] += 1);
    rooms
}

/// Nine tenths of the air in a house of `HOUSE`.
const SHUT: usize = 22 * 12 * 9 / 10;

/// Areas about the anchor, no two with the same middle.
fn pieces() -> Vec<LLBBox> {
    let step = |i: i32| f64::from(i) * 0.000_013_7;
    (0..12)
        .map(|i| {
            let (south, west) = (40.7432 - step(i * 5 % 12), -73.9983 + step(i * 7 % 12));
            LLBBox::new(south, west, 40.7454 + step(i), -73.9953 + step(i * 11 % 12)).unwrap()
        })
        .collect()
}

// Each piece has a middle of its own: neither it nor the order of the list may move a block.
#[test]
fn drawings_that_touch_are_placed_alike_in_every_piece() {
    let _floor = floor();
    let (one, two) = (house_of("minecraft:bricks"), house_of("minecraft:glass"));
    let (home, _) = serve_files(vec![one.clone(), two.clone()]);
    let (run, args) = (Run::new(), one_world());
    let mut made = pair(&args, [&one, &two], &home);
    let mut first = None;
    for area in pieces() {
        let list = list_of(&made.entries, &home);
        made.entries.reverse();
        let (count, cells) = placed_in(&run, &list, &args, &made.elements, area);
        assert_eq!(count, 2);
        let of = |name: &str| cells.iter().filter(|c| c.1.contains(name)).count();
        assert!(of("brick") >= 70 * 4 && of("glass") >= 70 * 4);
        let first = first.get_or_insert_with(|| cells.clone());
        assert!(*first == cells, "a piece places them otherwise");
    }
}

// The same file for both: each stands on its own building.
#[test]
fn two_touching_drawings_of_one_file_both_stand() {
    let _floor = floor();
    let schem = house_of("minecraft:bricks");
    let (home, _) = serve_files(vec![schem.clone()]);
    let (run, args) = (Run::new(), one_world());
    let made = pair(&args, [&schem, &schem], &home);
    let list = list_of(&made.entries, &home);
    let (count, cells) = placed_in(&run, &list, &args, &made.elements, llbbox());
    assert_eq!(count, 2);
    let walls = cells.iter().filter(|c| c.1.contains("brick")).count();
    assert!(walls >= 2 * 70 * 4, "{walls}");
}

#[test]
fn a_neighbour_that_cannot_be_had_keeps_both_out_and_a_far_one_neither() {
    let _floor = floor();
    let (one, two) = (house_of("minecraft:bricks"), house_of("minecraft:glass"));
    let (home, _) = serve_files(vec![one.clone()]);
    let args = one_world();
    let made = pair(&args, [&one, &two], &home);
    let list = list_of(&made.entries, &home);
    let (count, _) = placed_in(&Run::new(), &list, &args, &made.elements, llbbox());
    assert_eq!(count, 0, "never one of them turned on its own");
    // The group is the list's matter, in either's eyes the same.
    let group = |list: &Entries, i: usize| -> Vec<String> {
        let entry = &list.entries[i];
        let drawing = entry.drawing.as_ref().unwrap();
        let group = group_of(list, entry, drawing, llbbox(), &args).unwrap();
        group.iter().map(|m| m.entry.id.clone()).collect()
    };
    assert_eq!(group(&list, 0), ["Q9200", "Q9201"]);
    assert_eq!(group(&list, 1), ["Q9200", "Q9201"]);
    let bound = made.entries[1].replace(r#""turns": "any","#, "");
    let list = list_of(&[made.entries[0].clone(), bound], &home);
    assert!(group(&list, 0).is_empty(), "the other does not turn freely");
}

// Refused for its ground, or its building not in the piece, it takes no wall of the other away.
#[test]
fn a_drawing_stands_whole_where_the_one_it_was_turned_with_does_not() {
    let _floor = floor();
    let (one, two) = (house_of("minecraft:bricks"), house_of("minecraft:glass"));
    let (home, _) = serve_files(vec![one.clone(), two.clone()]);
    let (run, args) = (Run::new(), one_world());
    for step in [24, 23] {
        let made = pair_at(&args, [&one, &two], &home, step);
        let list = list_of(&made.entries, &home);
        let (ax, az) = landmarks::world_anchor(LAT, LON, llbbox(), &args).unwrap();
        for gone in 0..2 {
            let rough = |x: i32, z: i32| {
                let second = along(x - ax, z - az) > 24.0;
                i32::from(second == (gone == 1)) * (z * 7).rem_euclid(90)
            };
            let job = Decisions::default();
            let on = |elements: &[ProcessedElement], ground: &dyn Fn(i32, i32) -> i32| {
                placed_on(&run, &list, &job, &args, elements, llbbox(), ground)
            };
            for (count, cells) in [
                on(&made.elements, &rough),
                on(&made.elements[1 - gone..2 - gone], &|_, _| 0),
            ] {
                assert_eq!(count, 1, "{gone}");
                for y in 2..=5 {
                    let shut = rooms(&cells, y);
                    assert!(shut[1 - gone] >= SHUT, "{gone}: {shut:?} on layer {y}");
                }
            }
        }
    }
}

#[test]
fn drawings_that_touch_on_two_levels_are_both_shut() {
    let _floor = floor();
    let (one, two) = (house_of("minecraft:bricks"), house_of("minecraft:glass"));
    let (home, _) = serve_files(vec![one.clone(), two.clone()]);
    let (run, args) = (Run::new(), one_world());
    for step in [24, 23] {
        let made = pair_at(&args, [&one, &two], &home, step);
        let (ax, az) = landmarks::world_anchor(LAT, LON, llbbox(), &args).unwrap();
        for swapped in [false, true] {
            let mut entries = made.entries.clone();
            if swapped {
                entries.reverse();
            }
            let list = list_of(&entries, &home);
            for levels in [[0, 3], [3, 0]] {
                let step = |x, z| levels[usize::from(along(x - ax, z - az) > 24.0)];
                let job = Decisions::default();
                let area = llbbox();
                let (count, cells) =
                    placed_on(&run, &list, &job, &args, &made.elements, area, &step);
                assert_eq!(count, 2);
                for (i, level) in levels.into_iter().enumerate() {
                    for y in level + 2..=level + 5 {
                        let shut = rooms(&cells, y);
                        assert!(shut[i] >= SHUT, "{levels:?}: {shut:?} on layer {y}");
                    }
                }
            }
        }
    }
}

// The first piece could not get the second file; the next can, and places what is undecided.
#[test]
fn a_download_that_fails_in_one_piece_leaves_no_half_of_a_pair() {
    let _floor = floor();
    let (one, two) = (house_of("minecraft:bricks"), house_of("minecraft:glass"));
    let (poor, _) = serve_files(vec![one.clone()]);
    let (rich, _) = serve_files(vec![one.clone(), two.clone()]);
    let args = one_world();
    let tmp = tempfile::tempdir().unwrap();
    let job = Decisions::in_dir(tmp.path());
    let in_piece = |home: &str, seen: std::ops::Range<usize>| {
        let made = pair(&args, [&one, &two], home);
        let list = list_of(&made.entries, home);
        let elements = &made.elements[seen];
        placed_on(
            &Run::new(),
            &list,
            &job,
            &args,
            elements,
            llbbox(),
            &|_, _| 0,
        )
    };
    assert_eq!(in_piece(&poor, 0..1).0, 0);
    let (count, cells) = in_piece(&rich, 0..2);
    assert_eq!(count, 1, "the first is decided");
    assert!((2..=5).all(|y| rooms(&cells, y)[1] >= SHUT));
}

#[test]
fn a_piece_without_a_neighbours_file_still_places_what_the_job_decided() {
    let _floor = floor();
    let (one, two) = (house_of("minecraft:bricks"), house_of("minecraft:glass"));
    let (poor, _) = serve_files(vec![one.clone()]);
    let (rich, _) = serve_files(vec![one.clone(), two.clone()]);
    let args = one_world();
    let tmp = tempfile::tempdir().unwrap();
    let job = Decisions::in_dir(tmp.path());
    let in_piece = |home: &str| {
        let made = pair(&args, [&one, &two], home);
        let list = list_of(&made.entries, home);
        let area = llbbox();
        placed_on(
            &Run::new(),
            &list,
            &job,
            &args,
            &made.elements,
            area,
            &|_, _| 0,
        )
    };
    assert_eq!(in_piece(&rich).0, 2);
    let (count, cells) = in_piece(&poor);
    assert_eq!(count, 1, "the second's own file is not to be had");
    assert!((2..=5).all(|y| rooms(&cells, y)[0] >= SHUT));
}

#[test]
fn more_drawings_than_are_turned_as_one_all_turn_alone() {
    let args = one_world();
    let proj = crate::projection::ProjectionSpec::from_args(&args).mercator(&llbbox());
    let row = |count: usize| {
        let entry = |i: usize| {
            let sum = "ab".repeat(32);
            let (lat, lon) = (proj.lat_for_z(0.5), proj.lon_for_x(24.0 * i as f64 + 0.5));
            format!(
                r#"{{"id": "Q{way}", "name": "House {i}", "level": 1,
                "replaces": [{{"type": "way", "id": {way}}}],
                "anchor": {{"lat": {lat}, "lon": {lon}}},
                "drawing": {{"level": 1, "turn": 0, "turns": "any",
                "url": "http://127.0.0.1:1/files/{sum}.schem", "sha256": "{sum}", "bytes": 99,
                "size": {HOUSE:?}, "origin": [0, 0, 0]}}}}"#,
                way = 9_300 + i
            )
        };
        list_of(
            &(0..count).map(entry).collect::<Vec<_>>(),
            "http://127.0.0.1:1/",
        )
    };
    for (count, together) in [(6, Some(6)), (7, None)] {
        let list = row(count);
        assert_eq!(list.entries.len(), count);
        for entry in &list.entries {
            let drawing = entry.drawing.as_ref().unwrap();
            let group = group_of(&list, entry, drawing, llbbox(), &args);
            assert_eq!(group.map(|g| g.len()), together, "{count}: {}", entry.id);
        }
    }
}
