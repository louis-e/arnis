use super::super::index::Kind;
use super::super::placement::tests::{glb, Prim};
use super::*;
use std::sync::Mutex;

const CC0: &str = "https://creativecommons.org/publicdomain/zero/1.0/";
const LAT: f64 = 51.8343;
const LON: f64 = 6.6133;
const AS_OF: &str = "2026-12-15T09:19:45.749Z";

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
        // Past 3 GiB it only waits, so a limit that does not hold shows as the time limit.
        while held.len() * step < 3 << 30 {
            held.push(vec![1u8; step]);
            std::thread::sleep(Duration::from_millis(pause));
        }
        loop {
            std::thread::sleep(Duration::from_millis(100));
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
    std::fs::write(tmp.path().join(CATALOGUE), catalogue(AS_OF, models)).unwrap();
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
        time: Duration::from_secs(3600),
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
        (0, AS_OF, u64::from(RULES))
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
    renamed[0]["nameEn"] = format!("The Tower{}", "!".repeat(400)).into();
    // The catalogue's time is written in the one form a run reads, whatever form it came in.
    let later = catalogue("2026-12-16T02:30:00+03:00", &renamed);
    std::fs::write(tmp.path().join(CATALOGUE), later).unwrap();
    let again = bake(tmp.path(), &childless()).unwrap();
    assert_eq!(counts(&again), [5, 1, 1, 0, 0, 1]);
    let list = Judged::read(&std::fs::read_to_string(&list_path).unwrap());
    let title = &list.models[0].0.title;
    assert!(title.starts_with("The Tower!") && title.chars().count() == TEXT);
    assert_eq!(list.as_of, "2026-12-15T23:30:00Z");
    // A list judged under other rules is judged anew.
    let other = text.replacen(&format!("\"rules\":{RULES}"), "\"rules\":0", 1);
    std::fs::write(&list_path, other).unwrap();
    assert!(bake(tmp.path(), &childless()).is_err(), "a child is needed");
    let anew = bake(tmp.path(), &offline(120)).unwrap();
    assert_eq!(counts(&anew), [5, 1, 1, 2, 0, 1]);
    // A time no run would read is not written: the list at hand stays.
    let kept_list = std::fs::read_to_string(&list_path).unwrap();
    std::fs::write(
        tmp.path().join(CATALOGUE),
        catalogue("next Tuesday", &models),
    )
    .unwrap();
    assert!(bake(tmp.path(), &offline(120))
        .unwrap_err()
        .contains("time"));
    assert_eq!(std::fs::read_to_string(&list_path).unwrap(), kept_list);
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
    let refusals = || {
        let list = Judged::read(&std::fs::read_to_string(tmp.path().join(LIST)).unwrap());
        assert_eq!(list.models[0].0.id, "a-tower", "the bake goes on");
        models[1..]
            .iter()
            .map(|m| list.refused[&key_of(m)].clone())
            .collect::<Vec<_>>()
    };
    // A loaded Linux runner needs seconds to start a child before the memory limit can end it.
    let secs: u64 = if cfg!(target_os = "linux") { 8 } else { 2 };
    let late = format!("judging did not finish in {secs} s, try 1 of 3");
    let started = Instant::now();
    let done = bake(tmp.path(), &offline(secs)).unwrap();
    let took = started.elapsed();
    assert!(took < Duration::from_secs(secs + 13), "{took:?}");
    assert_eq!(counts(&done), [4, 1, 3, 4, 3, 0]);
    let why = refusals();
    assert_eq!(why[0], late);
    // Out of memory where memory is limited; elsewhere the time limit ends it.
    match cfg!(target_os = "linux") {
        true => assert!(
            why[1].starts_with("judging broke off (signal 6)"),
            "{}",
            why[1]
        ),
        false => assert_eq!(why[1], late),
    }
    assert!(why[2].starts_with("judging broke off (") && why[2].ends_with(", try 1 of 3"));
    // The machine may have been at fault: the three are judged again in the next two bakes.
    for tries in [2, 3] {
        assert_eq!(
            counts(&bake(tmp.path(), &offline(secs)).unwrap()),
            [4, 1, 3, 3, 3, 0]
        );
        let last = format!(", try {tries} of 3");
        assert!(
            refusals().iter().all(|why| why.ends_with(&last)),
            "{:?}",
            refusals()
        );
    }
    // Then refused for good: a later bake starts no child for any of them.
    let again = bake(tmp.path(), &childless()).unwrap();
    assert_eq!(counts(&again), [4, 1, 3, 0, 0, 0]);
    assert_eq!(tried("judging broke off (signal 6), try 2 of 3"), Some(2));
    assert_eq!(tried("R4 not notable"), None);
}

