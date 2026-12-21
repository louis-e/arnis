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

/// A square of the time `as_of` holding an entry for each `(id, way)`; `extra` adds fields to each.
fn square_of(entries: &[(&str, u64)], extra: &str, as_of: &str) -> String {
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
        r#"{{"format": 1, "as_of": "{as_of}", "terms": "{}TERMS.txt", "entries": [{}]}}"#,
        list::HOME,
        entries.join(",")
    )
}

fn square(entries: &[(&str, u64)]) -> String {
    square_of(entries, "", T1)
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
        step: Duration::from_secs(1),
        now,
        online: true,
    }
}

fn ids(taken: &Taken) -> Vec<&str> {
    taken.list.entries.iter().map(|e| e.id.as_str()).collect()
}

/// An area of a few hundred metres about the middle of a square.
fn inside((x, y): Square) -> LLBBox {
    let lon = crate::overture::pmtiles::tile_x_to_lon(ZOOM, x, 0.5);
    let lat = crate::overture::pmtiles::tile_y_to_lat(ZOOM, y, 0.5);
    area(lat - 0.001, lon - 0.001, lat + 0.001, lon + 0.001)
}

#[test]
fn an_area_reads_the_squares_within_a_kilometre_of_it() {
    assert_eq!(of(&area(55.67, 12.57, 55.69, 12.59)), Ok(vec![(136, 80)]));
    // Across the equator and the prime meridian, column by column.
    assert_eq!(
        of(&area(-0.01, -0.01, 0.01, 0.01)),
        Ok(vec![(127, 127), (127, 128), (128, 127), (128, 128)])
    );
    // A square's edge within a kilometre brings its neighbour, one further off does not.
    let edge = crate::overture::pmtiles::tile_x_to_lon(ZOOM, 137, 0.0);
    let metre = 1.0 / (111_320.0 * 55.7_f64.to_radians().cos());
    let near = area(55.6, edge + 600.0 * metre, 55.61, edge + 900.0 * metre);
    assert_eq!(of(&near), Ok(vec![(136, 80), (137, 80)]));
    let off = area(55.6, edge + 1100.0 * metre, 55.61, edge + 1400.0 * metre);
    assert_eq!(of(&off), Ok(vec![(137, 80)]));
    // The antimeridian is the last column on one side and the first on the other.
    assert_eq!(of(&area(65.0, 179.9, 65.1, 180.0)), Ok(vec![(255, 66)]));
    assert_eq!(of(&area(65.0, -180.0, 65.1, -179.9)), Ok(vec![(0, 66)]));
    // Past the map's last latitude the first or last row.
    assert_eq!(of(&area(85.0, 10.0, 89.9, 10.1)), Ok(vec![(135, 0)]));
    assert_eq!(of(&area(-89.9, 10.0, -85.0, 10.1)), Ok(vec![(135, 255)]));
    // Up to the bound; an area that spans more reads none, and says so.
    let lon = |x: u32| crate::overture::pmtiles::tile_x_to_lon(ZOOM, x, 0.5);
    let lat = |y: u32| crate::overture::pmtiles::tile_y_to_lat(ZOOM, y, 0.5);
    let most = of(&area(lat(97), lon(100), lat(90), lon(103))).unwrap();
    assert_eq!((most.len(), most[0], most[31]), (32, (100, 90), (103, 97)));
    let line = of(&area(lat(98), lon(100), lat(90), lon(103))).unwrap_err();
    assert!(
        line.contains("36 squares") && line.contains("more than 32"),
        "{line}"
    );
    assert!(of(&area(-80.0, -170.0, 80.0, 170.0)).is_err());
}

