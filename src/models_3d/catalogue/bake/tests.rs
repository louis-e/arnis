use super::super::index::Kind;
use super::super::placement::tests::{glb, Prim};
use super::*;
use std::sync::Mutex;

const CC0: &str = "https://creativecommons.org/publicdomain/zero/1.0/";
const LAT: f64 = 51.8343;
const LON: f64 = 6.6133;

/// What a model file is made to do to the child in a test: no file at hand does any of it.
pub(super) fn played(glb: &[u8]) {
    let says = |mark: &[u8]| glb.windows(mark.len()).any(|w| w == mark);
    if says(b"never ends") {
        loop {
            std::thread::sleep(Duration::from_millis(100));
        }
    }
    if says(b"grows without end") {
        // Fast where the limit on memory holds, slowly where only the time limit ends it.
        let (step, pause) = match cfg!(target_os = "linux") {
            true => (64 << 20, 1),
            false => (4 << 20, 25),
        };
        let mut held: Vec<Vec<u8>> = Vec::new();
        loop {
            held.push(vec![1u8; step]);
            std::thread::sleep(Duration::from_millis(pause));
        }
    }
    if says(b"dies") {
        std::process::abort();
    }
}

/// The child of a test's bake: this test program, asked for the one test below.
fn child(job: &Path) -> Command {
    let mut child = Command::new(std::env::current_exe().unwrap());
    let name = "models_3d::catalogue::bake::tests::the_child_judges_the_file_its_job_names";
    child
        .args(["--exact", name, "--ignored", "--test-threads=1"])
        .env("ARNIS_JUDGE_JOB", job);
    child
}

/// Not a test of its own: what the bakes of the tests start as their child.
#[test]
#[ignore]
fn the_child_judges_the_file_its_job_names() {
    if let Some(job) = std::env::var_os("ARNIS_JUDGE_JOB") {
        judge_file(Path::new(&job)).unwrap();
    }
}

fn sum(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    let sum = Sha256::digest(bytes);
    sum.iter().map(|b| format!("{b:02x}")).collect()
}

/// A tower 12 m square and 24 m high, of more triangles than a plain box.
fn tower() -> Vec<u8> {
    let prims: Vec<Prim> = (0..48)
        .map(|i| {
            let y = i as f32 * 0.5;
            ("lm_stone", [0.6; 3], [0.0, y, -12.0], [12.0, y + 0.5, 0.0])
        })
        .collect();
    glb(&prims)
}

/// A file that is a model by its head alone, and says what it does to its judge.
fn playing(mark: &str) -> Vec<u8> {
    let mut file = b"glTF".to_vec();
    file.extend(2u32.to_le_bytes());
    file.extend((12 + mark.len() as u32).to_le_bytes());
    file.extend(mark.as_bytes());
    file
}

/// A model as the API lists it, replacing way `way` with `file`.
fn listed(id: &str, way: u64, file: &[u8], license_url: &str) -> serde_json::Value {
    let sha = sum(file);
    serde_json::json!({
        "id": id, "name": id, "nameEn": id.to_uppercase(), "lat": LAT, "lon": LON,
        "osm": [{"type": "way", "id": way}], "updated": "t", "license": "a licence",
        "licenseUrl": license_url, "credit": "c",
        "page": "https://immersivemap.dev/models/1/2/a/",
        "files": {"high": {"url": format!("https://immersivemap.dev/api/models/files/{sha}.glb"),
            "sha256": sha, "bytes": file.len()}}
    })
}

/// A square way of 12 m with its corner at the models' place, as an Overpass answer holds it.
fn square(way: u64, tags: serde_json::Value) -> Vec<serde_json::Value> {
    let (north, east) = (
        12.0 / 110_540.0,
        12.0 / (111_320.0 * LAT.to_radians().cos()),
    );
    let corners = [(0.0, 0.0), (0.0, east), (north, east), (north, 0.0)];
    let first = way * 10;
    let mut out: Vec<serde_json::Value> = (0..4)
        .map(|i| {
            let (lat, lon) = (LAT + corners[i].0, LON + corners[i].1);
            serde_json::json!({"type": "node", "id": first + i as u64, "lat": lat, "lon": lon})
        })
        .collect();
    let nodes = [first, first + 1, first + 2, first + 3, first];
    out.push(serde_json::json!({"type": "way", "id": way, "nodes": nodes, "tags": tags}));
    out
}

