use super::*;
use crate::models_3d::catalogue::client::tests::{ok_body, serve_heads};
use std::io::Write;
use std::sync::{Arc, Mutex};

const DAY: u64 = 24 * 3600;
/// 15 January 2027, 08:00; the squares of the tests are of the day before.
const T0: u64 = 1_800_000_000;
const T1: &str = "2027-01-14T00:00:00.000Z";

/// Held by a test that asks a host: it takes request permits and may set the run offline.
fn floor() -> [std::sync::MutexGuard<'static, ()>; 2] {
    let lock = |m: &'static std::sync::Mutex<()>| m.lock().unwrap_or_else(|e| e.into_inner());
    [
        lock(&crate::net::PERMIT_TEST_LOCK),
        lock(&crate::world_editor::FLOOR_TEST_LOCK),
    ]
}

fn area(min_lat: f64, min_lng: f64, max_lat: f64, max_lng: f64) -> LLBBox {
    LLBBox::new(min_lat, min_lng, max_lat, max_lng).unwrap()
}

/// A square holding an entry for each `(id, way)`; `extra` adds fields to each.
fn square_with(entries: &[(&str, u64)], extra: &str) -> String {
    let entries: Vec<String> = entries
        .iter()
        .map(|(id, way)| {
            format!(
                r#"{{"id": "{id}", "name": "House {id}", "level": 1,
                "replaces": [{{"type": "way", "id": {way}}}], "anchor": {{"lat": 55.68, "lon": 12.58}},
                "values": [{{"osm": "way/{way}", "levels": 3}}]{extra}}}"#
            )
        })
        .collect();
    format!(
        r#"{{"format": 1, "as_of": "{T1}", "terms": "{}TERMS.txt", "entries": [{}]}}"#,
        list::HOME,
        entries.join(",")
    )
}

fn square(entries: &[(&str, u64)]) -> String {
    square_with(entries, "")
}

/// A local host of squares that keeps the head of every request it is sent, in lower case.
struct Host {
    home: String,
    heads: Arc<Mutex<Vec<String>>>,
}

impl Host {
    fn new(answer: impl Fn(&str, &str) -> Vec<u8> + Send + 'static) -> Host {
        let heads = Arc::new(Mutex::new(Vec::new()));
        let kept = heads.clone();
        let base = serve_heads(move |path, head, s| {
            let head = head.to_lowercase();
            kept.lock().unwrap().push(head.clone());
            let _ = s.write_all(&answer(path, &head));
        });
        Host {
            home: format!("{base}/"),
            heads,
        }
    }

    fn asked(&self) -> usize {
        self.heads.lock().unwrap().len()
    }

    fn head(&self, i: usize) -> String {
        self.heads.lock().unwrap()[i].clone()
    }
}

fn status(s: &str) -> Vec<u8> {
    format!("HTTP/1.1 {s}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").into_bytes()
}

fn tagged(body: &str, etag: &str) -> Vec<u8> {
    let mut r = format!(
        "HTTP/1.1 200 OK\r\nETag: {etag}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    )
    .into_bytes();
    r.extend(body.as_bytes());
    r
}

/// How a test run at `now` asks `home`, caching in `cache`.
fn at<'a>(home: &'a str, cache: &'a Path, turns: &'a Turns, now: u64) -> Asker<'a> {
    Asker {
        home,
        cache,
        turns,
        gap: Duration::ZERO,
        deadline: Duration::from_millis(1500),
        now,
        online: true,
    }
}

fn ids(taken: &Taken) -> Vec<&str> {
    taken.list.entries.iter().map(|e| e.id.as_str()).collect()
}