#[test]
fn a_square_and_none_there_are_kept_two_hours_and_then_asked_for_with_the_tag() {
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
    let taken = take(
        &at(&host.home, cache.path(), &turns, T0),
        Pins::Off,
        &squares,
    );
    assert_eq!((ids(&taken), taken.asked, host.asked()), (vec!["Q1"], 2, 2));
    assert_eq!(
        taken.said(),
        [format!("Building entries read: 1 in this area as of {T1}")]
    );
    let held = at(&host.home, cache.path(), &turns, T0);
    assert_eq!(held.held((1, 3)), Some(None), "none there, remembered");
    // Within two hours nothing is asked, in this run or another; offline never.
    let soon = at(&host.home, cache.path(), &turns, T0 + FRESH_SECS - 1);
    let taken = take(&soon, Pins::Off, &squares);
    assert_eq!(
        (ids(&taken), taken.said().len(), host.asked()),
        (vec!["Q1"], 0, 2)
    );
    let offline = Asker {
        online: false,
        ..at(&host.home, cache.path(), &turns, T0 + 9 * DAY)
    };
    assert_eq!(ids(&take(&offline, Pins::Off, &squares)), ["Q1"]);
    assert_eq!(host.asked(), 2);
    // Two hours later the square is asked for with its tag and stands; none there is asked anew.
    let later = at(&host.home, cache.path(), &turns, T0 + FRESH_SECS);
    let taken = take(&later, Pins::Off, &squares);
    assert_eq!((ids(&taken), host.asked()), (vec!["Q1"], 4));
    let heads: Vec<String> = (2..4).map(|i| host.head(i)).collect();
    assert!(heads[0].contains("/squares/8/1/2.json") && heads[0].contains("if-none-match: \"v1\""));
    assert!(heads[1].contains("/squares/8/1/3.json") && !heads[1].contains("if-none-match"));
    // A clock that went back asks again.
    let back = at(&host.home, cache.path(), &turns, T0 - 3600);
    take(&back, Pins::Off, &[(1, 2)]);
    assert_eq!(host.asked(), 5);
}

#[test]
fn a_square_is_due_two_hours_after_an_answer_and_an_hour_after_a_failure() {
    let note = |failed| Note {
        version: NOTE_VERSION,
        tried_at: T0,
        failed,
        ..Note::default()
    };
    assert!(!note(false).due(T0 + 2 * 3600 - 1));
    assert!(note(false).due(T0 + 2 * 3600));
    assert!(!note(true).due(T0 + 3600 - 1));
    assert!(note(true).due(T0 + 3600));
    // None there is an answer too.
    let none = Note {
        none: true,
        ..note(false)
    };
    assert!(!none.due(T0 + 2 * 3600 - 1) && none.due(T0 + 2 * 3600));
}

#[test]
fn a_square_gone_from_the_host_or_broken_on_disk_is_not_kept() {
    let _floor = floor();
    let asked = Arc::new(Mutex::new(0));
    let count = asked.clone();
    let host = Host::new(move |_, _| {
        let mut n = count.lock().unwrap();
        *n += 1;
        match *n {
            1 | 3 => tagged(&square(&[("Q1", 1)]), "\"v1\""),
            _ => status("404 Not Found"),
        }
    });
    let (cache, turns) = (tempfile::tempdir().unwrap(), Turns::new());
    let first = take(
        &at(&host.home, cache.path(), &turns, T0),
        Pins::Off,
        &[(1, 2)],
    );
    assert_eq!(ids(&first), ["Q1"]);
    // Gone the next day: the cached file goes with it, and none there is remembered.
    let at_two = at(&host.home, cache.path(), &turns, T0 + DAY);
    let gone = take(&at_two, Pins::Off, &[(1, 2)]);
    assert!(gone.list.entries.is_empty() && gone.failed.is_none());
    assert!(!at_two.file((1, 2)).exists());
    assert_eq!(at_two.held((1, 2)), Some(None));
    // A cached file that no longer reads is asked for without its tag.
    let at_three = at(&host.home, cache.path(), &turns, T0 + 2 * DAY);
    assert!(write_atomic(
        &at_three.file((1, 2)),
        b"{\"format\": 1, \"as_"
    ));
    let mut note = at_three.note((1, 2));
    (note.none, note.etag) = (false, "\"v1\"".into());
    at_three.keep((1, 2), &note);
    let again = take(&at_three, Pins::Off, &[(1, 2)]);
    assert_eq!(ids(&again), ["Q1"]);
    assert!(!host.head(2).contains("if-none-match"), "{}", host.head(2));
}