fn catalogue(as_of: &str, models: &[serde_json::Value]) -> String {
    let by_id: serde_json::Map<String, serde_json::Value> = models
        .iter()
        .map(|m| (m["id"].as_str().unwrap().to_string(), m.clone()))
        .collect();
    serde_json::json!({"asOf": as_of, "models": by_id}).to_string()
}

/// A bake's folder: the catalogue, the map elements, and the files at hand.
fn folder(
    models: &[serde_json::Value],
    elements: &[Vec<serde_json::Value>],
    files: &[&[u8]],
) -> tempfile::TempDir {
    let tmp = tempfile::tempdir().unwrap();
    std::fs::write(tmp.path().join(CATALOGUE), catalogue("T1", models)).unwrap();
    let elements = serde_json::json!({"elements": elements.concat()});
    std::fs::write(tmp.path().join(ELEMENTS), elements.to_string()).unwrap();
    std::fs::create_dir_all(tmp.path().join(FILES)).unwrap();
    for file in files {
        let path = tmp.path().join(FILES).join(format!("{}.glb", sum(file)));
        std::fs::write(path, file).unwrap();
    }
    tmp
}

fn nothing(_: &str) -> Result<String, String> {
    Err("no request is made in this test".into())
}

/// A bake that asks nothing and judges in children of this test program, `time` seconds each.
fn offline(time: u64) -> Bake<'static> {
    Bake {
        online: false,
        list_url: String::new(),
        get: Box::new(nothing),
        overpass: Box::new(nothing),
        pace: Duration::ZERO,
        child: Box::new(child),
        limits: Limits {
            time: Duration::from_secs(time),
            memory: 1 << 30,
        },
    }
}

/// The same, with a child that cannot be started: a bake that needs one fails.
fn childless() -> Bake<'static> {
    Bake {
        child: Box::new(|_| Command::new("/no/such/program")),
        ..offline(3)
    }
}

fn key_of(model: &serde_json::Value) -> String {
    Record::from_api(model).unwrap().verdict_key()
}

fn counts(d: &Baked) -> [usize; 6] {
    [
        d.listed,
        d.passed,
        d.refused,
        d.judged,
        d.unfinished,
        d.not_fetched,
    ]
}

#[test]
fn a_bake_judges_each_new_file_once_and_a_day_without_changes_writes_the_same_list() {
    let tower = tower();
    let unknown = playing("a file that is not at hand");
    let share_alike = "https://creativecommons.org/licenses/by-sa/4.0/";
    let models = [
        listed("a-tower", 1, &tower, CC0),
        listed("b-house", 2, &tower, CC0),
        listed("c-share-alike", 1, &tower, share_alike),
        listed("d-house-unfetched", 2, &unknown, CC0),
        listed("e-tower-unfetched", 1, &unknown, CC0),
    ];
    let elements = [
        square(1, serde_json::json!({"man_made": "tower"})),
        square(2, serde_json::json!({"building": "yes"})),
    ];
    let tmp = folder(&models, &elements, &[&tower]);
    let list_path = tmp.path().join(LIST);
    let done = bake(tmp.path(), &offline(120)).unwrap();
    // The licence leaves one out, the tags of its building another unfetched; one cannot be had.
    assert_eq!(counts(&done), [5, 1, 1, 2, 0, 1]);
    let text = std::fs::read_to_string(&list_path).unwrap();
    let list = Judged::read(&text);
    assert_eq!(
        (list.notes.len(), list.as_of.as_str(), list.rules),
        (0, "T1", u64::from(RULES))
    );
    let (record, facts) = &list.models[0];
    assert_eq!(
        (record.id.as_str(), record.title.as_str()),
        ("a-tower", "A-TOWER")
    );
    assert_eq!(facts.bounds, [0.0, 0.0, 0.0, 12.0, 12.0, 24.0]);
    assert_eq!((facts.kind, facts.outline.len()), (Kind::Tower, 1));
    assert_eq!(
        list.refused,
        BTreeMap::from([(key_of(&models[1]), "R4 not notable".to_string())]),
        "the file at hand is judged whatever the tags say"
    );
    assert_eq!(text.lines().count(), 5, "a model and a refusal to a line");
    assert!(!tmp.path().join("judging").exists());
    // The next day: nothing is judged, no child is started, and the list is the same to the byte.
    let again = bake(tmp.path(), &childless()).unwrap();
    assert_eq!(counts(&again), [5, 1, 1, 0, 0, 1]);
    assert_eq!(std::fs::read_to_string(&list_path).unwrap(), text);
    // A model that changes what it is called keeps its verdict.
    let mut renamed = models.to_vec();
    renamed[0]["nameEn"] = "The Tower".into();
    std::fs::write(tmp.path().join(CATALOGUE), catalogue("T2", &renamed)).unwrap();
    let again = bake(tmp.path(), &childless()).unwrap();
    assert_eq!(counts(&again), [5, 1, 1, 0, 0, 1]);
    let list = Judged::read(&std::fs::read_to_string(&list_path).unwrap());
    assert_eq!(
        (list.models[0].0.title.as_str(), list.as_of.as_str()),
        ("The Tower", "T2")
    );
    // A list judged under other rules is judged anew.
    let other = text.replacen(&format!("\"rules\":{RULES}"), "\"rules\":0", 1);
    std::fs::write(&list_path, other).unwrap();
    assert!(bake(tmp.path(), &childless()).is_err(), "a child is needed");
    let anew = bake(tmp.path(), &offline(120)).unwrap();
    assert_eq!(counts(&anew), [5, 1, 1, 2, 0, 1]);
    // Without a catalogue there is nothing to bake.
    let bare = tempfile::tempdir().unwrap();
    assert!(bake(bare.path(), &offline(3)).is_err());
}