#[test]
fn an_area_reads_the_squares_of_the_web_map_at_zoom_8_that_it_touches() {
    assert_eq!(of(&area(55.67, 12.57, 55.69, 12.59)), Some(vec![(136, 80)]));
    // Across the equator and the prime meridian, column by column.
    assert_eq!(
        of(&area(-0.01, -0.01, 0.01, 0.01)),
        Some(vec![(127, 127), (127, 128), (128, 127), (128, 128)])
    );
    // The antimeridian is the last column on one side and the first on the other.
    assert_eq!(of(&area(65.0, 179.9, 65.1, 180.0)), Some(vec![(255, 66)]));
    assert_eq!(of(&area(65.0, -180.0, 65.1, -179.9)), Some(vec![(0, 66)]));
    // Past the map's last latitude the first or last row.
    assert_eq!(of(&area(85.0, 10.0, 89.9, 10.1)), Some(vec![(135, 0)]));
    assert_eq!(of(&area(-89.9, 10.0, -85.0, 10.1)), Some(vec![(135, 255)]));
    // Up to the bound; an area that spans more reads none.
    let lon = |x: u32| crate::overture::pmtiles::tile_x_to_lon(ZOOM, x, 0.5);
    let lat = |y: u32| crate::overture::pmtiles::tile_y_to_lat(ZOOM, y, 0.5);
    let most = of(&area(lat(97), lon(100), lat(90), lon(103))).unwrap();
    assert_eq!((most.len(), most[0], most[31]), (32, (100, 90), (103, 97)));
    assert_eq!(of(&area(lat(98), lon(100), lat(90), lon(103))), None);
    assert_eq!(of(&area(-80.0, -170.0, 80.0, 170.0)), None);
}

#[test]
fn a_square_and_none_there_are_kept_a_day_and_then_asked_for_with_the_tag() {
    let _floor = floor();
    let host = Host::new(|path, head| match path {
        "/squares/8/1/2.json" if head.contains("if-none-match: \"v1\"") => {
            status("304 Not Modified")
        }
        "/squares/8/1/2.json" => tagged(&square(&[("Q1", 1)]), "\"v1\""),
        _ => status("404 Not Found"),
    });
    let (cache, turns) = (tempfile::tempdir().unwrap(), Turns::new());
    let squares = [(1, 2), (1, 3)];
    let taken = take(&at(&host.home, cache.path(), &turns, T0), None, &squares);
    assert_eq!((ids(&taken), taken.asked, host.asked()), (vec!["Q1"], 2, 2));
    assert_eq!(
        taken.said().unwrap(),
        format!("Building entries read: 1 in this area as of {T1}")
    );
    let held = at(&host.home, cache.path(), &turns, T0);
    assert_eq!(held.held((1, 3)), Some(None), "none there, remembered");
    // The same day nothing is asked, in this run or another; offline never.
    let taken = take(
        &at(&host.home, cache.path(), &turns, T0 + DAY - 1),
        None,
        &squares,
    );
    assert_eq!(
        (ids(&taken), taken.said(), host.asked()),
        (vec!["Q1"], None, 2)
    );
    let offline = Asker {
        online: false,
        ..at(&host.home, cache.path(), &turns, T0 + 9 * DAY)
    };
    assert_eq!(ids(&take(&offline, None, &squares)), ["Q1"]);
    assert_eq!(host.asked(), 2);
    // A day later the square is asked for with its tag and stands unchanged; none there is asked anew.
    let taken = take(
        &at(&host.home, cache.path(), &turns, T0 + DAY),
        None,
        &squares,
    );
    assert_eq!((ids(&taken), host.asked()), (vec!["Q1"], 4));
    let heads: Vec<String> = (2..4).map(|i| host.head(i)).collect();
    assert!(heads[0].contains("/squares/8/1/2.json") && heads[0].contains("if-none-match: \"v1\""));
    assert!(heads[1].contains("/squares/8/1/3.json") && !heads[1].contains("if-none-match"));
}

