use super::*;

const SUM: &str = "00000000000000000000000000000000000000000000000000000000000000aa";
/// 15 January 2027, 08:00; the squares of the tests are of the day before.
const T0: u64 = 1_800_000_000;
const T1: &str = "2027-01-14T00:00:00.000Z";

/// An entry that holds for the building `way`; `extra` adds fields, and values where it has none.
fn entry(id: &str, way: u64, extra: &str) -> String {
    let values = match extra.contains(r#""values""#) || extra.contains(r#""drawing""#) {
        true => String::new(),
        false => format!(r#", "values": [{{"osm": "way/{way}", "levels": 3}}]"#),
    };
    format!(
        r#"{{"id": "{id}", "name": "House {id}", "level": 1,
        "replaces": [{{"type": "way", "id": {way}}}],
        "anchor": {{"lat": 55.68, "lon": 12.58}}{values}{extra}}}"#
    )
}

/// A drawing that holds, as a field of an entry.
fn drawing(extra: &str) -> String {
    format!(
        r#", "drawing": {{"level": 1, "turn": -71.83, "url": "{HOME}files/{SUM}.schem",
        "sha256": "{SUM}", "bytes": 8217, "size": [60, 36, 93], "origin": [38, 0, 1]{extra}}}"#
    )
}

fn list_of(entries: &[String]) -> String {
    let entries = entries.join(",");
    format!(r#"{{"format": 1, "as_of": "{T1}", "entries": [{entries}]}}"#)
}

fn read(entries: &[String]) -> Entries {
    Entries::read(&list_of(entries), HOME)
}

#[test]
fn the_entries_are_read_from_the_projects_own_host() {
    let url = reqwest::Url::parse(HOME).unwrap();
    assert_eq!(
        (url.scheme(), url.host_str(), url.path()),
        ("https", Some("tiles.arnisproject.com"), "/entries/v1/")
    );
    assert!(published(&format!("{HOME}files/{SUM}.schem")));
    assert!(published(&format!("{HOME}{TERMS}")));
    assert!(agent().starts_with(concat!("Arnis/", env!("CARGO_PKG_VERSION"))));
}

#[test]
fn a_field_this_build_does_not_know_is_ignored() {
    let values = r#", "values": [{"osm": "way/1", "levels": 5}]"#;
    let credits = r#", "credits": [{"text": "Photo: A. Person (CC BY-SA 4.0)", "url": "https://example.org/p"}]"#;
    let plain = read(&[entry("Q1", 1, &format!("{}{values}{credits}", drawing("")))]);
    let extra_values = r#", "values": [{"osm": "way/1", "levels": 5, "cornice": "heavy"}]"#;
    let extra_credits = r#", "credits": [{"text": "Photo: A. Person (CC BY-SA 4.0)", "url": "https://example.org/p", "licence": "x"}]"#;
    let with = entry(
        "Q1",
        1,
        &format!(
            r#"{}{extra_values}{extra_credits}, "interior": {{"rooms": 4}}"#,
            drawing(r#", "lights": [1, 2]"#)
        ),
    );
    let with = list_of(&[with]).replace(r#""format": 1"#, r#""format": 1, "publisher": "x""#);
    let with = Entries::read(&with, HOME);
    assert!(plain.notes.is_empty() && with.notes.is_empty());
    assert_eq!(plain.entries.len(), 1);
    assert_eq!(plain.entries, with.entries);
    let e = &plain.entries[0];
    assert_eq!(
        (e.replaces.as_slice(), e.values.len()),
        (&[("way", 1)][..], 1)
    );
    assert_eq!(e.drawing.as_ref().map(|d| d.origin), Some([38, 0, 1]));
    assert_eq!(plain.entry_for("way", 1), Some(0));
    assert_eq!(plain.entry_for("relation", 1), None);
}

#[test]
fn an_entry_above_this_builds_level_is_left_alone() {
    // Whatever a later level makes of an entry, this build does not read it.
    let later = r#"{"id": "Q2", "level": 2, "replaces": "the whole block", "anchor": 7}"#;
    let list = read(&[later.to_string(), entry("Q1", 1, "")]);
    assert_eq!(list.entries.len(), 1);
    assert!(list.notes.is_empty(), "{:?}", list.notes);
    assert_eq!(list.entries[0].id, "Q1");
    assert_eq!(list.entry_for("way", 2), None);
    // An entry without a level is not one of this level.
    let unlevelled = entry("Q3", 3, "").replace(r#""level": 1,"#, "");
    assert!(read(&[unlevelled]).notes[0].contains("no level"));
}

#[test]
fn a_drawing_above_this_builds_level_falls_back_to_the_values() {
    let values = r#", "values": [{"osm": "way/1", "levels": 5}]"#;
    let later = r#", "drawing": {"level": 2, "parts": ["ipfs://x"], "turn": "any"}"#;
    let list = read(&[entry("Q1", 1, &format!("{values}{later}"))]);
    assert!(list.notes.is_empty(), "{:?}", list.notes);
    let e = &list.entries[0];
    assert_eq!(e.drawing, None);
    assert_eq!(e.values[0].levels, Some(5));
}

#[test]
fn a_value_this_build_does_not_know_is_ignored() {
    let values = r#", "values": [{"osm": "way/1", "levels": 5, "cornice": "heavy",
        "roof": {"shape": "mansard", "dormers": 3}, "balconies": {"count": 4},
        "wall": "brick", "window_surround": "awnings"}]"#;
    let list = read(&[entry("Q1", 1, values)]);
    assert!(list.notes.is_empty(), "{:?}", list.notes);
    let record = &list.entries[0].values[0];
    assert_eq!(record.levels, Some(5));
    let roof = record.roof.as_ref().unwrap();
    assert_eq!(roof.shape.as_deref(), Some("mansard"));
    // A value in a form this build does not read goes; a word it does not know is not written.
    assert_eq!((&record.balconies, &record.wall), (&None, &None));
    assert_eq!(record.window_surround.as_deref(), Some("awnings"));
    assert_eq!(record.entry.as_deref(), Some("Q1"));
    assert_eq!(record.anchor, Some([55.68, 12.58]), "the entry's anchor");
    // Values for a building the entry does not replace are left out, and with them the entry.
    let other = r#", "values": [{"osm": "way/9", "levels": 5}, {"levels": 2}, 7]"#;
    let list = read(&[entry("Q1", 1, other)]);
    assert_eq!((list.entries.len(), list.notes.len()), (0, 1));
    assert!(list.notes[0].contains("neither"), "{:?}", list.notes);
}

#[test]
fn an_entry_that_does_not_hold_is_left_out_and_the_rest_is_read() {
    let long = "a".repeat(65);
    let many: Vec<String> = (1..=65)
        .map(|i| format!(r#"{{"type": "way", "id": {i}}}"#))
        .collect();
    let with = |field: &str, value: &str| {
        let whole = entry("Q9", 9, "");
        let from = whole.find(&format!(r#""{field}""#)).unwrap();
        let rest = &whole[from..];
        let to = match field {
            "replaces" => rest.find(']').unwrap() + 1,
            "anchor" => rest.find('}').unwrap() + 1,
            _ => rest.find(',').unwrap(),
        };
        format!(r#"{}"{field}": {value}{}"#, &whole[..from], &rest[to..])
    };
    for (broken, why) in [
        (with("id", r#""two words""#), "its id"),
        (with("id", &format!(r#""{long}""#)), "its id"),
        (with("id", r#""""#), "its id"),
        (with("id", "7"), "its id"),
        (with("replaces", "[]"), "it replaces no element"),
        (
            with("replaces", &format!("[{}]", many.join(","))),
            "more than",
        ),
        (
            with("replaces", r#"[{"type": "node", "id": 4}]"#),
            "no way or relation",
        ),
        (
            with("replaces", r#"[{"type": "way", "id": 0}]"#),
            "no way or relation",
        ),
        (
            with("replaces", r#"[{"type": "way", "id": -4}]"#),
            "no way or relation",
        ),
        (with("anchor", r#"{"lat": 91, "lon": 2}"#), "no place"),
        (with("anchor", r#"{"lat": "1", "lon": 2}"#), "no number"),
        (with("anchor", "[1, 2]"), "no number"),
        (entry("Q1", 9, ""), "listed twice"),
        (entry("Q9", 1, ""), "an earlier entry"),
        ("7".to_string(), "no level"),
    ] {
        let list = read(&[entry("Q1", 1, ""), broken.clone(), entry("Q2", 2, "")]);
        let ids: Vec<&str> = list.entries.iter().map(|e| e.id.as_str()).collect();
        assert_eq!(ids, ["Q1", "Q2"], "{broken}");
        assert_eq!(list.notes.len(), 1, "{broken}");
        assert!(
            list.notes[0].contains(why),
            "{} for {broken}",
            list.notes[0]
        );
        assert_eq!(list.entry_for("way", 9), None, "{broken}");
    }
    // A name is the id where none is given, and a relation is replaced as a way is.
    let bare = entry("Q4", 4, "")
        .replace(r#""name": "House Q4", "#, "")
        .replace(r#""type": "way""#, r#""type": "relation""#)
        .replace("way/4", "relation/4");
    let list = read(&[bare]);
    assert_eq!(list.entries[0].name, "Q4");
    assert_eq!(list.entry_for("relation", 4), Some(0));
}

// Where the entry is safe without a field, only that field goes, and each cause is noted once.
#[test]
fn a_field_that_does_not_hold_is_left_out_and_the_entry_stays() {
    let good = r#"{"text": "Photo: A. Person (CC BY-SA 4.0)", "url": "https://example.org/p"}"#;
    let records: Vec<String> = (0..65)
        .map(|_| r#"{"osm": "way/9", "levels": 2}"#.to_string())
        .collect();
    let credits = vec![good; 17].join(",");
    for (extra, why, values, kept) in [
        (r#", "name": 7"#.to_string(), "its name", 0, 0),
        (
            r#", "values": {"levels": 2}"#.to_string(),
            "its values",
            0,
            0,
        ),
        (
            format!(r#", "values": [{}]"#, records.join(",")),
            "its values",
            0,
            0,
        ),
        (
            r#", "credits": "Photo: A. Person""#.to_string(),
            "its credits",
            0,
            0,
        ),
        (format!(r#", "credits": [{credits}]"#), "its credits", 0, 0),
        (
            format!(
                r#", "credits": [{good}, {{"text": " "}}, {{"text": "c", "url": "javascript:x"}}, {{"text": 4}}]"#
            ),
            "a credit of it",
            0,
            1,
        ),
        (
            r#", "values": [{"osm": "way/9", "levels": 5}], "drawing": 7"#.to_string(),
            "its drawing",
            1,
            0,
        ),
    ] {
        // A drawing keeps the entry standing where its values go; later fields win.
        let base = match extra.contains(r#""drawing""#) {
            true => String::new(),
            false => drawing(""),
        };
        let list = read(&[entry("Q9", 9, &format!("{base}{extra}"))]);
        let ids: Vec<&str> = list.entries.iter().map(|e| e.id.as_str()).collect();
        assert_eq!(ids, ["Q9"], "{extra}");
        assert_eq!(list.notes.len(), 1, "{extra}: {:?}", list.notes);
        assert!(list.notes[0].contains(why), "{} for {extra}", list.notes[0]);
        let e = &list.entries[0];
        assert_eq!((e.values.len(), e.credits.len()), (values, kept), "{extra}");
        let name = if extra.contains(r#""name""#) {
            "Q9"
        } else {
            "House Q9"
        };
        assert_eq!(e.name, name);
    }
}

// An entry left with neither values nor a drawing would only keep a later one off its building.
#[test]
fn an_entry_with_neither_values_nor_a_drawing_is_left_out() {
    let emptied = entry("Q1", 5, r#", "drawing": {"level": 1}"#);
    let list = read(&[emptied, entry("Q2", 5, "")]);
    let ids: Vec<&str> = list.entries.iter().map(|e| e.id.as_str()).collect();
    assert_eq!(ids, ["Q2"]);
    assert!(list.notes[0].contains("neither"), "{:?}", list.notes);
    assert_eq!(list.entry_for("way", 5), Some(0));
}

// Nothing the list writes is printed as it stands: names and its format are cleaned and cut.
#[test]
fn text_from_the_list_is_cleaned_before_it_is_shown() {
    let loud = format!(
        r#"Hotel\u001b[2J\u001b[31m d\u202eAngleterre\n{}"#,
        "x".repeat(300)
    );
    let list = read(&[entry("Q1", 1, "").replace("House Q1", &loud)]);
    let name = &list.entries[0].name;
    assert!(name.starts_with("Hotel[2J[31m dAngleterre x"), "{name}");
    assert!(!name.chars().any(|c| c.is_control() || c == '\u{202e}'));
    assert!(name.chars().count() <= 121, "{name}");
    let format = list_of(&[]).replace(r#""format": 1"#, r#""format": "\u001b[2J\u0007""#);
    let fault = Entries::read(&format, HOME).fault.unwrap();
    assert!(!fault.chars().any(char::is_control), "{fault:?}");
}

#[test]
fn a_drawing_that_does_not_hold_is_left_out_and_the_values_stand() {
    let other = SUM.replace("aa", "bb");
    let values = r#", "values": [{"osm": "way/1", "levels": 5}]"#;
    for (extra, why) in [
        (r#", "turn": 400"#.to_string(), "no angle"),
        (r#", "turn": "north""#.to_string(), "no number"),
        (r#", "sha256": "abc""#.to_string(), "checksum"),
        (
            format!(r#", "sha256": "{}""#, SUM.to_uppercase()),
            "checksum",
        ),
        (r#", "bytes": 0"#.to_string(), "size"),
        (r#", "bytes": 8388609"#.to_string(), "too large"),
        (r#", "bytes": -1"#.to_string(), "size"),
        (
            format!(r#", "url": "https://example.org/files/{SUM}.schem""#),
            "own address",
        ),
        (
            format!(
                r#", "url": "{}files/{SUM}.schem""#,
                HOME.replace("https", "http")
            ),
            "own address",
        ),
        (
            format!(r#", "url": "{HOME}files/{other}.schem""#),
            "own address",
        ),
        (
            format!(r#", "url": "{HOME}files/{SUM}.schem?x=1""#),
            "own address",
        ),
        (
            format!(r#", "url": "{HOME}files/../{SUM}.schem""#),
            "own address",
        ),
        (r#", "url": 7"#.to_string(), "own address"),
        (r#", "size": [0, 1, 1]"#.to_string(), "not a building's"),
        (r#", "size": [513, 1, 1]"#.to_string(), "not a building's"),
        (
            r#", "size": [60, 2094, 93]"#.to_string(),
            "not a building's",
        ),
        (
            r#", "size": [60, 36, 93], "origin": [38, 9, 1]"#.to_string(),
            "too deep",
        ),
        (r#", "size": [60, 36]"#.to_string(), "three whole numbers"),
        (
            r#", "size": [60.5, 36, 93]"#.to_string(),
            "three whole numbers",
        ),
        (r#", "origin": [60, 0, 0]"#.to_string(), "outside"),
        (r#", "origin": [0, -1, 0]"#.to_string(), "outside"),
        (r#", "level": "one""#.to_string(), "no level"),
    ] {
        let list = read(&[entry("Q1", 1, &format!("{values}{}", drawing(&extra)))]);
        let e = &list.entries[0];
        assert_eq!((e.drawing.as_ref(), e.values.len()), (None, 1), "{extra}");
        assert_eq!(list.notes.len(), 1, "{extra}");
        assert!(list.notes[0].contains(why), "{} for {extra}", list.notes[0]);
    }
    let list = read(&[entry("Q1", 1, &drawing(""))]);
    assert!(list.entries[0].drawing.is_some() && list.notes.is_empty());
    // A side of up to 512 blocks is a building's, and one may say that it stands level.
    let big = r#", "size": [512, 60, 300], "levelled": true"#;
    let levelled = |extra: &str| {
        let list = read(&[entry("Q1", 1, &drawing(extra))]);
        list.entries[0].drawing.as_ref().map(|d| d.levelled)
    };
    assert_eq!((levelled(""), levelled(big)), (Some(false), Some(true)));
    assert_eq!(levelled(r#", "levelled": "yes""#), Some(false));
}

#[test]
fn a_drawing_turns_freely_only_where_its_entry_says_so() {
    let read_with = |extra: &str| {
        let list = read(&[entry("Q1", 1, &drawing(extra))]);
        assert!(list.notes.is_empty(), "{:?}", list.notes);
        list.entries[0].drawing.clone().unwrap()
    };
    let free = read_with(r#", "turns": "any""#);
    assert!(free.turns_freely && free.fits(0.0) && free.fits(-71.83));
    // Absent, or in a word of a later build: as before, near a quarter turn from its own turn.
    for extra in [
        "",
        r#", "turns": "halves""#,
        r#", "turns": true"#,
        r#", "turns": null"#,
    ] {
        let bound = read_with(extra);
        assert!(!bound.turns_freely, "{extra}");
        assert!(bound.fits(18.17) && !bound.fits(0.0), "{extra}");
    }
}

#[test]
fn a_square_of_another_format_of_no_time_or_no_square_reads_as_none() {
    for (raw, why) in [
        (
            list_of(&[]).replace(r#""format": 1"#, r#""format": 2"#),
            "format 2",
        ),
        (
            r#"{"as_of": "x", "entries": []}"#.to_string(),
            "format null",
        ),
        (r#"{"format": 1, "entries": {}}"#.to_string(), "no entries"),
        ("<html>".to_string(), "not a list"),
        (String::new(), "not a list"),
        (list_of(&[]).replace(T1, "yesterday"), "no time"),
        (
            list_of(&[]).replace(T1, "2031-01-01T00:00:00Z"),
            "yet to come",
        ),
    ] {
        let fault = Entries::square(&raw, HOME, T0).err().unwrap();
        assert!(fault.contains(why), "{fault}");
    }
    let empty = Entries::square(&list_of(&[]), HOME, T0).unwrap();
    assert!(empty.entries.is_empty());
    // Read beside the entries and of no matter to this build: the terms the data is under.
    let terms = list_of(&[entry("Q1", 1, "")]).replace(
        r#""entries""#,
        &format!(r#""terms": "{HOME}{TERMS}", "entries""#),
    );
    let square = Entries::square(&terms, HOME, T0).unwrap();
    assert_eq!((square.entries.len(), square.notes.len()), (1, 0));
}

#[test]
fn a_drawing_is_asked_for_only_under_the_lists_own_home() {
    let local = "http://127.0.0.1:8123/data/";
    for (home, url, ok) in [
        (HOME, format!("{HOME}files/a.schem"), true),
        (
            HOME,
            format!("{}files/a.schem", HOME.replace("https", "http")),
            false,
        ),
        (
            HOME,
            "https://tiles.arnisproject.com/v1/files/a.schem".into(),
            false,
        ),
        (
            HOME,
            "https://tiles.arnisproject.com:8443/entries/v1/files/a".into(),
            false,
        ),
        (
            HOME,
            "https://user@tiles.arnisproject.com/entries/v1/files/a".into(),
            false,
        ),
        (HOME, "https://example.org/entries/v1/files/a".into(), false),
        (HOME, format!("{HOME}files/a.schem#x"), false),
        (HOME, "files/a.schem".into(), false),
        (local, format!("{local}files/a.schem"), true),
        (
            local,
            "http://127.0.0.1:8124/data/files/a.schem".into(),
            false,
        ),
        (
            local,
            "http://127.0.0.1:8123/elsewhere/a.schem".into(),
            false,
        ),
        (
            "http://example.org/data/",
            "http://example.org/data/files/a.schem".into(),
            false,
        ),
    ] {
        assert_eq!(under(home, &url), ok, "{url} under {home}");
    }
    // A developer's home is taken over TLS or on this machine, and nowhere else.
    let dev = home_of(Some("http://localhost:9000/try".to_string()));
    assert_eq!(
        (dev.base.as_str(), dev.dev),
        ("http://localhost:9000/try/", true)
    );
    assert!(home_of(Some("https://example.org/try/".to_string())).dev);
    let refused = home_of(Some("http://example.org/try/".to_string()));
    assert_eq!((refused.base.as_str(), refused.dev), (HOME, false));
    assert_eq!(home_of(None).base, HOME);
    // A run on a developer's home says so, a run on the project's own says nothing.
    assert_eq!(
        dev.said().as_deref(),
        Some("Building entries from http://localhost:9000/try/ (ARNIS_BUILDING_ENTRIES_AT)")
    );
    assert_eq!(home_of(None).said(), None);
}

#[test]
fn the_entries_of_several_squares_are_one_list() {
    let west = Entries::square(
        &list_of(&[entry("Q1", 1, ""), entry("Q3", 3, "")]),
        HOME,
        T0,
    )
    .unwrap();
    let later =
        list_of(&[entry("Q2", 2, ""), entry("Q4", 3, "")]).replace(T1, "2027-01-14T06:00:00.000Z");
    let east = Entries::square(&later, HOME, T0).unwrap();
    let list = Entries::merged(vec![west, east]);
    let ids: Vec<&str> = list.entries.iter().map(|e| e.id.as_str()).collect();
    assert_eq!(ids, ["Q1", "Q3", "Q2"]);
    // The first square to list an element keeps it.
    assert_eq!(list.notes.len(), 1, "{:?}", list.notes);
    assert!(list.notes[0].starts_with("Q4: an earlier entry"));
    assert_eq!(
        (list.entry_for("way", 3), list.entry_for("way", 2)),
        (Some(1), Some(2))
    );
    assert_eq!(list.as_of, "2027-01-14T06:00:00.000Z");
    assert_eq!(list.doubled_said(), None);
    // A note made in each square is said once.
    let broken = r#"{"id": "Q6", "level": 1}"#.to_string();
    let one = || {
        let raw = list_of(&[broken.clone(), entry("Q7", 7, "")]);
        Entries::square(&raw, HOME, T0).unwrap()
    };
    let list = Entries::merged(vec![one(), one()]);
    assert_eq!(list.notes.len(), 1);
    assert!(Entries::merged(Vec::new()).entries.is_empty());
}

// Each entry is published in its anchor's square only: an id in two squares is a fault of the data.
#[test]
fn an_id_in_two_squares_is_said_and_read_from_the_first_square() {
    let first = Entries::square(&list_of(&[entry("Q1", 1, "")]), HOME, T0).unwrap();
    let other = list_of(&[entry("Q1", 5, ""), entry("Q2", 2, "")]);
    let second = Entries::square(&other, HOME, T0).unwrap();
    let list = Entries::merged(vec![first, second]);
    let read: Vec<(&str, u64)> = list
        .entries
        .iter()
        .map(|e| (e.id.as_str(), e.replaces[0].1))
        .collect();
    assert_eq!(read, [("Q1", 1), ("Q2", 2)]);
    assert_eq!(list.entry_for("way", 5), None);
    let line = list.doubled_said().unwrap();
    assert!(
        line.contains("1 in more than one square, the first Q1"),
        "{line}"
    );
}

#[test]
fn a_run_reads_no_more_than_max_entries() {
    let one = read(&[entry("Q1", 1, "")]).entries.remove(0);
    let square = |from: u64| Entries {
        entries: (from..from + 60_000)
            .map(|i| Entry {
                id: format!("Q{i}"),
                replaces: vec![("way", i)],
                values: Vec::new(),
                ..one.clone()
            })
            .collect(),
        ..Default::default()
    };
    let list = Entries::merged(vec![square(1), square(100_000)]);
    assert_eq!(list.entries.len(), MAX_ENTRIES);
    assert!(list
        .notes
        .iter()
        .any(|n| n.contains("more entries than a run reads")));
}

/// A relief that holds, as a field of an entry.
fn relief(extra: &str) -> String {
    format!(
        r#", "relief": {{"level": 1, "url": "{HOME}files/{SUM}.relief", "sha256": "{SUM}",
        "bytes": 1094, "front": [[55.68, 12.58], [55.6801, 12.5803]]{extra}}}"#
    )
}

#[test]
fn a_relief_is_read_beside_the_values_and_left_out_alone_where_it_does_not_hold() {
    let list = read(&[entry("Q1", 1, &relief(""))]);
    let r = list.entries[0].relief.as_ref().unwrap();
    assert_eq!((r.variants[0].bytes, r.front.len()), (1094, 2));
    assert_eq!(r.front[1], (55.6801, 12.5803));
    // A relief alone holds its entry: the generator builds the building and lays it.
    let alone = entry("Q2", 2, &format!(r#", "values": "none"{}"#, relief("")));
    assert_eq!(read(&[alone]).entries.len(), 1);
    // Of a higher level it is left alone, and so is a field it does not know.
    let higher = relief("").replace(r#""level": 1"#, r#""level": 2"#);
    let list = read(&[
        entry("Q3", 3, &higher),
        entry("Q4", 4, &relief(r#", "new": 1"#)),
    ]);
    assert!(list.entries[0].relief.is_none() && list.notes.is_empty());
    assert!(list.entries[1].relief.is_some());
    let bad = [
        relief("").replace(".relief\"", ".schem\""),
        relief("").replace("https://", "http://"),
        relief("").replace(r#""bytes": 1094"#, r#""bytes": 1048577"#),
        relief("").replace(r#""level": 1, "#, ""),
        relief("").replace("[[55.68, 12.58], [55.6801, 12.5803]]", "[[55.68, 12.58]]"),
        relief("").replace("[55.6801, 12.5803]", "[55.68, 12.58]"),
        relief("").replace("[55.6801, 12.5803]", "[95.0, 12.58]"),
        relief("").replace("[55.6801, 12.5803]", r#"["55.6801", 12.5803]"#),
    ];
    for (i, field) in bad.iter().enumerate() {
        let list = read(&[entry("Q5", 5, field)]);
        assert_eq!(list.entries.len(), 1, "case {i}");
        assert!(list.entries[0].relief.is_none(), "case {i}");
        assert!(
            list.notes[0].contains("its relief is left out"),
            "case {i}: {:?}",
            list.notes
        );
    }
    let many: Vec<String> = (0..65)
        .map(|i| format!("[55.68, {}]", 12.58 + f64::from(i) * 1e-4))
        .collect();
    let long = relief("").replace(
        "[[55.68, 12.58], [55.6801, 12.5803]]",
        &format!("[{}]", many.join(",")),
    );
    assert!(read(&[entry("Q6", 6, &long)]).entries[0].relief.is_none());
}

#[test]
fn a_relief_may_come_in_several_widths_each_of_its_own_column_count() {
    let one = |columns: &str| {
        format!(
            r#"{{"columns": {columns}, "url": "{HOME}files/{SUM}.relief", "sha256": "{SUM}", "bytes": 900}}"#
        )
    };
    let field = |variants: &[String], span: &str| {
        format!(
            r#", "relief": {{"level": 1, "front": [[55.68, 12.58], [55.6801, 12.5803]]{span},
            "variants": [{}]}}"#,
            variants.join(",")
        )
    };
    let span = r#", "span": [0.4, 29.4]"#;
    let list = read(&[entry(
        "Q1",
        1,
        &field(&[one("29"), one("27"), one("25")], span),
    )]);
    let r = list.entries[0].relief.as_ref().unwrap();
    assert_eq!(r.span, Some((0.4, 29.4)));
    let counts: Vec<Option<usize>> = r.variants.iter().map(|v| v.columns).collect();
    assert_eq!(counts, vec![Some(29), Some(27), Some(25)]);
    // The single file is one width, its column count told or not.
    let list = read(&[entry("Q2", 2, &relief(r#", "columns": 29"#))]);
    assert_eq!(
        list.entries[0].relief.as_ref().unwrap().variants[0].columns,
        Some(29)
    );
    for (i, bad) in [
        field(&[one("29"), one("29")], span),
        field(&[one("29"), one("27")], ""),
        field(&[one("0")], span),
        field(&[one("\"29\"")], span),
        field(&[], span),
        field(&[one("29")], r#", "span": [5, 2]"#),
    ]
    .iter()
    .enumerate()
    {
        let list = read(&[entry("Q3", 3, bad)]);
        assert!(list.entries[0].relief.is_none(), "case {i}");
    }
}

#[test]
fn a_front_far_off_its_anchor_or_the_map_is_left_out() {
    let front = |points: &str| {
        format!(
            r#", "relief": {{"level": 1, "url": "{HOME}files/{SUM}.relief", "sha256": "{SUM}",
            "bytes": 900, "front": [{points}]}}"#
        )
    };
    let near = "[55.68, 12.58], [55.6801, 12.5803]";
    let list = read(&[entry("Q1", 1, &front(near))]);
    assert!(list.entries[0].relief.is_some());
    let many: Vec<String> = (0..33)
        .map(|i| format!("[55.68, {}]", 12.58 + 1e-5 * i as f64))
        .collect();
    for (i, bad) in [
        "[-90, 12.58], [55.6801, 12.5803]".to_string(),
        "[55.68, 12.58], [55.70, 12.58]".to_string(),
        "[55.678, 12.58], [55.682, 12.58], [55.678, 12.5801], [55.682, 12.5801]".to_string(),
        many.join(", "),
    ]
    .iter()
    .enumerate()
    {
        let list = read(&[entry("Q2", 2, &front(bad))]);
        assert!(list.entries[0].relief.is_none(), "case {i}");
    }
}