#[test]
fn a_file_that_never_finishes_grows_without_end_or_kills_its_judge_is_refused_within_the_limits() {
    let (tower, never, grows, dies) = (
        tower(),
        playing("never ends"),
        playing("grows without end"),
        playing("dies"),
    );
    let models = [
        listed("a-tower", 1, &tower, CC0),
        listed("b-never", 1, &never, CC0),
        listed("c-grows", 1, &grows, CC0),
        listed("d-dies", 1, &dies, CC0),
    ];
    let elements = [square(1, serde_json::json!({"man_made": "tower"}))];
    let tmp = folder(&models, &elements, &[&tower, &never, &grows, &dies]);
    let started = Instant::now();
    let done = bake(tmp.path(), &offline(3)).unwrap();
    let took = started.elapsed();
    assert!(took < Duration::from_secs(20), "{took:?}");
    assert_eq!(counts(&done), [4, 1, 3, 4, 3, 0]);
    let list = Judged::read(&std::fs::read_to_string(tmp.path().join(LIST)).unwrap());
    assert_eq!(list.models[0].0.id, "a-tower", "the bake goes on");
    let why = |m: &serde_json::Value| list.refused[&key_of(m)].clone();
    assert_eq!(why(&models[1]), "judging did not finish in 3 s");
    // Out of memory where memory is limited; elsewhere the time limit ends it.
    match cfg!(target_os = "linux") {
        true => assert!(
            why(&models[2]).starts_with("judging broke off ("),
            "{}",
            why(&models[2])
        ),
        false => assert_eq!(why(&models[2]), "judging did not finish in 3 s"),
    }
    assert!(
        why(&models[3]).starts_with("judging broke off ("),
        "{}",
        why(&models[3])
    );
    // Refused for good: the next bake starts no child for any of them.
    let again = bake(tmp.path(), &childless()).unwrap();
    assert_eq!(counts(&again), [4, 1, 3, 0, 0, 0]);
}

/// Answers from saved ones, in order, noting what was asked; an empty one is a failure.
fn saved<'a>(
    answers: &'a [&'a str],
    asked: &'a Mutex<Vec<String>>,
) -> impl Fn(&str) -> Result<String, String> + 'a {
    move |query: &str| {
        let mut asked = asked.lock().unwrap();
        asked.push(query.to_string());
        match answers.get(asked.len() - 1) {
            Some(answer) if !answer.is_empty() => Ok(answer.to_string()),
            _ => Err("HTTP 503".into()),
        }
    }
}