#[test]
fn every_square_is_asked_for_by_arnis_at_the_runs_home() {
    let _floor = floor();
    let host = Host::new(|_, _| ok_body(square(&[("Q1", 1)]).as_bytes()));
    let (cache, turns) = (tempfile::tempdir().unwrap(), Turns::new());
    take(
        &at(&host.home, cache.path(), &turns, T0),
        None,
        &[(5, 6), (5, 7)],
    );
    let agent = format!("user-agent: {}", list::agent()).to_lowercase();
    assert!(
        agent.contains("arnis/") && agent.contains("build/"),
        "{agent}"
    );
    for i in 0..2 {
        let head = host.head(i);
        assert!(head.contains(&agent), "{head}");
        assert!(
            head.starts_with(&format!("get /squares/8/5/{}.json ", 6 + i)),
            "{head}"
        );
    }
    // No test asks the project's own host.
    let cache = tempfile::tempdir().unwrap();
    let taken = take(&at(list::HOME, cache.path(), &turns, T0), None, &[(5, 6)]);
    assert_eq!(taken.failed.as_deref(), Some("not asked for in a test"));
}

#[test]
fn a_file_a_square_names_off_its_home_is_left_out() {
    let _floor = floor();
    let sum = "00000000000000000000000000000000000000000000000000000000000000aa";
    let drawing = |home: &str| {
        format!(
            r#", "drawing": {{"level": 1, "turn": 0, "url": "{home}files/{sum}.schem",
            "sha256": "{sum}", "bytes": 10, "size": [3, 2, 3], "origin": [0, 0, 0]}}"#
        )
    };
    let elsewhere = square_with(&[("Q1", 1)], &drawing(list::HOME));
    let host = Host::new(move |path, _| match path {
        "/squares/8/1/2.json" => ok_body(elsewhere.as_bytes()),
        _ => status("404 Not Found"),
    });
    let at_home = square_with(&[("Q2", 2)], &drawing(&host.home));
    let (cache, turns) = (tempfile::tempdir().unwrap(), Turns::new());
    let taken = take(&at(&host.home, cache.path(), &turns, T0), None, &[(1, 2)]);
    let e = &taken.list.entries[0];
    assert_eq!((e.id.as_str(), e.drawing.as_ref()), ("Q1", None));
    assert!(
        taken.list.notes[0].contains("own address"),
        "{:?}",
        taken.list.notes
    );
    let kept = Entries::square(&at_home, &host.home, T0).unwrap();
    assert!(kept.entries[0].drawing.is_some());
}

#[test]
fn a_host_that_refuses_limits_fails_or_stalls_leaves_what_is_cached() {
    let _floor = floor();
    let cached = square(&[("Q1", 1)]);
    // No status line: a host that accepts and says nothing.
    for (why, line) in [
        ("HTTP 403", Some("403 Forbidden")),
        ("HTTP 429", Some("429 Too Many Requests")),
        ("HTTP 503", Some("503 Service Unavailable")),
        ("HTTP 301", Some("301 Moved Permanently")),
        ("", None),
    ] {
        let host = Host::new(move |_, _| match line {
            Some(line) => status(line),
            None => {
                std::thread::sleep(Duration::from_secs(4));
                Vec::new()
            }
        });
        let (cache, turns) = (tempfile::tempdir().unwrap(), Turns::new());
        let at = at(&host.home, cache.path(), &turns, T0);
        assert!(write_atomic(&at.file((1, 2)), cached.as_bytes()));
        let started = Instant::now();
        let taken = take(&at, None, &[(1, 2), (1, 3)]);
        assert!(started.elapsed() < Duration::from_secs(4), "{why}");
        // One request, then the run goes on with what it holds.
        assert_eq!((ids(&taken), host.asked()), (vec!["Q1"], 1), "{why}");
        let line = taken.said().unwrap();
        assert!(
            line.starts_with("Building entries not refreshed ("),
            "{line}"
        );
        assert!(line.contains(why), "{line}");
        // The square that failed waits hours; the one never asked is asked by the next run.
        let later = at.now + RETRY_SECS - 1;
        let next = take(&Asker { now: later, ..at }, None, &[(1, 2)]);
        assert_eq!((ids(&next), host.asked()), (vec!["Q1"], 1), "{why}");
        // With nothing cached the run has no entries there.
        let bare = tempfile::tempdir().unwrap();
        let taken = take(
            &Asker {
                cache: bare.path(),
                ..at
            },
            None,
            &[(1, 2)],
        );
        assert!(
            taken.list.entries.is_empty() && taken.failed.is_some(),
            "{why}"
        );
    }
    // An answer that is no square is not kept, and the other squares are still asked for.
    let host = Host::new(|path, _| match path {
        "/squares/8/1/2.json" => ok_body(b"<html>maintenance</html>"),
        _ => ok_body(square(&[("Q3", 3)]).as_bytes()),
    });
    let (cache, turns) = (tempfile::tempdir().unwrap(), Turns::new());
    let taken = take(
        &at(&host.home, cache.path(), &turns, T0),
        None,
        &[(1, 2), (1, 3)],
    );
    assert_eq!((ids(&taken), host.asked()), (vec!["Q3"], 2));
    assert!(taken.failed.unwrap().contains("not a list"));
}