/// As the workflow runs it: an ordinary file must come through its judging under the real limits.
#[cfg(target_os = "linux")]
#[test]
fn on_linux_an_ordinary_file_is_judged_under_the_memory_limit_the_job_sets() {
    let tower = tower();
    let models = [listed("a-tower", 1, &tower, CC0)];
    let elements = [square(1, serde_json::json!({"man_made": "tower"}))];
    let tmp = folder(&models, &elements, &[&tower]);
    let real = Bake {
        limits: Limits {
            time: JUDGE_TIME,
            memory: JUDGE_MEMORY,
        },
        ..offline(0)
    };
    let done = bake(tmp.path(), &real).unwrap();
    let list = std::fs::read_to_string(tmp.path().join(LIST)).unwrap();
    assert_eq!(
        counts(&done),
        [1, 1, 0, 1, 0, 0],
        "a sound model was not judged under the {JUDGE_MEMORY} bytes a child may have: the limit \
         is too tight for this program, or does not mean what bake.rs takes it to mean: {list}"
    );
}

#[test]
fn a_bake_whose_map_elements_cannot_all_be_read_goes_on_with_those_it_has() {
    let tower = tower();
    let mut far = listed("b-waits", 9, &tower, CC0);
    far["lat"] = (LAT + 1.0).into();
    let models = [listed("a-tower", 1, &tower, CC0), far];
    let elements = [square(1, serde_json::json!({"man_made": "tower"}))];
    let tmp = folder(&models, &elements, &[&tower]);
    let unchanged =
        |_: &str| Ok(r#"{"asOf": "T1", "models": [], "removed": [], "next": null}"#.to_string());
    let asked = Mutex::new(Vec::new());
    let refusing = Bake {
        online: true,
        list_url: "https://immersivemap.dev/api/models".into(),
        get: Box::new(unchanged),
        overpass: Box::new(saved(&[""], &asked)),
        ..offline(120)
    };
    let done = bake(tmp.path(), &refusing).unwrap();
    assert_eq!(
        (counts(&done), done.waiting, done.overpass_requests),
        ([2, 1, 0, 1, 0, 0], 1, 1)
    );
    assert!(done
        .said
        .iter()
        .any(|line| line.contains("no more asked in this bake (HTTP 503)")));
    let list = Judged::read(&std::fs::read_to_string(tmp.path().join(LIST)).unwrap());
    assert_eq!(
        (list.models.len(), list.refused.len()),
        (1, 0),
        "nothing is said of the one that waits"
    );
    // The next bake asks again, and judges the model once its elements are read.
    let answer = serde_json::json!({"elements": square(9, serde_json::json!({"building": "yes"}))});
    let answer = answer.to_string();
    let answers = [answer.as_str()];
    let asked = Mutex::new(Vec::new());
    let answering = Bake {
        overpass: Box::new(saved(&answers, &asked)),
        ..refusing
    };
    let done = bake(tmp.path(), &answering).unwrap();
    assert_eq!(
        (counts(&done), done.waiting, done.overpass_requests),
        ([2, 1, 1, 1, 0, 0], 0, 1)
    );
    assert!(asked.lock().unwrap()[0].contains("(way(id:9);)"));
    // A list longer than a run reads is not written.
    assert!(kept(tmp.path(), &" ".repeat(MAX_LIST_BYTES + 1)).is_err());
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

/// A record of `id` at a place, listing elements.
fn lister(id: &str, place: (f64, f64), listed_elements: &[(&str, u64)]) -> Record {
    let mut m = listed(id, 0, b"", CC0);
    (m["lat"], m["lon"]) = (place.0.into(), place.1.into());
    let osm: Vec<serde_json::Value> = listed_elements
        .iter()
        .map(|(kind, id)| serde_json::json!({"type": kind, "id": id}))
        .collect();
    m["osm"] = osm.into();
    Record::from_api(&m).unwrap()
}

const MOSCOW: (f64, f64) = (55.7496, 37.6102);

/// `read_elements` without a pause: the requests made and why the asking stopped.
fn ask_for(
    store: &mut Elements,
    open: &[&Record],
    ask: &dyn Fn(&str) -> Result<String, String>,
    now: u64,
) -> (usize, Option<String>) {
    let (asked, stopped, _) = read_elements(store, open, ask, Duration::ZERO, now);
    (asked, stopped)
}
const WEEK: u64 = 7 * 24 * 3600;

#[test]
fn listed_elements_are_asked_of_overpass_by_id_once_and_kept() {
    let church = [("way", 48_859_890), ("relation", 451_292)];
    let all = [church[0], church[1], ("node", 4_481_478_260), ("way", 404)];
    let model = lister("m", MOSCOW, &all);
    let asked = Mutex::new(Vec::new());
    let answers = [SAVED_ELEMENTS, r#"{"elements": []}"#];
    let mut store = Elements::default();
    let read = ask_for(&mut store, &[&model], &saved(&answers, &asked), 1000);
    assert_eq!(read, (1, None));
    // By id, within the square the model stands in and some way round it.
    assert_eq!(
        asked.lock().unwrap()[0],
        "[out:json][timeout:120][bbox:55.68,37.58,55.82,37.72];\
         (node(id:4481478260);way(id:404,48859890);relation(id:451292);)->.listed;\
         (way(r.listed);)->.members;(node(w.members);node(w.listed);)->.nodes;\
         .listed out body;.members out body;.nodes out skel qt;"
    );
    let lacked = vec![("way".to_string(), 404)];
    assert_eq!(store.absent["m"], (1000, lacked.clone()), "not in the map");
    let kinds = store.elements.iter().map(|e| e["type"].as_str().unwrap());
    assert!(kinds.is_sorted_by_key(kind_rank), "nodes, ways, relations");
    assert!(
        store.lacking(&store.held(), &model).is_empty(),
        "ready to be judged"
    );
    // What the rules read is all there: the listed elements, a relation's ways, every corner.
    let data: OsmData = serde_json::from_value(serde_json::to_value(&store).unwrap()).unwrap();
    let seen = |kind: &str, id: u64| {
        let r = lister("one", MOSCOW, &[(kind, id)]);
        seen_of(&rules::survey(&data, std::iter::once(&r)), &r)
    };
    let church_seen = seen("way", 48_859_890);
    assert!(church_seen.tags[0].contains_key("building"));
    assert_eq!((church_seen.rings.len(), church_seen.outline.len()), (1, 1));
    assert!(
        church_seen.rings[0].1.len() > 8,
        "every corner has its place"
    );
    let telegraph = seen("relation", 451_292);
    assert!(!telegraph.rings.is_empty() && telegraph.rings.iter().all(|(_, r)| r.len() >= 4));
    let monument = seen("node", 4_481_478_260);
    assert!(!monument.tags[0].is_empty(), "a listed node keeps its tags");
    // Asked once: neither what is held nor what the map lacked for this model is asked again,
    let again = ask_for(
        &mut store,
        &[&model],
        &saved(&answers, &asked),
        1000 + WEEK - 1,
    );
    assert_eq!((again, asked.lock().unwrap().len()), ((0, None), 1));
    // until a week has passed: the map may hold it by then.
    let later = ask_for(&mut store, &[&model], &saved(&answers, &asked), 1000 + WEEK);
    assert_eq!(later, (1, None));
    assert!(asked.lock().unwrap()[1].contains(";(way(id:404);)->.listed;"));
    assert_eq!(store.absent["m"], (1000 + WEEK, lacked));
}

#[test]
fn an_element_the_map_lacked_for_one_model_is_still_asked_for_another() {
    // A record far from the buildings it lists asks in the wrong square and gets nothing.
    let astray = lister("astray", (LAT, LON), &[("way", 48_859_890)]);
    let church = lister("church", MOSCOW, &[("way", 48_859_890)]);
    let asked = Mutex::new(Vec::new());
    let answers = [r#"{"elements": []}"#, SAVED_ELEMENTS];
    let mut store = Elements::default();
    let first = ask_for(&mut store, &[&astray], &saved(&answers, &asked), 1000);
    assert_eq!((first, store.absent.len()), ((1, None), 1));
    assert!(asked.lock().unwrap()[0].contains("[bbox:51.78,6.58,51.92,6.72];(way(id:48859890);)"));
    // That absence is the stray record's alone: the model at the right place asks and is answered.
    let second = ask_for(
        &mut store,
        &[&astray, &church],
        &saved(&answers, &asked),
        2000,
    );
    assert_eq!(second, (1, None));
    assert!(asked.lock().unwrap()[1].contains("[bbox:55.68,37.58,55.82,37.72];"));
    let held = store.held();
    assert!(store.lacking(&held, &church).is_empty() && store.lacking(&held, &astray).is_empty());
    assert_eq!(store.absent.keys().collect::<Vec<_>>(), ["astray"]);
}

#[test]
fn a_bake_asks_overpass_in_batches_a_few_times_and_stops_at_the_first_refusal() {
    // More than one request's worth in one square goes in batches.
    let crowd: Vec<Record> = (1..=BATCH as u64 + 1)
        .map(|i| lister(&format!("m{i:03}"), MOSCOW, &[("way", i)]))
        .collect();
    let crowd: Vec<&Record> = crowd.iter().collect();
    let asked = Mutex::new(Vec::new());
    let answers = [SAVED_ELEMENTS, ""];
    let mut store = Elements::default();
    let read = ask_for(&mut store, &crowd, &saved(&answers, &asked), 1000);
    // A request that fails ends the asking; what came before it is kept.
    assert_eq!(read, (2, Some("HTTP 503".to_string())));
    let queries = asked.into_inner().unwrap();
    assert!(queries[0].contains(",300);)") && queries[1].contains("(way(id:301);)"));
    assert!(!store.elements.is_empty());
    assert!(store.absent.contains_key("m300") && !store.absent.contains_key("m301"));
    // Models in many squares: no more requests in one bake than a server takes kindly.
    let spread: Vec<Record> = (0..MAX_REQUESTS as u64 + 3)
        .map(|i| {
            lister(
                &format!("s{i:02}"),
                (10.0 + i as f64, 20.0),
                &[("way", 1000 + i)],
            )
        })
        .collect();
    let spread: Vec<&Record> = spread.iter().collect();
    let asked = Mutex::new(Vec::new());
    let empty = [r#"{"elements": []}"#; MAX_REQUESTS + 3];
    let mut store = Elements::default();
    let read = ask_for(&mut store, &spread, &saved(&empty, &asked), 1000);
    assert_eq!(
        (read, store.absent.len()),
        ((MAX_REQUESTS, None), MAX_REQUESTS)
    );
    let waiting = spread
        .iter()
        .filter(|r| !store.lacking(&store.held(), r).is_empty());
    assert_eq!(waiting.count(), 3, "left for the next bake");
}

#[test]
fn a_square_whose_request_fails_goes_behind_the_others_and_is_given_up_after_five_bakes() {
    // Sorted first by its place, a record whose request never comes back whole.
    let bad = lister("bad", (10.0, 20.0), &[("relation", 1)]);
    let church = lister("church", MOSCOW, &[("way", 48_859_890)]);
    let both = [&bad, &church];
    let mut store = Elements::default();
    let bake = |store: &mut Elements, answers: &[&str]| {
        let asked = Mutex::new(Vec::new());
        let read = read_elements(store, &both, &saved(answers, &asked), Duration::ZERO, 1000);
        (read, asked.into_inner().unwrap())
    };
    let ((asked, stopped, given_up), queries) = bake(&mut store, &[""]);
    assert_eq!((asked, stopped.is_some(), given_up.len()), (1, true, 0));
    assert!(queries[0].contains("relation(id:1)"), "its turn came first");
    assert!(
        !store.lacking(&store.held(), &church).is_empty(),
        "the other waits"
    );
    // The next bake asks the others first: they are no longer held up.
    let ((asked, _, _), queries) = bake(&mut store, &[SAVED_ELEMENTS, ""]);
    assert_eq!(asked, 2);
    assert!(queries[0].contains("way(id:48859890)") && queries[1].contains("relation(id:1)"));
    assert!(store.lacking(&store.held(), &church).is_empty());
    assert_eq!(store.failed.values().copied().collect::<Vec<_>>(), [2]);
    for _ in 3..=SQUARE_TRIES {
        assert_eq!(bake(&mut store, &[""]).0 .0, 1);
    }
    // After five bakes its models are given up, and nothing more is asked for them.
    let ((asked, stopped, given_up), _) = bake(&mut store, &[""]);
    assert_eq!(
        (asked, stopped, given_up),
        (0, None, vec!["bad".to_string()])
    );
    assert!(
        store.failed.is_empty(),
        "a later model of that square starts anew"
    );
}

#[test]
fn a_model_given_up_is_refused_and_a_bake_out_of_time_leaves_the_rest_for_the_next() {
    let tower = tower();
    let mut far = listed("b-unread", 9, &tower, CC0);
    far["lat"] = (LAT + 1.0).into();
    let models = [listed("a-tower", 1, &tower, CC0), far];
    let elements = [square(1, serde_json::json!({"man_made": "tower"}))];
    let tmp = folder(&models, &elements, &[&tower]);
    // Its square has failed in five bakes before this one.
    let store_path = tmp.path().join(ELEMENTS);
    let mut store: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&store_path).unwrap()).unwrap();
    store["failed"] = serde_json::json!({"528,66": SQUARE_TRIES});
    std::fs::write(&store_path, store.to_string()).unwrap();
    let unchanged = |_: &str| {
        Ok(format!(
            r#"{{"asOf": "{AS_OF}", "models": [], "removed": [], "next": null}}"#
        ))
    };
    let none = [""];
    let asked = Mutex::new(Vec::new());
    // Out of time from the start: no child is started, and the list is written all the same.
    let late = Bake {
        online: true,
        list_url: "https://immersivemap.dev/api/models".into(),
        get: Box::new(unchanged),
        overpass: Box::new(saved(&none, &asked)),
        time: Duration::ZERO,
        child: Box::new(|_| Command::new("/no/such/program")),
        ..offline(120)
    };
    let done = bake(tmp.path(), &late).unwrap();
    assert_eq!(
        (counts(&done), done.late, done.waiting),
        ([2, 0, 1, 0, 0, 0], 1, 0)
    );
    assert_eq!(
        asked.lock().unwrap().len(),
        0,
        "nothing more is asked for the model given up"
    );
    let list = Judged::read(&std::fs::read_to_string(tmp.path().join(LIST)).unwrap());
    assert_eq!(list.refused[&key_of(&models[1])], UNREAD);
    assert!(
        list.models.is_empty(),
        "the tower is undecided, not refused"
    );
    // The next bake has its time and judges what was left.
    let done = bake(tmp.path(), &offline(120)).unwrap();
    assert_eq!((counts(&done), done.late), ([2, 1, 1, 1, 0, 0], 0));
}