#[test]
fn the_catalogue_is_read_whole_once_and_then_by_what_changed() {
    let model = |id: &str, updated: &str| serde_json::json!({"id": id, "updated": updated});
    let answer = |as_of: &str, models: &[serde_json::Value], removed: &[&str], next: &str| {
        let next = (!next.is_empty()).then(|| format!("https://immersivemap.dev/api/models{next}"));
        let page =
            serde_json::json!({"asOf": as_of, "models": models, "removed": removed, "next": next});
        page.to_string()
    };
    let url = "https://immersivemap.dev/api/models";
    let pages = [
        answer("T1", &[model("a", "1"), model("b", "1")], &[], "?after=b"),
        answer("T1b", &[model("c", "1")], &[], ""),
        answer(
            "T2",
            &[model("b", "2"), model("d", "2"), model("a", "1")],
            &["c", "zz"],
            "",
        ),
        answer("T3", &[], &[], ""),
        answer("T4", &[], &[], "?since=T2&after=x"),
    ];
    let pages: Vec<&str> = pages.iter().map(String::as_str).collect();
    let asked = Mutex::new(Vec::new());
    let get = saved(&pages, &asked);
    let mut state = Catalogue::default();
    assert_eq!(
        read_catalogue(&mut state, url, &get).unwrap(),
        "3 models read"
    );
    assert_eq!((state.as_of.as_str(), state.models.len()), ("T1", 3));
    assert_eq!(
        asked.lock().unwrap()[..2],
        [url.to_string(), format!("{url}?after=b")]
    );
    // Afterwards only what changed since, by the list's own time.
    assert_eq!(
        read_catalogue(&mut state, url, &get).unwrap(),
        "2 changed, 1 removed"
    );
    assert_eq!(asked.lock().unwrap()[2], format!("{url}?since=T1"));
    let ids: Vec<&str> = state.models.keys().map(String::as_str).collect();
    assert_eq!((state.as_of.as_str(), ids), ("T2", vec!["a", "b", "d"]));
    assert_eq!(state.models["b"]["updated"], "2");
    // A day without changes leaves the catalogue as it was, its time too.
    let before = serde_json::to_string(&state).unwrap();
    assert_eq!(
        read_catalogue(&mut state, url, &get).unwrap(),
        "0 changed, 0 removed"
    );
    assert_eq!(serde_json::to_string(&state).unwrap(), before);
    assert_eq!(asked.lock().unwrap()[3], format!("{url}?since=T2"));
    // Pages that break off, are no list or do not end change nothing.
    for (answers, why) in [
        (vec![pages[4], ""], "HTTP 503"),
        (vec!["<html>"], "not a list"),
        (vec![pages[4]; MAX_PAGES + 1], "its pages do not end"),
    ] {
        let asked = Mutex::new(Vec::new());
        let failed = read_catalogue(&mut state, url, &saved(&answers, &asked));
        assert_eq!(failed.unwrap_err(), why);
        assert_eq!(serde_json::to_string(&state).unwrap(), before);
    }
    // As many pages as a list may come in are a list.
    let mut longest = vec![pages[4]; MAX_PAGES - 1];
    longest.push(pages[3]);
    let asked = Mutex::new(Vec::new());
    assert!(read_catalogue(&mut state, url, &saved(&longest, &asked)).is_ok());
    assert_eq!(asked.lock().unwrap().len(), MAX_PAGES);
    let mut none = Catalogue::default();
    let asked = Mutex::new(Vec::new());
    assert!(read_catalogue(&mut none, url, &saved(&[pages[0], ""], &asked)).is_err());
    assert_eq!(none, Catalogue::default(), "half a first list is none");
    // Only the catalogue's own list is an address for a page.
    assert!(on_the_list("https://immersivemap.dev/api/models?since=T1"));
    for other in [
        "http://immersivemap.dev/api/models",
        "https://example.org/api/models",
        "https://immersivemap.dev/api/models/files/x.glb",
    ] {
        assert!(!on_the_list(other), "{other}");
    }
}

