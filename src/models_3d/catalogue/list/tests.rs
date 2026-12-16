use super::super::index::tests::{one, way};
use super::*;
use crate::models_3d::published::{Asked, NOTE_VERSION, RETRY_SECS};
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

const DAY: u64 = 24 * 3600;
/// 15 January 2027, 08:00; the lists of the tests are of that day and the day before.
const T0: u64 = 1_800_000_000;
const T1: &str = "2027-01-14T00:00:00.000Z";
const T2: &str = "2027-01-15T00:00:00.000Z";

fn list_of(models: &[String], rest: &str) -> String {
    format!(
        r#"{{"version": 3, "rules": 1, "models": [{}]{rest}}}"#,
        models.join(",")
    )
}

fn measured(extra: &str) -> String {
    one(&format!(r#", "bounds": [0, 0, 0, 1, 1, 1]{extra}"#))
}

/// A list of `n` models as of `as_of`.
fn listing(n: u64, as_of: &str) -> String {
    let models: Vec<String> = (1..=n)
        .map(|i| measured(&way(i)).replace("15/1/2/a", &format!("15/1/2/m{i}")))
        .collect();
    list_of(&models, &format!(r#", "as_of": "{as_of}""#))
}

fn ids(list: &List) -> Vec<&str> {
    list.index.models.iter().map(|e| e.id.as_str()).collect()
}

#[test]
fn the_built_in_list_loads_whole() {
    let seed = Judged::read(SEED);
    assert_eq!(seed.notes, Vec::<String>::new(), "no entry is left out");
    let raw: serde_json::Value = serde_json::from_str(SEED).unwrap();
    assert!(raw["as_of"].as_str().is_some_and(|s| !s.is_empty()));
    assert_eq!(raw["models"].as_array().unwrap().len(), seed.models.len());
    assert!(!seed.models.is_empty());
    for (r, _) in &seed.models {
        assert!(!r.replaced.is_empty() && !r.credit.is_empty(), "{}", r.id);
    }
    assert_eq!(
        seed.refused.len(),
        raw["refused"].as_object().unwrap().len()
    );
    assert_eq!(
        seed.verdicts().count(),
        seed.models.len() + seed.refused.len()
    );
    assert_eq!(seed.rules, u64::from(super::super::rules::RULES));
    let list = newest(None, &seed, 0);
    assert_eq!(list.index.models.len(), seed.models.len());
    assert!(ids(&list).is_sorted());
}

#[test]
fn the_credits_page_names_every_licence_and_credit_of_the_built_in_list() {
    let page = include_str!("../../../gui/js/license.js");
    let start = page.find("ImmersiveMap Building Models").unwrap();
    let entry = &page[start..start + page[start..].find("</div>").unwrap()];
    for (r, _) in &SEED_LIST.models {
        assert!(entry.contains(&r.license_url), "{}", r.license_url);
        assert!(entry.contains(&r.license), "{}", r.license);
        assert!(entry.contains(&r.credit), "{}", r.credit);
    }
}

#[test]
fn a_list_entry_that_does_not_hold_is_left_out_and_the_rest_is_read() {
    let bad = [
        measured(&way(1)).replace(r#", "bytes": 12"#, ""),
        measured(&way(2)).replace("https://immersivemap.dev/api", "https://example.org/api"),
        measured(&way(3)).replace("publicdomain/zero/1.0", "licenses/by-sa/4.0"),
        one(&way(4)),
        r#"{"id": "15/1/2/odd"}"#.to_string(),
        "7".to_string(),
    ];
    let mut bad = bad.to_vec();
    // Measures no model has: an outline a kilometre off, bounds two kilometres long.
    bad.push(measured(&format!(
        r#"{}, "outline": [[[0, 0], [900, 0], [900, 900]]]"#,
        way(5)
    )));
    bad.push(measured(&way(6)).replace("[0, 0, 0, 1, 1, 1]", "[0, 0, 0, 2000, 1, 1]"));
    let mut models = bad.to_vec();
    models.insert(2, measured(&way(20)));
    models.push(measured(&format!(
        r#"{}, "kind": "worship", "later": [1]"#,
        way(21)
    )));
    let list = Judged::read(&list_of(
        &models,
        r#", "refused": {"ab.cd": "R3 height"}, "more": 1"#,
    ));
    assert_eq!(list.models.len(), 2);
    assert_eq!(list.notes.len(), bad.len(), "{:?}", list.notes);
    assert!(list.notes[1].contains("address") && list.notes[2].contains("licence"));
    assert!(list.notes[3].contains("bounds"), "a model without measures");
    assert!(
        list.notes[6].contains("outside the model"),
        "{:?}",
        list.notes
    );
    assert!(list.notes[7].contains("bounds are not"), "{:?}", list.notes);
    let line = list.said("Catalogue list").unwrap();
    assert!(
        line.contains("8 left out") && !line.contains('\n'),
        "{line}"
    );
    assert_eq!(
        list.refused.get("ab.cd").map(String::as_str),
        Some("R3 height")
    );
    assert_eq!(list.verdicts().count(), 3);
    let index = Index::of(list.entries());
    assert_eq!(index.models_for("way", 20), &[0]);
    assert_eq!(index.models_for("way", 21), &[1]);
    assert!(index.models_for("way", 3).is_empty());
}

#[test]
fn a_list_of_another_version_or_no_list_reads_as_empty_and_says_so() {
    let whole = list_of(&[measured(&way(1))], "");
    let v2 = whole.replace(r#""version": 3"#, r#""version": 2"#);
    for raw in [v2.as_str(), "", "<html>", "[]", "null", "{}"] {
        let list = Judged::read(raw);
        assert!(list.models.is_empty() && list.refused.is_empty(), "{raw}");
        let line = list.said("Built-in catalogue list").unwrap_or_default();
        assert!(
            line.starts_with("Built-in catalogue list not used"),
            "{raw}: {line}"
        );
    }
    assert!(Judged::read(&v2).said("L").unwrap().contains("version 2"));
    let list = Judged::read(&whole);
    assert_eq!(
        (list.models.len(), list.rules, list.said("L")),
        (1, 1, None)
    );
}

/// What a request for the list is answered with: the status, a tag, a body.
type Reply = (&'static str, &'static str, String);
type Tags = Arc<Mutex<Vec<Option<String>>>>;

/// A host for the list: `reply` answers each request from the tag it sent, or writes its own
/// answer; the address, and the tags of the requests made.
fn serve_list(
    reply: impl Fn(Option<&str>, &mut TcpStream) -> Option<Reply> + Send + 'static,
) -> (Api, Tags) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port());
    let asked = Tags::default();
    let log = asked.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut s) = stream else { continue };
            let mut buf = [0u8; 4096];
            let n = s.read(&mut buf).unwrap_or(0);
            let req = String::from_utf8_lossy(&buf[..n]).to_string();
            let tag = req.lines().find_map(|l| {
                let (name, value) = l.split_once(": ")?;
                name.eq_ignore_ascii_case("if-none-match")
                    .then(|| value.to_string())
            });
            log.lock().unwrap().push(tag.clone());
            if let Some((status, etag, body)) = reply(tag.as_deref(), &mut s) {
                let head = format!(
                    "HTTP/1.1 {status}\r\nETag: {etag}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = s.write_all(head.as_bytes());
                let _ = s.write_all(body.as_bytes());
            }
        }
    });
    (api_at(&base), asked)
}

fn api_at(base: &str) -> Api {
    Api {
        url: format!("{base}/model_catalogue.json"),
        deadline: Duration::from_millis(1500),
        known: 0,
        kind: &CATALOGUE,
    }
}

fn floor() -> std::sync::MutexGuard<'static, ()> {
    crate::world_editor::FLOOR_TEST_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

fn as_of(text: &Option<String>) -> String {
    let text = text.as_deref();
    text.map_or(String::new(), |t| Judged::read(t).as_of)
}

#[test]
fn the_list_is_asked_for_once_a_day_and_an_unchanged_one_is_not_sent_again() {
    let _floor = floor();
    let day = Arc::new(AtomicUsize::new(1));
    let now = day.clone();
    let (api, asked) = serve_list(move |tag, _| {
        let (etag, body) = match now.load(Ordering::SeqCst) {
            1 => ("\"v1\"", listing(4, T1)),
            _ => ("\"v2\"", listing(5, T2)),
        };
        Some(match tag == Some(etag) {
            true => ("304 Not Modified", etag, String::new()),
            false => ("200 OK", etag, body),
        })
    });
    let tmp = tempfile::tempdir().unwrap();
    let (text, line) = current(tmp.path(), &api, T0, true);
    assert_eq!(as_of(&text), T1);
    assert_eq!(
        line.unwrap(),
        format!("Catalogue list read: 4 models as of {T1}")
    );
    assert_eq!(*asked.lock().unwrap(), [None], "one request, no tag yet");
    // The same day nothing is asked, in this run or another.
    let (text, line) = current(tmp.path(), &api, T0 + DAY - 1, true);
    assert_eq!((as_of(&text).as_str(), line), (T1, None));
    assert_eq!(asked.lock().unwrap().len(), 1);
    // A day later the tag goes along and the list is not sent again.
    let (text, line) = current(tmp.path(), &api, T0 + DAY, true);
    assert_eq!(as_of(&text), T1);
    assert_eq!(
        line.unwrap(),
        format!("Catalogue list unchanged since {T1}")
    );
    assert_eq!(asked.lock().unwrap()[1].as_deref(), Some("\"v1\""));
    // A new list replaces the old.
    day.store(2, Ordering::SeqCst);
    let (text, line) = current(tmp.path(), &api, T0 + 2 * DAY, true);
    assert_eq!(as_of(&text), T2);
    assert!(line.unwrap().contains("5 models as of 2027-01-15"));
    assert_eq!(asked.lock().unwrap().len(), 3);
    // Offline nothing is asked, however old the list.
    let (text, line) = current(tmp.path(), &api, T0 + 9 * DAY, false);
    assert_eq!((as_of(&text).as_str(), line), (T2, None));
    assert_eq!(asked.lock().unwrap().len(), 3);
    // A list lost from the folder is asked for whole, whatever tag was kept.
    std::fs::remove_file(tmp.path().join(FILE)).unwrap();
    let (text, _) = current(tmp.path(), &api, T0 + 9 * DAY, true);
    assert_eq!(as_of(&text), T2);
    assert_eq!(asked.lock().unwrap()[3], None);
}

/// A try against `api` fails with `why`, leaves the list at hand and waits six hours.
fn fails(api: &Api, asked: impl Fn() -> usize, why: &str) {
    let tmp = tempfile::tempdir().unwrap();
    std::fs::write(tmp.path().join(FILE), listing(4, T1)).unwrap();
    let started = Instant::now();
    let (text, line) = current(tmp.path(), api, T0, true);
    assert!(started.elapsed() < api.deadline + Duration::from_millis(700));
    let line = line.unwrap();
    assert!(
        line.starts_with("Catalogue list not refreshed (") && line.contains(why),
        "{line}"
    );
    assert!(line.ends_with("asked again in 6 hours") && !line.contains('\n'));
    assert_eq!(as_of(&text), T1, "the list at hand stays");
    let before = asked();
    let (_, line) = current(tmp.path(), api, T0 + RETRY_SECS - 1, true);
    assert_eq!((line, asked()), (None, before), "not asked again at once");
    let (_, line) = current(tmp.path(), api, T0 + RETRY_SECS, true);
    assert!(line.is_some() && asked() >= before);
    // With no list at hand either, the run has the built-in one.
    if why != "too few models" {
        let bare = tempfile::tempdir().unwrap();
        let (text, line) = current(bare.path(), api, T0, true);
        assert!(text.is_none() && line.is_some());
        assert!(!newest(text, &SEED_LIST, T0).index.models.is_empty());
    }
}

#[test]
fn a_host_that_is_down_or_answers_with_an_error_leaves_the_list_at_hand() {
    let _floor = floor();
    let port = {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        l.local_addr().unwrap().port()
    };
    fails(
        &api_at(&format!("http://127.0.0.1:{port}")),
        || 0,
        "connect",
    );
    for status in [
        "503 Service Unavailable",
        "404 Not Found",
        "429 Too Many Requests",
    ] {
        let (api, asked) = serve_list(move |_, _| Some((status, "\"e\"", String::new())));
        fails(&api, move || asked.lock().unwrap().len(), &status[..3]);
    }
}

#[test]
fn a_host_that_stalls_or_trickles_is_given_up_at_the_deadline() {
    let _floor = floor();
    let (api, asked) = serve_list(|_, _| {
        std::thread::sleep(Duration::from_secs(4));
        None
    });
    fails(&api, move || asked.lock().unwrap().len(), "timeout");
    // A right answer, a byte every 20 ms: no read stalls, and it would take a minute.
    let (api, asked) = serve_list(|_, s| {
        let body = listing(4, T2);
        let head = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n", body.len());
        let _ = s.write_all(head.as_bytes());
        for b in body.bytes() {
            if s.write_all(&[b]).and_then(|_| s.flush()).is_err() {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        None
    });
    fails(&api, move || asked.lock().unwrap().len(), "too slow");
}

#[test]
fn a_body_that_is_no_list_or_a_list_that_collapsed_leaves_the_list_at_hand() {
    let _floor = floor();
    let bodies = [
        "<html>maintenance</html>".to_string(),
        String::new(),
        "{}".to_string(),
        listing(4, T2).replace(r#""version": 3"#, r#""version": 4"#),
        list_of(&[], &format!(r#", "as_of": "{T2}""#)),
        // A list that names no time, or one three days ahead of the clock.
        listing(4, "9"),
        listing(4, "2027-01-18T08:00:01Z"),
    ];
    for body in bodies {
        let (api, asked) = serve_list(move |_, _| Some(("200 OK", "\"e\"", body.clone())));
        fails(&api, move || asked.lock().unwrap().len(), "(it");
    }
    // A catalogue that shrinks is followed down, whatever the list at hand held.
    let (api, _) = serve_list(|_, _| Some(("200 OK", "\"e\"", listing(1, T2))));
    let tmp = tempfile::tempdir().unwrap();
    std::fs::write(tmp.path().join(FILE), listing(4, T1)).unwrap();
    let (text, _) = current(tmp.path(), &api, T0, true);
    assert_eq!(
        (
            as_of(&text).as_str(),
            ids(&newest(text, &SEED_LIST, T0)).len()
        ),
        (T2, 1)
    );
    // Under a quarter of what the built-in list holds it is taken for broken.
    let broken = Api {
        known: 5,
        url: api.url.clone(),
        ..api
    };
    let bare = tempfile::tempdir().unwrap();
    let (text, line) = current(bare.path(), &broken, T0, true);
    assert!(text.is_none() && line.unwrap().contains("too few models"));
    let enough = Api { known: 4, ..broken };
    assert_eq!(as_of(&current(bare.path(), &enough, T0 + DAY, true).0), T2);
    // A list half a day ahead of this machine's clock is one.
    let (api, _) = serve_list(|_, _| Some(("200 OK", "\"e\"", listing(1, T2))));
    let early = tempfile::tempdir().unwrap();
    let (text, _) = current(early.path(), &api, T0 - 20 * 3600, true);
    assert_eq!(as_of(&text), T2);
    // A longer answer than any list is not read to its end.
    let (api, asked) = serve_list(|_, s| {
        let long = MAX_LIST_BYTES + 1;
        let head = format!("HTTP/1.1 200 OK\r\nContent-Length: {long}\r\n\r\n");
        let _ = s.write_all(head.as_bytes());
        let chunk = [b' '; 65_536];
        for _ in 0..=long / chunk.len() as u64 {
            if s.write_all(&chunk).is_err() {
                break;
            }
        }
        None
    });
    fails(&api, move || asked.lock().unwrap().len(), "too long");
}

#[test]
fn several_runs_started_together_ask_once_and_a_folder_that_cannot_be_written_asks_nothing() {
    let _floor = floor();
    let (api, asked) = serve_list(|_, _| {
        std::thread::sleep(Duration::from_millis(150));
        Some(("200 OK", "\"v1\"", listing(3, T1)))
    });
    let tmp = tempfile::tempdir().unwrap();
    let got: Vec<String> = std::thread::scope(|s| {
        let runs: Vec<_> = (0..4)
            .map(|_| s.spawn(|| as_of(&current(tmp.path(), &api, T0, true).0)))
            .collect();
        runs.into_iter().map(|r| r.join().unwrap()).collect()
    });
    assert_eq!(got, [T1; 4], "every run reads the one answer");
    assert_eq!(asked.lock().unwrap().len(), 1);
    // A cache folder that is a file: nothing is asked, as the answer could not be kept.
    let dir = tmp.path().join("file");
    std::fs::write(&dir, b"").unwrap();
    assert_eq!(current(&dir, &api, T0, true), (None, None));
    assert_eq!(asked.lock().unwrap().len(), 1);
}

#[test]
fn a_list_that_cannot_be_kept_is_not_asked_for_again_at_once() {
    let _floor = floor();
    let (api, asked) = serve_list(|_, _| Some(("200 OK", "\"v1\"", listing(3, T1))));
    let tmp = tempfile::tempdir().unwrap();
    // The list's place and the note's are taken by folders: only the lock file can be written.
    for name in [CATALOGUE.file, CATALOGUE.note] {
        std::fs::create_dir_all(tmp.path().join(name).join("in the way")).unwrap();
    }
    let (text, line) = current(tmp.path(), &api, T0, true);
    assert!(text.is_none() && line.unwrap().contains("it could not be kept"));
    assert_eq!(asked.lock().unwrap().len(), 1);
    let (text, line) = current(tmp.path(), &api, T0 + 60, true);
    assert!(
        text.is_none() && line.is_none(),
        "the built-in list, unasked"
    );
    assert_eq!(asked.lock().unwrap().len(), 1);
    let (_, line) = current(tmp.path(), &api, T0 + RETRY_SECS, true);
    assert!(line.is_some() && asked.lock().unwrap().len() == 2);
}

#[test]
fn a_jobs_pieces_read_the_list_their_coordinator_took() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("catalogue_list.json");
    let taken = newest(Some(listing(2, T1)), &SEED_LIST, T0);
    assert_eq!(ids(&taken), ["15/1/2/m1", "15/1/2/m2"]);
    assert!(hold(&taken, &path));
    let read = read_held(&path);
    assert_eq!(ids(&read), ids(&taken));
    assert_eq!(read.index.models_for("way", 2), &[1]);
    // A coordinator on the built-in list hands that on.
    let built_in = newest(None, &SEED_LIST, T0);
    assert!(hold(&built_in, &path));
    assert_eq!(ids(&read_held(&path)), ids(&built_in));
    // A list that cannot be read leaves the piece on the built-in one.
    let missing = read_held(&tmp.path().join("gone.json"));
    assert_eq!(missing.index.models.len(), SEED_LIST.models.len());
}

#[test]
fn a_built_in_list_newer_than_the_one_on_disk_is_used_in_its_place() {
    let seed = Judged::read(&list_of(
        &[measured(&way(1))],
        r#", "as_of": "2026-12-15T09:19:45.749Z""#,
    ));
    assert_eq!(seed.as_of, "2026-12-15T09:19:45.749Z");
    // Read before the release was baked: the release knows more.
    let older = newest(Some(listing(2, "2026-12-14T23:00:00.000Z")), &seed, T0);
    assert_eq!(ids(&older), ["15/1/2/a"]);
    for as_of in ["2026-12-15T09:19:45.749Z", "2026-12-15T11:26:45.606Z"] {
        let disk = newest(Some(listing(2, as_of)), &seed, T0);
        assert_eq!(ids(&disk), ["15/1/2/m1", "15/1/2/m2"], "{as_of}");
    }
    // What is no list is none, whatever it says of its time.
    let broken = r#"{"version": 3, "as_of": "2026-12-16T00:00:00.000Z", "models": 7}"#;
    let on_disk = |text: String| newest(Some(text), &seed, T0);
    assert_eq!(ids(&on_disk(broken.to_string())), ["15/1/2/a"]);
    // Nor is a list whose time is none, or lies ahead of the clock: it would outlast every later one.
    for as_of in [
        "9",
        "2026-12-15T09:19:45.749",
        "2026-13-01T00:00:00Z",
        "2027-01-17T00:00:00Z",
    ] {
        assert_eq!(ids(&on_disk(listing(2, as_of))), ["15/1/2/a"], "{as_of}");
    }
    let time = |as_of: &str| Judged::read(&listing(1, as_of)).time();
    assert_eq!(time("1970-01-01T00:00:00Z"), Some(0));
    assert_eq!(time("2027-01-15T08:00:00.000Z"), Some(T0));
    assert_eq!(time("2024-02-29T23:59:59.5Z"), Some(1_709_251_199));
    // What the bake writes is in that form: as it came, or brought to UTC from a time with an offset.
    let read = |as_of: &str| in_the_form_read(as_of);
    assert_eq!(
        read("2026-12-15T09:19:45.749Z").as_deref(),
        Some("2026-12-15T09:19:45.749Z")
    );
    assert_eq!(
        read("2026-12-15T12:19:45+03:00").as_deref(),
        Some("2026-12-15T09:19:45Z")
    );
    assert_eq!(
        read("2027-01-01T01:00:00.5+03:00").as_deref(),
        Some("2026-12-31T22:00:00Z")
    );
    assert_eq!(
        read("2024-02-28T20:00:00-05:30").as_deref(),
        Some("2024-02-29T01:30:00Z")
    );
    for odd in [
        "",
        "T1",
        "2026-12-15",
        "2026-12-15T12:19:45+0300",
        "2026-12-15 12:19:45+03:00",
        "ю26-12-15T12:19:45+03:00",
    ] {
        assert_eq!(read(odd), None, "{odd}");
    }
    assert!(read("2026-12-15T12:19:45+03:00").is_some_and(|t| time(&t).is_some()));
}

#[test]
fn a_list_is_due_a_day_after_it_was_read_and_six_hours_after_a_failure() {
    let asked = |tried_at, failed| Asked {
        version: NOTE_VERSION,
        tried_at,
        failed,
        ..Asked::default()
    };
    assert!(Asked::default().due(T0), "never asked");
    assert!(!asked(T0, false).due(T0 + DAY - 1));
    assert!(asked(T0, false).due(T0 + DAY));
    assert!(!asked(T0, true).due(T0 + RETRY_SECS - 1));
    assert!(asked(T0, true).due(T0 + RETRY_SECS));
    assert!(asked(T0 + 5, false).due(T0), "the clock went back");
}

#[test]
fn the_list_is_asked_for_at_the_projects_published_address() {
    let api = the_api();
    let url = reqwest::Url::parse(&api.url).unwrap();
    assert_eq!(
        (url.scheme(), url.host_str(), url.path()),
        (
            "https",
            Some("raw.githubusercontent.com"),
            "/louis-e/arnis/model-catalogue-data/model_catalogue.json"
        )
    );
    assert_eq!(api.deadline, Duration::from_secs(5));
    assert_eq!(api.known, SEED_LIST.models.len());
}