#[test]
fn every_square_is_asked_for_by_arnis_at_the_runs_home() {
    let _floor = floor();
    let host = Host::new(|_, _| ok_body(square(&[("Q1", 1)]).as_bytes()));
    let (cache, turns) = (tempfile::tempdir().unwrap(), Turns::new());
    take(
        &at(&host.home, cache.path(), &turns, T0),
        Pins::Off,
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
}

#[test]
fn a_shortage_on_this_machine_is_no_answer_and_leaves_no_note() {
    let _floor = floor();
    let (cache, turns) = (tempfile::tempdir().unwrap(), Turns::new());
    // No test asks the project's own host: nothing goes out, nothing is noted.
    let at_home = at(list::HOME, cache.path(), &turns, T0);
    let taken = take(&at_home, Pins::Off, &[(5, 6)]);
    assert_eq!(taken.failed.as_deref(), Some("not asked for in a test"));
    assert_eq!((taken.asked, at_home.note((5, 6)).version), (0, 0));
    assert_eq!(
        taken.said(),
        ["Building entries not refreshed (not asked for in a test): none is cached"]
    );
    // A turn that does not come in time.
    let host = Host::new(|_, _| ok_body(square(&[("Q1", 1)]).as_bytes()));
    let far = Instant::now() + Duration::from_secs(60);
    let busy = turns.take(Duration::ZERO, far).unwrap();
    let hurried = Asker {
        deadline: Duration::ZERO,
        ..at(&host.home, cache.path(), &turns, T0)
    };
    let taken = take(&hurried, Pins::Off, &[(5, 6)]);
    drop(busy);
    assert_eq!(taken.failed.as_deref(), Some("out of time"));
    assert_eq!((taken.asked, host.asked()), (0, 0));
    assert!(hurried.note((5, 6)).due(T0 + 1), "asked at the next run");
    let next = take(
        &at(&host.home, cache.path(), &turns, T0 + 1),
        Pins::Off,
        &[(5, 6)],
    );
    assert_eq!((ids(&next), host.asked()), (vec!["Q1"], 1));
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
    let elsewhere = square_of(&[("Q1", 1)], &drawing(list::HOME), T1);
    let host = Host::new(move |path, _| match path {
        "/squares/8/1/2.json" => ok_body(elsewhere.as_bytes()),
        _ => status("404 Not Found"),
    });
    let at_home = square_of(&[("Q2", 2)], &drawing(&host.home), T1);
    let (cache, turns) = (tempfile::tempdir().unwrap(), Turns::new());
    let taken = take(
        &at(&host.home, cache.path(), &turns, T0),
        Pins::Off,
        &[(1, 2)],
    );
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
        let taken = take(&at, Pins::Off, &[(1, 2), (1, 3)]);
        assert!(started.elapsed() < Duration::from_secs(4), "{why}");
        // One request, then the run goes on with what it holds.
        assert_eq!((ids(&taken), host.asked()), (vec!["Q1"], 1), "{why}");
        let said = taken.said();
        assert!(
            said[0].starts_with("Building entries not refreshed (")
                && said[0].contains(why)
                && said[0].ends_with("using what is cached"),
            "{said:?}"
        );
        // The square that failed waits an hour; the one never asked is asked by the next run.
        let later = Asker {
            now: at.now + RETRY_SECS - 1,
            ..at
        };
        let next = take(&later, Pins::Off, &[(1, 2), (1, 3)]);
        assert_eq!(ids(&next), ["Q1"], "{why}");
        assert_eq!(
            (at.note((1, 2)).tried_at, at.note((1, 3)).tried_at),
            (T0, later.now),
            "{why}"
        );
        // With nothing cached the run has no entries there, and says so.
        let bare = tempfile::tempdir().unwrap();
        let taken = take(
            &Asker {
                cache: bare.path(),
                ..at
            },
            Pins::Off,
            &[(1, 2)],
        );
        assert!(taken.list.entries.is_empty(), "{why}");
        assert!(taken.said()[0].ends_with("none is cached"), "{why}");
    }
}

#[test]
fn an_answer_that_is_no_square_too_long_or_older_is_not_kept() {
    let _floor = floor();
    let older = square_of(&[("Q9", 9)], "", "2027-01-13T00:00:00.000Z");
    let host = Host::new(move |path, head| match path {
        "/squares/8/1/2.json" => ok_body(b"<html>maintenance</html>"),
        "/squares/8/1/4.json" => {
            let long = format!("{}{}", square(&[("Q4", 4)]), " ".repeat(8 << 20));
            ok_body(long.as_bytes())
        }
        "/squares/8/1/5.json" if head.contains("if-none-match: \"old\"") => {
            status("304 Not Modified")
        }
        "/squares/8/1/5.json" => tagged(&older, "\"old\""),
        _ => ok_body(square(&[("Q3", 3)]).as_bytes()),
    });
    let (cache, turns) = (tempfile::tempdir().unwrap(), Turns::new());
    let at = at(&host.home, cache.path(), &turns, T0);
    let taken = take(&at, Pins::Off, &[(1, 2), (1, 3), (1, 4)]);
    // Each is refused alone; the other squares are still asked for.
    assert_eq!((ids(&taken), host.asked()), (vec!["Q3"], 3));
    assert!(taken.failed.unwrap().contains("not a list"));
    assert!(!at.file((1, 4)).exists() && at.note((1, 4)).failed);
    // A square older than the one cached is a stale copy: the cached one stays.
    assert!(write_atomic(
        &at.file((1, 5)),
        square(&[("Q5", 5)]).as_bytes()
    ));
    let taken = take(&at, Pins::Off, &[(1, 5)]);
    assert_eq!(ids(&taken), ["Q5"]);
    assert!(taken.said()[0].contains("older than the one cached"));
    // Its tag is kept as refused: next time the host answers 304 and the refusal is not said again.
    assert_eq!(at.note((1, 5)).refused, "\"old\"");
    let later = Asker {
        now: T0 + RETRY_SECS,
        ..at
    };
    let again = take(&later, Pins::Off, &[(1, 5)]);
    assert_eq!((ids(&again), host.asked()), (vec!["Q5"], 5));
    assert_eq!(
        again.said(),
        [format!("Building entries read: 1 in this area as of {T1}")]
    );
    assert!(host.head(4).contains("if-none-match: \"old\""));
}