/// Map elements in the shape of an Overpass answer to the bake's query: way 48859890, relation
/// 451292 with its way, node 4481478260 and every corner, as OpenStreetMap held them on
/// 15 December 2026; a way 404 that is asked for too is not among them.
const SAVED_ELEMENTS: &str =
    include_str!("../../../../tests/fixtures/model_catalogue_elements.json");

#[test]
fn listed_elements_are_asked_of_overpass_by_id_once_and_kept() {
    let moscow = (55.7496, 37.6102);
    let wanted: HashMap<(String, u64), (f64, f64)> = [
        ("way", 48_859_890),
        ("relation", 451_292),
        ("node", 4_481_478_260),
        ("way", 404),
    ]
    .iter()
    .map(|(k, i)| ((k.to_string(), *i), moscow))
    .collect();
    let asked = Mutex::new(Vec::new());
    let answers = [SAVED_ELEMENTS];
    let none = Duration::ZERO;
    let mut store = Elements::default();
    let read = read_elements(&mut store, &wanted, &saved(&answers, &asked), none);
    assert_eq!(read, Ok(1));
    // By id, within the square the models stand in and some way round it.
    assert_eq!(
        asked.lock().unwrap()[0],
        "[out:json][timeout:120][bbox:55.68,37.58,55.82,37.72];\
         (node(id:4481478260);way(id:404,48859890);relation(id:451292);)->.listed;\
         (way(r.listed);)->.members;(node(w.members);node(w.listed);)->.nodes;\
         .listed out body;.members out body;.nodes out skel qt;"
    );
    assert_eq!(store.missing, [("way".to_string(), 404)], "not in the map");
    let kinds = store.elements.iter().map(|e| e["type"].as_str().unwrap());
    assert!(kinds.is_sorted_by_key(kind_rank), "nodes, ways, relations");
    // What the rules read is all there: the listed elements, a relation's ways, every corner.
    let data: OsmData = serde_json::from_value(serde_json::to_value(&store).unwrap()).unwrap();
    let seen = |kind: &str, id: u64| {
        let mut m = listed("m", id, b"", CC0);
        m["osm"][0]["type"] = kind.into();
        let r = Record::from_api(&m).unwrap();
        seen_of(&rules::survey(&data, std::iter::once(&r)), &r)
    };
    let church = seen("way", 48_859_890);
    assert!(church.tags[0].contains_key("building"), "{:?}", church.tags);
    assert_eq!((church.rings.len(), church.outline.len()), (1, 1));
    assert!(church.rings[0].1.len() > 8, "every corner has its place");
    let telegraph = seen("relation", 451_292);
    assert!(!telegraph.rings.is_empty() && telegraph.rings.iter().all(|(_, r)| r.len() >= 4));
    let monument = seen("node", 4_481_478_260);
    assert!(!monument.tags[0].is_empty(), "a listed node keeps its tags");
    // Asked once: neither what is held nor what the map lacks is asked for again.
    let read = read_elements(&mut store, &wanted, &saved(&answers, &asked), none);
    assert_eq!((read, asked.lock().unwrap().len()), (Ok(0), 1));
    // More than one request's worth goes in batches, and models far apart by their squares.
    let mut more: HashMap<(String, u64), (f64, f64)> = (1..=BATCH as u64 + 1)
        .map(|i| (("way".to_string(), i), moscow))
        .collect();
    more.insert(("way".to_string(), 999), (LAT, LON));
    let asked = Mutex::new(Vec::new());
    let held = store.elements.len();
    let answers = [SAVED_ELEMENTS, SAVED_ELEMENTS, ""];
    let failed = read_elements(&mut store, &more, &saved(&answers, &asked), none);
    // A request that fails keeps what there is and fails the bake.
    assert!(failed.unwrap_err().contains("HTTP 503"));
    let asked = asked.into_inner().unwrap();
    assert_eq!(asked.len(), 3);
    assert!(asked[0].contains("[bbox:51.78,6.58,51.92,6.72];(way(id:999);)"));
    assert!(asked[1].contains(",300);)") && asked[2].contains("(way(id:301);)"));
    assert_eq!(store.elements.len(), held);
    assert!(store.missing.contains(&("way".to_string(), 300)));
    let unasked = ("way".to_string(), BATCH as u64 + 1);
    assert!(!store.missing.contains(&unasked), "not asked, not missing");
}