#[test]
fn the_pieces_of_a_job_read_each_square_as_the_first_to_read_it() {
    let _floor = floor();
    let asked = Arc::new(Mutex::new(0));
    let count = asked.clone();
    let host = Host::new(move |path, _| match path {
        "/squares/8/1/2.json" => {
            let mut n = count.lock().unwrap();
            *n += 1;
            match *n {
                1 => ok_body(square(&[("Q1", 1)]).as_bytes()),
                _ => ok_body(square(&[("Q2", 2)]).as_bytes()),
            }
        }
        "/squares/8/1/4.json" => status("429 Too Many Requests"),
        _ => status("404 Not Found"),
    });
    let job = tempfile::tempdir().unwrap();
    let (env, held) = list::hold_for_pieces(job.path(), &area(1.0, 1.0, 1.1, 1.1)).unwrap();
    let pins = PathBuf::from(&held);
    assert_eq!(env, list::HELD_ENV);
    // The job's decisions are kept beside the pins.
    assert_eq!(pins.parent(), Some(job.path()));
    let turns = Turns::new();
    let (one, two) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let first = take(
        &at(&host.home, one.path(), &turns, T0),
        Some(&pins),
        &[(1, 2), (1, 3)],
    );
    assert_eq!(ids(&first), ["Q1"]);
    // A later piece, with a cache of its own, reads the pins and asks for nothing.
    let at_two = at(&host.home, two.path(), &turns, T0 + DAY);
    let second = take(&at_two, Some(&pins), &[(1, 2), (1, 3)]);
    assert_eq!((ids(&second), host.asked()), (vec!["Q1"], 2));
    // Outside a job the square is the newer one; a pin once made stands.
    assert_eq!(ids(&take(&at_two, None, &[(1, 2)])), ["Q2"]);
    assert_eq!(
        pin(&pins, (1, 2), Some("{}")),
        Some(Some(square(&[("Q1", 1)])))
    );
    assert_eq!(pin(&pins, (1, 3), Some("{}")), Some(None));
    // A square the first piece to read it could not get is none there for the whole job.
    let third = take(&at_two, Some(&pins), &[(1, 4)]);
    assert!(third.list.entries.is_empty() && third.failed.is_some());
    assert_eq!((pinned(&pins, (1, 4)), host.asked()), (Some(None), 4));
    let later = at(&host.home, one.path(), &turns, T0 + 9 * DAY);
    assert!(take(&later, Some(&pins), &[(1, 4)]).list.entries.is_empty());
    assert_eq!(host.asked(), 4);
    // A pin being written is waited for.
    std::fs::write(pin_path(&pins, (1, 5)), b"{\"form").unwrap();
    let filling = std::thread::spawn({
        let path = pin_path(&pins, (1, 5));
        move || {
            std::thread::sleep(READ_GAP * 3);
            std::fs::write(path, square(&[("Q5", 5)])).unwrap();
        }
    });
    let fifth = take(&at_two, Some(&pins), &[(1, 5)]);
    filling.join().unwrap();
    assert_eq!(ids(&fifth), ["Q5"]);
    // Nothing is left beside the pins.
    let names: Vec<String> = std::fs::read_dir(&pins)
        .unwrap()
        .map(|f| f.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(names.len(), 4, "{names:?}");
}