#[test]
fn a_request_has_its_own_time_once_sent_and_a_trickle_is_the_hosts() {
    let _floor = floor();
    let body = square(&[("Q1", 1)]);
    let base = serve_heads(move |path, _, s| {
        let _ = s.write_all(b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n");
        match path {
            // Slower than the run's time to start asking, well within the request's own.
            "/squares/8/1/2.json" => {
                std::thread::sleep(Duration::from_millis(700));
                let _ = s.write_all(body.as_bytes());
            }
            _ => {
                for b in body.bytes().take(30) {
                    if s.write_all(&[b]).and_then(|_| s.flush()).is_err() {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(100));
                }
            }
        }
    });
    let home = format!("{base}/");
    let (cache, turns) = (tempfile::tempdir().unwrap(), Turns::new());
    let hurried = Asker {
        deadline: Duration::ZERO,
        ..at(&home, cache.path(), &turns, T0)
    };
    let taken = take(&hurried, Pins::Off, &[(1, 2)]);
    assert_eq!((ids(&taken), taken.failed.as_deref()), (vec!["Q1"], None));
    // A body that comes slower than the least rate is the host's failing: noted, asked again in an hour.
    let started = Instant::now();
    let taken = take(&hurried, Pins::Off, &[(1, 3)]);
    assert_eq!(taken.failed.as_deref(), Some("too slow"));
    assert!(hurried.note((1, 3)).failed);
    assert!(started.elapsed() < Duration::from_secs(2));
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
    let (env, held) = list::hold_for_pieces(job.path(), &inside((1, 2))).unwrap();
    let pins = PathBuf::from(&held);
    assert_eq!(env, list::HELD_ENV);
    // The job's decisions are kept beside the pins.
    assert_eq!(pins.parent(), Some(job.path()));
    let turns = Turns::new();
    let (one, two) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let piece = Pins::Piece(&pins);
    let first = take(
        &at(&host.home, one.path(), &turns, T0),
        piece,
        &[(1, 2), (1, 3)],
    );
    assert_eq!(ids(&first), ["Q1"]);
    // A later piece, with a cache of its own, reads the pins and asks for nothing.
    let at_two = at(&host.home, two.path(), &turns, T0 + DAY);
    let second = take(&at_two, piece, &[(1, 2), (1, 3)]);
    assert_eq!((ids(&second), host.asked()), (vec!["Q1"], 2));
    // Outside a job the square is the newer one; a pin once made stands.
    assert_eq!(ids(&take(&at_two, Pins::Off, &[(1, 2)])), ["Q2"]);
    let q1 = Some(square(&[("Q1", 1)]));
    assert_eq!(pin(&pins, (1, 2), Some("{}")), Some((q1, false)));
    assert_eq!(pin(&pins, (1, 3), Some("{}")), Some((None, false)));
    // A square the first piece to read it could not get is none there for the whole job, said once.
    let third = take(&at_two, piece, &[(1, 4)]);
    assert!(third.list.entries.is_empty() && third.failed.is_some());
    assert_eq!((pinned(&pins, (1, 4)), host.asked()), (Some(None), 4));
    assert!(third.said()[1].contains("1 square could not be read"));
    let later = at(&host.home, one.path(), &turns, T0 + 9 * DAY);
    let fourth = take(&later, piece, &[(1, 4)]);
    assert!(fourth.list.entries.is_empty() && fourth.said().is_empty());
    assert_eq!(host.asked(), 4);
    // A pin being written is waited for until its writer says it is whole.
    std::fs::write(pin_path(&pins, (1, 5)), b"{\"form").unwrap();
    let filling = std::thread::spawn({
        let path = pin_path(&pins, (1, 5));
        move || {
            std::thread::sleep(READ_GAP * 3);
            std::fs::write(&path, square(&[("Q5", 5)])).unwrap();
            assert_eq!(make_end(&path, true), Some(true));
        }
    });
    let fifth = take(&at_two, piece, &[(1, 5)]);
    filling.join().unwrap();
    assert_eq!(ids(&fifth), ["Q5"]);
    // A square whose pin a reader gave up on is built without entries, by the piece that had it too.
    assert_eq!(make_end(&pin_path(&pins, (1, 6)), false), Some(false));
    let host_six = Host::new(|_, _| ok_body(square(&[("Q6", 6)]).as_bytes()));
    let three = tempfile::tempdir().unwrap();
    let sixth = take(
        &at(&host_six.home, three.path(), &turns, T0),
        piece,
        &[(1, 6)],
    );
    assert!(sixth.list.entries.is_empty());
    assert!(sixth.said()[1].contains("1 square could not be read, so this job builds it"));
    // Every pin has its end file and nothing else is left beside them.
    let names: Vec<String> = std::fs::read_dir(&pins)
        .unwrap()
        .map(|f| f.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(names.len(), 10, "{names:?}");
    assert!(names
        .iter()
        .all(|n| n.ends_with(".json") || n.ends_with(".end")));
}

// Where the disk has no hard links the first piece writes its pin in place, and its end file decides.
#[test]
fn without_hard_links_the_end_file_decides_for_writer_and_readers_alike() {
    let job = tempfile::tempdir().unwrap();
    let pins = job.path();
    let q1 = square(&[("Q1", 1)]);
    // The writer finishes first: its square stands for every piece.
    assert_eq!(
        pin_by(pins, (1, 2), Some(&q1), false),
        Some((Some(q1.clone()), true))
    );
    assert_eq!(
        std::fs::read(pin_path(pins, (1, 2)).with_extension("end")).unwrap(),
        DONE
    );
    assert_eq!(
        pin_by(pins, (1, 2), Some("{}"), false),
        Some((Some(q1.clone()), false))
    );
    // A reader gives up first, by its own clock: the square is none there, for the writer too.
    let half = pin_path(pins, (1, 3));
    std::fs::write(&half, &q1.as_bytes()[..20]).unwrap();
    let started = Instant::now();
    assert_eq!(pinned_within(pins, (1, 3), READ_GAP * 5), Some(None));
    assert!(started.elapsed() < Duration::from_secs(1));
    assert_eq!(make_end(&half, true), None);
    assert!(!stands(&half, READ_GAP));
    std::fs::write(&half, &q1).unwrap();
    assert_eq!(pinned(pins, (1, 3)), Some(None));
    // An end file made and never written stands as stale once waited for.
    std::fs::write(pin_path(pins, (1, 4)), &q1).unwrap();
    std::fs::write(pin_path(pins, (1, 4)).with_extension("end"), b"").unwrap();
    assert_eq!(pinned_within(pins, (1, 4), READ_GAP * 5), Some(None));
    // A pin larger than a square may be is none there.
    let big = pin_path(pins, (1, 5));
    std::fs::File::create(&big)
        .unwrap()
        .set_len(MAX_SQUARE_BYTES + 1)
        .unwrap();
    assert_eq!(make_end(&big, true), Some(true));
    assert_eq!(pinned(pins, (1, 5)), Some(None));
}

#[test]
fn a_jobs_coordinator_pins_only_the_squares_it_knows() {
    let _floor = floor();
    let host = Host::new(|_, _| status("429 Too Many Requests"));
    let (cache, turns) = (tempfile::tempdir().unwrap(), Turns::new());
    let job = tempfile::tempdir().unwrap();
    let at = at(&host.home, cache.path(), &turns, T0);
    // Known at the start: a cached square with entries, and one remembered as none there.
    assert!(write_atomic(
        &at.file((1, 2)),
        square(&[("Q1", 1)]).as_bytes()
    ));
    let mut none = at.note((1, 3));
    (none.version, none.tried_at, none.none) = (NOTE_VERSION, T0, true);
    at.keep((1, 3), &none);
    for square in [(1, 2), (1, 3), (1, 4)] {
        list::hold(job.path(), &inside(square), Some(&at)).unwrap();
    }
    let pins = job.path().join("building_entries");
    assert_eq!(pinned(&pins, (1, 2)), Some(Some(square(&[("Q1", 1)]))));
    assert_eq!(pinned(&pins, (1, 3)), Some(None));
    // Unknown at the start, it is left to the first piece.
    assert_eq!(pinned(&pins, (1, 4)), None);
    assert_eq!(host.asked(), 2);
}
