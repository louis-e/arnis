use super::super::client::tests::{ok_body, serve_with};
use super::super::index::tests::{one, way, SUM};
use super::*;
use std::io::Write;
use std::sync::atomic::{AtomicUsize, Ordering};

const DAY: u64 = 24 * 3600;
const T0: u64 = 1_800_000_000;

fn seed_of(models: &[String], rest: &str) -> String {
    format!(
        r#"{{"version": 3, "rules": {RULES}, "models": [{}]{rest}}}"#,
        models.join(",")
    )
}

fn measured(extra: &str) -> String {
    one(&format!(r#", "bounds": [0, 0, 0, 1, 1, 1]{extra}"#))
}

#[test]
fn the_built_in_list_loads_whole_with_a_verdict_on_every_file() {
    let seed = Seed::read(SEED);
    assert_eq!(seed.notes, Vec::<String>::new(), "no entry is left out");
    let raw: serde_json::Value = serde_json::from_str(SEED).unwrap();
    assert!(raw["as_of"].as_str().is_some_and(|s| !s.is_empty()));
    assert_eq!(raw["models"].as_array().unwrap().len(), seed.records.len());
    assert!(!seed.records.is_empty());
    for r in &seed.records {
        assert!(!r.replaced.is_empty() && !r.credit.is_empty(), "{}", r.id);
        let verdict = seed.verdicts.get(&r.verdict_key());
        assert!(matches!(verdict, Some(Verdict::Pass(_))), "{}", r.id);
    }
    let refused = seed
        .verdicts
        .values()
        .filter(|v| matches!(v, Verdict::Refused(_)));
    assert_eq!(refused.count(), raw["refused"].as_object().unwrap().len());
    assert!(
        seed.verdicts.len() > seed.records.len(),
        "refused files too"
    );
    assert_eq!(
        List::of(seed.records).records.len(),
        raw["models"].as_array().unwrap().len()
    );
}

#[test]
fn the_credits_page_names_every_licence_and_credit_of_the_built_in_list() {
    let page = include_str!("../../../gui/js/license.js");
    let start = page.find("ImmersiveMap Building Models").unwrap();
    let entry = &page[start..start + page[start..].find("</div>").unwrap()];
    for r in &SEED_LIST.records {
        assert!(entry.contains(&r.license_url), "{}", r.license_url);
        assert!(entry.contains(&r.license), "{}", r.license);
        assert!(entry.contains(&r.credit), "{}", r.credit);
    }
}

#[test]
fn a_seed_entry_that_does_not_hold_is_left_out_and_the_rest_is_read() {
    let bad = [
        measured(&way(1)).replace(r#", "bytes": 12"#, ""),
        measured(&way(2)).replace("https://immersivemap.dev/api", "https://example.org/api"),
        measured(&way(3)).replace("publicdomain/zero/1.0", "licenses/by-sa/4.0"),
        one(&way(4)),
        r#"{"id": "15/1/2/odd"}"#.to_string(),
        "7".to_string(),
    ];
    let mut models = bad.to_vec();
    models.insert(2, measured(&way(20)));
    models.push(measured(&format!(
        r#"{}, "kind": "worship", "later": [1]"#,
        way(21)
    )));
    let seed = Seed::read(&seed_of(
        &models,
        r#", "refused": {"ab.cd": "R3 height"}, "more": 1"#,
    ));
    assert_eq!(seed.records.len(), 2);
    assert_eq!(seed.notes.len(), bad.len(), "{:?}", seed.notes);
    assert!(seed.notes[1].contains("address") && seed.notes[2].contains("licence"));
    assert!(seed.notes[3].contains("bounds"), "a model without measures");
    let line = seed.said().unwrap();
    assert!(
        line.contains("6 left out") && !line.contains('\n'),
        "{line}"
    );
    assert_eq!(seed.verdicts.len(), 3);
    assert_eq!(
        seed.verdicts.get("ab.cd"),
        Some(&Verdict::Refused("R3 height".into()))
    );
    let list = List::of(seed.records);
    assert_eq!(list.models_for("way", 20), &[0]);
    assert_eq!(list.models_for("way", 21), &[1]);
    assert!(list.models_for("way", 3).is_empty());
}

#[test]
fn a_seed_of_another_version_or_no_seed_reads_as_empty_and_says_so() {
    let whole = seed_of(&[measured(&way(1))], "");
    let v2 = whole.replace(r#""version": 3"#, r#""version": 2"#);
    for raw in [v2.as_str(), "", "<html>", "[]", "null", "{}"] {
        let seed = Seed::read(raw);
        assert!(seed.records.is_empty() && seed.verdicts.is_empty(), "{raw}");
        let line = seed.said().unwrap_or_default();
        assert!(
            line.starts_with("Built-in catalogue list not used"),
            "{raw}: {line}"
        );
    }
    assert!(Seed::read(&v2).said().unwrap().contains("version 2"));
    let seed = Seed::read(&whole);
    assert_eq!(
        (seed.records.len(), seed.verdicts.len(), seed.said()),
        (1, 1, None)
    );
    // Verdicts reached under other rules are not read; the models are, to be judged afresh.
    let other = whole.replace(&format!(r#""rules": {RULES}"#), r#""rules": 0"#);
    let seed = Seed::read(&other);
    assert_eq!((seed.records.len(), seed.verdicts.len()), (1, 0));
}

fn api_model(id: &str, sum: char, updated: &str) -> serde_json::Value {
    let sha = SUM.replace("aa", &format!("{sum}{sum}"));
    serde_json::json!({
        "id": id, "name": id, "nameEn": null, "lat": 1.0, "lon": 2.0,
        "osm": [{"type": "way", "id": 7}], "updated": updated, "license": "CC0 1.0",
        "licenseUrl": "https://creativecommons.org/publicdomain/zero/1.0/",
        "credit": "ImmersiveMap contributors", "page": "https://immersivemap.dev/models/1/2/a/",
        "files": {"high": {"url": format!("https://immersivemap.dev/api/models/files/{sha}.glb"),
            "sha256": sha, "bytes": 12}}
    })
}

fn answer(
    as_of: &str,
    models: &[serde_json::Value],
    removed: &[&str],
    next: Option<String>,
) -> Vec<u8> {
    let body = serde_json::json!({"about": "a", "asOf": as_of, "models": models,
        "removed": removed, "next": next});
    ok_body(body.to_string().as_bytes())
}

/// A list server: `reply(path, base)` is the raw answer to each request; the base URL and the
/// paths asked for.
fn serve_list(
    reply: impl Fn(&str, &str) -> Vec<u8> + Send + 'static,
) -> (Api, Arc<Mutex<Vec<String>>>) {
    let asked = Arc::new(Mutex::new(Vec::new()));
    let (log, base_slot) = (asked.clone(), Arc::new(Mutex::new(String::new())));
    let slot = base_slot.clone();
    let base = serve_with(move |path, s| {
        log.lock().unwrap().push(path.to_string());
        let base = slot.lock().unwrap().clone();
        let _ = s.write_all(&reply(path, &base));
    });
    *base_slot.lock().unwrap() = base.clone();
    (api_at(&base), asked)
}

fn api_at(base: &str) -> Api {
    Api {
        url: format!("{base}/api/models"),
        allowed: |u| u.starts_with("http://127.0.0.1:"),
        deadline: Duration::from_millis(1500),
        gap: Duration::ZERO,
        known: 0,
    }
}

fn floor() -> std::sync::MutexGuard<'static, ()> {
    crate::world_editor::FLOOR_TEST_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

/// Two pages of two and one models.
fn two_pages(path: &str, base: &str) -> Vec<u8> {
    let (a, b, c) = (
        api_model("15/1/1/a", 'a', "t1"),
        api_model("15/1/1/b", 'b', "t2"),
        api_model("15/1/1/c", 'c', "t3"),
    );
    match path {
        "/api/models" => answer(
            "T1",
            &[a, b],
            &[],
            Some(format!("{base}/api/models?after=b")),
        ),
        "/api/models?after=b" => answer("T1b", &[c], &[], None),
        _ => b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n".to_vec(),
    }
}

#[test]
fn the_first_request_reads_every_page_and_the_next_day_asks_only_what_changed() {
    let _floor = floor();
    let (api, asked) = serve_list(|path, base| {
        if path == "/api/models?since=T1" {
            let changed = api_model("15/1/1/b", 'd', "t9");
            let new = api_model("15/1/1/e", 'e', "t9");
            let same = api_model("15/1/1/c", 'c', "t3");
            let gone = serde_json::json!({"id": "15/1/1/a"});
            let body = serde_json::json!({"asOf": "T2", "models": [changed, new, same],
                "removed": [gone, "15/9/9/never-had"], "next": null});
            return ok_body(body.to_string().as_bytes());
        }
        two_pages(path, base)
    });
    let tmp = tempfile::tempdir().unwrap();
    let (state, line) = current(tmp.path(), &api, T0, true);
    assert!(state.complete && !state.failed && state.next.is_none());
    assert_eq!((state.as_of.as_str(), state.models.len()), ("T1", 3));
    assert!(line.unwrap().contains("3 models as of T1"));
    assert_eq!(asked.lock().unwrap().len(), 2, "one request a page");
    // Within the day nothing is asked, by this run or any other reading the folder.
    for later in [T0 + 1, T0 + DAY - 1] {
        let (again, line) = current(tmp.path(), &api, later, true);
        assert_eq!((again, line), (state.clone(), None));
    }
    assert_eq!(asked.lock().unwrap().len(), 2);
    let (state, line) = current(tmp.path(), &api, T0 + DAY, true);
    assert_eq!(
        asked.lock().unwrap().last().unwrap(),
        "/api/models?since=T1"
    );
    assert_eq!(asked.lock().unwrap().len(), 3);
    let line = line.unwrap();
    assert!(line.contains("as of T2: 2 changed, 1 removed"), "{line}");
    let ids: Vec<&str> = state.models.keys().map(String::as_str).collect();
    assert_eq!(ids, ["15/1/1/b", "15/1/1/c", "15/1/1/e"]);
    assert!(
        state.models["15/1/1/b"].sha256.ends_with("dd"),
        "the new file"
    );
    assert_eq!((state.as_of.as_str(), state.tried_at), ("T2", T0 + DAY));
    assert_eq!(list_of(state).records.len(), 3);
    // Offline nothing is asked however old the list is.
    let (_, line) = current(tmp.path(), &api, T0 + 9 * DAY, false);
    assert_eq!((line, asked.lock().unwrap().len()), (None, 3));
}

/// A refresh that fails says so in one line, keeps the run on the built-in list, is over within
/// its deadline and is not tried again for six hours.
fn fails(api: &Api, asked: impl Fn() -> usize, why: &str) {
    let tmp = tempfile::tempdir().unwrap();
    let started = Instant::now();
    let (state, line) = current(tmp.path(), api, T0, true);
    let took = started.elapsed();
    assert!(
        took < api.deadline + Duration::from_millis(700),
        "{why}: {took:?}"
    );
    let line = line.unwrap();
    assert!(
        line.contains("not refreshed") && line.contains("built-in list") && !line.contains('\n'),
        "{why}: {line}"
    );
    assert!(line.contains(why), "{why}: {line}");
    assert!(
        !line.contains("127.0.0.1"),
        "no address in the output: {line}"
    );
    assert!(state.failed && !state.complete, "{why}");
    let seed = SEED_LIST.records.len();
    assert_eq!(
        list_of(state).records.len(),
        seed,
        "{why}: the built-in list"
    );
    let before = asked();
    let (_, line) = current(tmp.path(), api, T0 + RETRY_SECS - 1, true);
    assert_eq!((line, asked()), (None, before), "{why}: not asked again");
    let (_, line) = current(tmp.path(), api, T0 + RETRY_SECS, true);
    // Only a try says this line; a host that is down or stalled counts no request.
    assert!(
        line.is_some_and(|l| l.contains("not refreshed")),
        "{why}: asked after six hours"
    );
}

#[test]
fn a_host_that_is_down_or_answers_with_an_error_leaves_the_built_in_list() {
    let _floor = floor();
    let port = {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.local_addr().unwrap().port()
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
        let head = format!("HTTP/1.1 {status}\r\nContent-Length: 0\r\n\r\n");
        let (api, asked) = serve_list(move |_, _| head.clone().into_bytes());
        fails(&api, move || asked.lock().unwrap().len(), &status[..3]);
    }
}

#[test]
fn a_host_that_stalls_or_trickles_is_given_up_at_the_deadline() {
    let _floor = floor();
    let hits = Arc::new(AtomicUsize::new(0));
    let count = hits.clone();
    let base = serve_with(move |_, _| {
        count.fetch_add(1, Ordering::SeqCst);
        std::thread::sleep(Duration::from_secs(4));
    });
    let seen = hits.clone();
    fails(
        &api_at(&base),
        move || seen.load(Ordering::SeqCst),
        "timeout",
    );
    // A right answer, a byte every 20 ms: no read stalls, and it would take a minute.
    let hits = Arc::new(AtomicUsize::new(0));
    let count = hits.clone();
    let base = serve_with(move |path, s| {
        count.fetch_add(1, Ordering::SeqCst);
        let whole = two_pages(path, "http://127.0.0.1:1");
        let head = whole.windows(4).position(|w| w == b"\r\n\r\n").unwrap() + 4;
        let _ = s.write_all(&whole[..head]);
        for &b in &whole[head..] {
            if s.write_all(&[b]).and_then(|_| s.flush()).is_err() {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    });
    fails(
        &api_at(&base),
        move || hits.load(Ordering::SeqCst),
        "too slow",
    );
}

#[test]
fn a_body_that_is_not_a_list_leaves_the_built_in_list() {
    let _floor = floor();
    let bodies: [&[u8]; 6] = [
        b"<html>maintenance</html>",
        b"",
        b"{}",
        br#"{"asOf": "T1"}"#,
        br#"{"asOf": "T1", "models": [], "next": 7}"#,
        &[0xff, 0xfe, 0x00, 0x01],
    ];
    for body in bodies {
        let (api, asked) = serve_list(move |_, _| ok_body(body));
        fails(&api, move || asked.lock().unwrap().len(), "not ");
    }
    // An entry this build cannot read is left out; the list stands.
    let (api, _) = serve_list(|_, _| {
        let odd = serde_json::json!({"id": "15/1/1/odd", "files": 3});
        answer("T1", &[odd, api_model("15/1/1/a", 'a', "t1")], &[], None)
    });
    let tmp = tempfile::tempdir().unwrap();
    let (state, _) = current(tmp.path(), &api, T0, true);
    assert!(state.complete);
    assert_eq!(state.models.len(), 1);
}

#[test]
fn pages_that_never_end_or_lead_elsewhere_are_given_up() {
    let _floor = floor();
    let n = Arc::new(AtomicUsize::new(0));
    let (api, asked) = serve_list(move |_, base| {
        let i = n.fetch_add(1, Ordering::SeqCst);
        let m = api_model(&format!("15/1/1/m{i}"), 'a', "t");
        answer(
            "T1",
            &[m],
            &[],
            Some(format!("{base}/api/models?after={i}")),
        )
    });
    let api = Api {
        deadline: Duration::from_secs(5),
        ..api
    };
    let count = asked.clone();
    fails(
        &api,
        move || count.lock().unwrap().len(),
        "pages do not end",
    );
    assert!(asked.lock().unwrap().len() <= 2 * MAX_PAGES as usize);
    // A page on another host is not asked for.
    let (elsewhere, other_asked) = serve_list(two_pages);
    let other = format!("{}?elsewhere=1", elsewhere.url);
    let (mut api, asked) = serve_list(move |_, _| {
        answer(
            "T1",
            &[api_model("15/1/1/a", 'a', "t")],
            &[],
            Some(other.clone()),
        )
    });
    api.allowed = |u| u.starts_with("http://127.0.0.1:") && !u.contains("elsewhere");
    let tmp = tempfile::tempdir().unwrap();
    let (state, line) = current(tmp.path(), &api, T0, true);
    assert!(state.failed && line.unwrap().contains("not at the catalogue's address"));
    assert_eq!(
        (
            asked.lock().unwrap().len(),
            other_asked.lock().unwrap().len()
        ),
        (1, 0)
    );
    for (url, ok) in [
        ("https://immersivemap.dev/api/models", true),
        ("https://immersivemap.dev/api/models?after=a%7Cb", true),
        ("https://immersivemap.dev/api/models/materials", false),
        ("http://immersivemap.dev/api/models", false),
        ("https://example.org/api/models", false),
    ] {
        assert_eq!(on_the_list(url), ok, "{url}");
    }
}

#[test]
fn a_full_list_broken_off_goes_on_where_it_stopped_and_a_failed_update_keeps_the_list() {
    let _floor = floor();
    let broken = Arc::new(AtomicUsize::new(1));
    let fail = broken.clone();
    let (api, asked) = serve_list(move |path, base| {
        let down = b"HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\n\r\n".to_vec();
        match (path, fail.load(Ordering::SeqCst)) {
            ("/api/models?after=b", 1) => down,
            (p, 2) if p.contains("since") => down,
            (p, _) if p.contains("since") => answer("T3", &[], &["15/1/1/c"], None),
            _ => two_pages(path, base),
        }
    });
    let tmp = tempfile::tempdir().unwrap();
    let (state, line) = current(tmp.path(), &api, T0, true);
    assert!(line.unwrap().contains("built-in list"));
    assert!(!state.complete && state.models.len() == 2 && state.next.is_some());
    assert_eq!(list_of(state).records.len(), SEED_LIST.records.len());
    broken.store(2, Ordering::SeqCst);
    let (state, _) = current(tmp.path(), &api, T0 + RETRY_SECS, true);
    assert_eq!(
        asked.lock().unwrap().len(),
        3,
        "only the page that was missing"
    );
    assert_eq!(asked.lock().unwrap()[2], "/api/models?after=b");
    assert!(state.complete && state.models.len() == 3 && state.as_of == "T1");
    // A failed update keeps the list as it was and says which list the run uses.
    let (kept, line) = current(tmp.path(), &api, T0 + RETRY_SECS + DAY, true);
    let line = line.unwrap();
    assert!(
        line.contains("not refreshed (HTTP 503): using the list of T1"),
        "{line}"
    );
    assert!(kept.complete && kept.failed && kept.models == state.models && kept.as_of == "T1");
    assert_eq!(list_of(kept).records.len(), 3);
    broken.store(0, Ordering::SeqCst);
    let (state, _) = current(tmp.path(), &api, T0 + 2 * RETRY_SECS + DAY, true);
    assert_eq!((state.as_of.as_str(), state.models.len()), ("T3", 2));
}

#[test]
fn several_runs_started_together_ask_once_and_a_cache_that_cannot_be_written_leaves_the_built_in_list(
) {
    let _floor = floor();
    let (api, asked) = serve_list(|path, base| {
        std::thread::sleep(Duration::from_millis(150));
        two_pages(path, base)
    });
    let tmp = tempfile::tempdir().unwrap();
    let got: Vec<usize> = std::thread::scope(|s| {
        let runs: Vec<_> = (0..4)
            .map(|_| s.spawn(|| current(tmp.path(), &api, T0, true).0.models.len()))
            .collect();
        runs.into_iter().map(|r| r.join().unwrap()).collect()
    });
    assert_eq!(got, [3, 3, 3, 3], "every run reads the one answer");
    assert_eq!(asked.lock().unwrap().len(), 2);
    // A cache folder that is a file: nothing is asked, as the answer could not be kept.
    let dir = tmp.path().join("file");
    std::fs::write(&dir, b"").unwrap();
    let (state, line) = current(&dir, &api, T0, true);
    assert_eq!((state, line), (State::default(), None));
    assert_eq!(asked.lock().unwrap().len(), 2);
    // A list file that is not one reads as no list.
    let odd = tempfile::tempdir().unwrap();
    std::fs::write(odd.path().join(FILE), b"<html>").unwrap();
    assert!(State::load(odd.path()) == State::default());
}

#[test]
fn a_jobs_pieces_read_the_list_their_coordinator_took() {
    let records: Vec<Record> = ['a', 'b']
        .iter()
        .filter_map(|&c| Record::from_api(&api_model(&format!("15/1/1/{c}"), c, "t")))
        .collect();
    let list = List::of(records);
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("catalogue_list.json");
    assert!(hold(&list, &path));
    let read = read_held(&path);
    assert_eq!(read.records, list.records);
    assert_eq!(read.models_for("way", 7), &[0, 1]);
    // A list that cannot be read leaves the piece on the built-in one.
    let missing = read_held(&tmp.path().join("gone.json"));
    assert_eq!(missing.records.len(), SEED_LIST.records.len());
}

#[test]
fn a_first_list_too_short_to_be_the_catalogue_is_a_failure_and_is_asked_for_again_in_a_week() {
    let _floor = floor();
    // What the server answers with: an empty list, one cut short, the whole of it.
    let mode = Arc::new(AtomicUsize::new(0));
    let now = mode.clone();
    let (api, asked) = serve_list(move |path, base| match (now.load(Ordering::SeqCst), path) {
        (0, _) => answer("T0", &[], &[], None),
        (1, "/api/models") => answer("T0", &[api_model("15/1/1/a", 'a', "t")], &[], None),
        (2, p) if p.contains("since") => answer("T4", &[], &["15/1/1/a"], None),
        _ => two_pages(path, base),
    });
    let api = Api { known: 4, ..api };
    let tmp = tempfile::tempdir().unwrap();
    for (step, at) in [(0, T0), (1, T0 + FULL_RETRY_SECS)] {
        mode.store(step, Ordering::SeqCst);
        let (state, line) = current(tmp.path(), &api, at, true);
        let line = line.unwrap();
        assert!(
            line.contains("too few models") && line.contains("built-in list"),
            "{line}"
        );
        assert!(line.contains("asked again in 7 days"), "{line}");
        assert!(!state.complete && state.failed && state.models.is_empty());
        assert_eq!(list_of(state).records.len(), SEED_LIST.records.len());
        // Not every six hours, as after a host that failed.
        let before = asked.lock().unwrap().len();
        let (_, line) = current(tmp.path(), &api, at + FULL_RETRY_SECS - 1, true);
        assert_eq!((line, asked.lock().unwrap().len()), (None, before));
    }
    mode.store(2, Ordering::SeqCst);
    let (state, _) = current(tmp.path(), &api, T0 + 2 * FULL_RETRY_SECS, true);
    assert!(state.complete && state.models.len() == 3);
    // A removal the catalogue reports is honoured.
    let day = T0 + 2 * FULL_RETRY_SECS + DAY;
    let (state, _) = current(tmp.path(), &api, day, true);
    assert!(state.models.len() == 2 && asked.lock().unwrap().last().unwrap().contains("since"));
}

const DOWN: &[u8] = b"HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\n\r\n";

#[test]
fn a_whole_list_read_again_that_fails_leaves_the_days_changes_and_goes_on_a_week_later() {
    let _floor = floor();
    // Whether the second page of the whole list can be had.
    let broken = Arc::new(AtomicUsize::new(0));
    let fail = broken.clone();
    let (api, asked) = serve_list(move |path, base| match path {
        "/api/models?after=b" if fail.load(Ordering::SeqCst) == 1 => DOWN.to_vec(),
        p if p.contains("since") => {
            let new = api_model("15/1/1/e", 'e', "t9");
            answer("T2", &[new], &[], None)
        }
        _ => two_pages(path, base),
    });
    let tmp = tempfile::tempdir().unwrap();
    let (state, _) = current(tmp.path(), &api, T0, true);
    assert!(state.complete && state.models.len() == 3);
    let asked_since = |from: usize| asked.lock().unwrap()[from..].to_vec();
    // Thirty days on the whole list is due again, and breaks off at its second page.
    broken.store(1, Ordering::SeqCst);
    let month = T0 + FULL_AGAIN_SECS;
    let (state, line) = current(tmp.path(), &api, month, true);
    assert_eq!(
        asked_since(2),
        ["/api/models?since=T1", "/api/models", "/api/models?after=b"]
    );
    let line = line.unwrap();
    assert!(line.contains("as of T2: 1 changed, 0 removed"), "{line}");
    assert!(
        line.contains("not read whole again (HTTP 503), tried again in 7 days"),
        "{line}"
    );
    assert!(state.complete && !state.failed && state.as_of == "T2");
    assert!(state.models.len() == 4, "the day's changes are in the list");
    let partial = state.again.as_ref().unwrap();
    assert!(partial.pages == 1 && partial.next.is_some() && partial.models.len() == 2);
    // The days after, the changes alone are asked for: one request each.
    for day in 1..7 {
        let (state, line) = current(tmp.path(), &api, month + day * DAY, true);
        assert!(!state.failed && !line.unwrap().contains("whole"));
    }
    assert!(asked_since(5).iter().all(|p| p.contains("since")));
    assert_eq!(asked_since(5).len(), 6);
    // A week after it broke off the whole list goes on at the page that was missing.
    broken.store(0, Ordering::SeqCst);
    let week = month + FULL_RETRY_SECS;
    let (state, line) = current(tmp.path(), &api, week, true);
    assert_eq!(
        asked_since(11),
        ["/api/models?since=T2", "/api/models?after=b"]
    );
    assert!(line.unwrap().contains("3 models as of T1"));
    assert!(state.again.is_none() && state.full_at == week && !state.failed);
    let ids: Vec<&str> = state.models.keys().map(String::as_str).collect();
    assert_eq!(ids, ["15/1/1/a", "15/1/1/b", "15/1/1/c"]);
}

#[test]
fn a_catalogue_that_shrinks_is_followed_down_and_only_a_collapse_in_one_step_is_refused() {
    let _floor = floor();
    // What the whole list holds now: all three, one, none.
    let mode = Arc::new(AtomicUsize::new(0));
    let now = mode.clone();
    let (api, asked) = serve_list(move |path, base| match (now.load(Ordering::SeqCst), path) {
        (1, p) if p.contains("since") => answer("T2", &[], &["15/1/1/a", "15/1/1/b"], None),
        (_, p) if p.contains("since") => answer("T3", &[], &[], None),
        (0, _) => two_pages(path, base),
        (1 | 2, _) => answer("T5", &[api_model("15/1/1/c", 'c', "t3")], &[], None),
        _ => answer("T6", &[], &[], None),
    });
    let api = Api { known: 4, ..api };
    let tmp = tempfile::tempdir().unwrap();
    let (state, _) = current(tmp.path(), &api, T0, true);
    assert!(state.complete && state.models.len() == 3);
    // Two of three removed: under half of what the built-in list knows, and honoured.
    mode.store(1, Ordering::SeqCst);
    let (state, line) = current(tmp.path(), &api, T0 + DAY, true);
    assert!(line.unwrap().contains("0 changed, 2 removed"));
    assert!(state.models.len() == 1 && !state.failed);
    assert_eq!(list_of(state).records.len(), 1, "the list in use");
    // Read whole again, the short list it has become replaces the one it was.
    mode.store(2, Ordering::SeqCst);
    let month = T0 + FULL_AGAIN_SECS;
    let (state, line) = current(tmp.path(), &api, month, true);
    assert!(line.unwrap().contains("1 models as of T5"));
    assert!(state.models.len() == 1 && state.full_at == month && state.full_failed_at == 0);
    // A whole list that comes empty in one step does not: the list stays, and its changes go on.
    mode.store(3, Ordering::SeqCst);
    let later = month + FULL_AGAIN_SECS;
    let (kept, line) = current(tmp.path(), &api, later, true);
    let line = line.unwrap();
    assert!(
        line.contains("not read whole again (it holds too few models)"),
        "{line}"
    );
    assert!(kept.models.len() == 1 && !kept.failed && kept.as_of == "T3");
    assert!(kept.full_failed_at == later && kept.again.is_none());
    let before = asked.lock().unwrap().len();
    let (next, _) = current(tmp.path(), &api, later + DAY, true);
    assert_eq!(asked.lock().unwrap().len(), before + 1, "the changes alone");
    assert!(next.models.len() == 1 && !next.failed);
}

#[test]
fn a_cursor_that_fails_twice_is_dropped_and_an_entry_that_cannot_be_read_takes_its_record_along() {
    let _floor = floor();
    let down = Arc::new(AtomicUsize::new(1));
    let fail = down.clone();
    let (api, asked) = serve_list(move |path, base| {
        if path == "/api/models?after=b" && fail.load(Ordering::SeqCst) == 1 {
            return b"HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\n\r\n".to_vec();
        }
        if path.contains("since") {
            // Model b comes changed in a way this build cannot read.
            let mut odd = api_model("15/1/1/b", 'd', "t9");
            odd["osm"] = serde_json::json!("everything");
            return answer("T2", &[odd], &[], None);
        }
        two_pages(path, base)
    });
    let tmp = tempfile::tempdir().unwrap();
    let (state, _) = current(tmp.path(), &api, T0, true);
    assert!(state.next.is_some() && state.cursor_failures == 1 && state.models.len() == 2);
    let (state, _) = current(tmp.path(), &api, T0 + RETRY_SECS, true);
    assert!(
        state.next.is_none() && state.models.is_empty(),
        "from page one next time"
    );
    down.store(0, Ordering::SeqCst);
    let (state, _) = current(tmp.path(), &api, T0 + 2 * RETRY_SECS, true);
    assert!(state.complete && state.models.len() == 3);
    let paths = asked.lock().unwrap().clone();
    assert_eq!(paths[paths.len() - 2], "/api/models");
    let (state, line) = current(tmp.path(), &api, T0 + 2 * RETRY_SECS + DAY, true);
    let ids: Vec<&str> = state.models.keys().map(String::as_str).collect();
    assert_eq!(ids, ["15/1/1/a", "15/1/1/c"], "{line:?}");
}

#[test]
fn a_list_that_cannot_be_saved_is_not_asked_for_again_at_once() {
    let _floor = floor();
    let (api, asked) = serve_list(two_pages);
    let tmp = tempfile::tempdir().unwrap();
    // The list's place is taken by a folder: the lock file can be written, the list cannot.
    std::fs::create_dir_all(tmp.path().join(FILE).join("in the way")).unwrap();
    let (state, line) = current(tmp.path(), &api, T0, true);
    assert!(state.complete && line.is_some());
    assert_eq!(asked.lock().unwrap().len(), 2);
    let (state, line) = current(tmp.path(), &api, T0 + 60, true);
    assert!(
        !state.complete && line.is_none(),
        "the built-in list, unasked"
    );
    assert_eq!(asked.lock().unwrap().len(), 2);
    let (_, line) = current(tmp.path(), &api, T0 + RETRY_SECS, true);
    assert!(line.is_some() && asked.lock().unwrap().len() == 4);
}

#[test]
fn a_built_in_list_newer_than_the_one_on_disk_is_used_in_its_place() {
    let seed = Seed::read(&seed_of(
        &[measured(&way(1))],
        r#", "as_of": "2026-12-15T09:19:45.749Z""#,
    ));
    assert_eq!(seed.as_of, "2026-12-15T09:19:45.749Z");
    let on_disk = |as_of: &str, complete: bool| State {
        version: STATE_VERSION,
        as_of: as_of.to_string(),
        complete,
        models: ['a', 'b']
            .iter()
            .filter_map(|&c| Record::from_api(&api_model(&format!("15/1/1/{c}"), c, "t")))
            .map(|r| (r.id.clone(), r))
            .collect(),
        ..State::default()
    };
    let ids = |list: List| -> Vec<String> { list.records.into_iter().map(|r| r.id).collect() };
    // Read before the release was baked: the release knows more.
    let older = on_disk("2026-12-14T23:00:00.000Z", true);
    assert!(!older.newer_than(&seed));
    assert_eq!(ids(newest(older, &seed)), ["15/1/2/a"]);
    for as_of in ["2026-12-15T09:19:45.749Z", "2026-12-15T11:26:45.606Z"] {
        assert_eq!(
            ids(newest(on_disk(as_of, true), &seed)),
            ["15/1/1/a", "15/1/1/b"],
            "{as_of}"
        );
    }
    // A list broken off is no list, whatever its time.
    let broken = on_disk("2026-12-16T00:00:00.000Z", false);
    assert_eq!(ids(newest(broken, &seed)), ["15/1/2/a"]);
}

#[test]
fn a_list_is_due_a_day_after_it_was_read_and_six_hours_after_a_failure() {
    let state = |tried_at, failed| State {
        version: STATE_VERSION,
        tried_at,
        failed,
        ..State::default()
    };
    assert!(State::default().due(T0), "never asked");
    assert!(!state(T0, false).due(T0 + DAY - 1));
    assert!(state(T0, false).due(T0 + DAY));
    assert!(!state(T0, true).due(T0 + RETRY_SECS - 1));
    assert!(state(T0, true).due(T0 + RETRY_SECS));
    assert!(state(T0 + 5, false).due(T0), "the clock went back");
    assert_eq!(hours(RETRY_SECS), "6 hours");
    assert_eq!(hours(FULL_RETRY_SECS), "7 days");
    // A first list that came too short is not asked for again at once.
    let short = State {
        full_failed_at: T0,
        ..state(T0, true)
    };
    assert!(!short.due(T0 + FULL_RETRY_SECS - 1) && short.due(T0 + FULL_RETRY_SECS));
}
