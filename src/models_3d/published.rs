//! What reading published lists shares: their times, their locks and how their text is printed.

use std::path::Path;
use std::time::{Duration, Instant, SystemTime};

/// How far ahead of this machine's clock a list's time may lie.
const AHEAD_SECS: u64 = 24 * 3600;
/// The whole of a refresh, the wait for another process that is asking included.
pub(super) const DEADLINE: Duration = Duration::from_secs(5);

/// Why a list of the time `as_of` is not taken at `now`, if it is not: no time, or one yet to come.
pub(super) fn untimely(as_of: &str, now: u64) -> Option<&'static str> {
    match time_of(as_of) {
        None => Some("its time is no time"),
        Some(t) if t > now.saturating_add(AHEAD_SECS) => Some("its time is yet to come"),
        Some(_) => None,
    }
}

/// Seconds since 1970 of a list's time, when it is one in the form a run reads ("2026-12-15T09:19:45.749Z").
pub(super) fn time_of(as_of: &str) -> Option<u64> {
    let t = as_of.strip_suffix('Z')?.as_bytes();
    let digits = |from: usize, to: usize| -> Option<u64> {
        let part = std::str::from_utf8(t.get(from..to)?).ok()?;
        let whole = part.bytes().all(|b| b.is_ascii_digit());
        whole.then(|| part.parse().ok())?
    };
    let marks = [(4, b'-'), (7, b'-'), (10, b'T'), (13, b':'), (16, b':')];
    let fraction = t.get(19..).is_some_and(|f| {
        f.is_empty() || (f[0] == b'.' && f.len() > 1 && f[1..].iter().all(u8::is_ascii_digit))
    });
    if !fraction || !marks.iter().all(|&(at, mark)| t.get(at) == Some(&mark)) {
        return None;
    }
    let (y, m, d) = (digits(0, 4)?, digits(5, 7)?, digits(8, 10)?);
    let (h, min, s) = (digits(11, 13)?, digits(14, 16)?, digits(17, 19)?);
    let date = y >= 1970 && (1..=12).contains(&m) && (1..=31).contains(&d);
    if !date || h > 23 || min > 59 || s > 60 {
        return None;
    }
    // Days since 1970 of a date, by the months counted from March.
    let (y, m) = if m <= 2 { (y - 1, m + 9) } else { (y, m - 3) };
    let days = 365 * y + y / 4 - y / 100 + y / 400 + (153 * m + 2) / 5 + d - 1 - 719_468;
    Some(days * 86_400 + h * 3600 + min * 60 + s)
}

/// Why a lock file was not taken.
pub(super) enum LockFault {
    /// It cannot be opened: the folder cannot be written.
    NoFile,
    /// Another process held it past the deadline.
    Busy,
}

/// The lock file at `path`, taken before `until`; on a disk without locks, held without one.
pub(super) fn locked(path: &Path, until: Instant) -> Result<std::fs::File, LockFault> {
    use fs2::FileExt;
    let lock = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(path)
        .map_err(|_| LockFault::NoFile)?;
    loop {
        match lock.try_lock_exclusive() {
            Ok(()) => return Ok(lock),
            Err(e) if !contended(&e) => return Ok(lock),
            Err(_) if Instant::now() >= until => return Err(LockFault::Busy),
            Err(_) => std::thread::sleep(Duration::from_millis(50)),
        }
    }
}

/// Whether a lock error is another holder's, the only one worth waiting for; on any other, go on without.
pub(super) fn contended(e: &std::io::Error) -> bool {
    e.raw_os_error() == fs2::lock_contended_error().raw_os_error()
}

pub(super) fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// Text from a list as a run prints it: on one line, without control characters or marks
/// that turn the text round, cut short.
pub(super) fn shown(text: &str) -> String {
    shown_to(text, 120)
}

/// A credit as a run prints it: clean as `shown`, and whole unless it is no credit's length.
pub(super) fn shown_credit(text: &str) -> String {
    shown_to(text, 300)
}

fn shown_to(text: &str, most: usize) -> String {
    let turns = |c: &char| matches!(c, '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}');
    let spaced = text.chars().map(|c| if c == '\n' { ' ' } else { c });
    let mut clean = spaced.filter(|c| !c.is_control() && !turns(c));
    let mut out: String = clean.by_ref().take(most).collect();
    if clean.next().is_some() {
        out.push('…');
    }
    out
}

/// The `ProcessedElement::kind` spelling of a listed kind.
pub(super) fn static_kind(kind: &str) -> Option<&'static str> {
    match kind {
        "node" => Some("node"),
        "way" => Some("way"),
        "relation" => Some("relation"),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_lock_is_waited_for_only_while_another_holds_it() {
        use fs2::FileExt;
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("asking.lock");
        let other = std::fs::File::create(&path).unwrap();
        other.lock_exclusive().unwrap();
        let started = Instant::now();
        let soon = started + Duration::from_millis(150);
        assert!(matches!(locked(&path, soon), Err(LockFault::Busy)));
        assert!(started.elapsed() >= Duration::from_millis(150));
        drop(other);
        assert!(locked(&path, soon).is_ok());
        let nowhere = tmp.path().join("gone").join("asking.lock");
        assert!(matches!(locked(&nowhere, soon), Err(LockFault::NoFile)));
        // A disk without locks answers otherwise: that is gone on without a lock.
        assert!(contended(&fs2::lock_contended_error()));
        let unsupported = std::io::Error::from(std::io::ErrorKind::Unsupported);
        assert!(!contended(&unsupported));
        assert!(!contended(&std::io::Error::from_raw_os_error(45)));
    }

    #[test]
    fn a_lists_time_is_read_in_one_form_and_one_yet_to_come_is_not_taken() {
        // 15 January 2027, 08:00.
        const T0: u64 = 1_800_000_000;
        assert_eq!(time_of("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(time_of("2027-01-15T08:00:00.000Z"), Some(T0));
        assert_eq!(time_of("2024-02-29T23:59:59.5Z"), Some(1_709_251_199));
        for odd in ["9", "2026-12-15T09:19:45.749", "2026-13-01T00:00:00Z"] {
            assert_eq!(time_of(odd), None, "{odd}");
            assert_eq!(untimely(odd, T0), Some("its time is no time"), "{odd}");
        }
        assert_eq!(untimely("2027-01-16T08:00:00Z", T0), None);
        assert!(untimely("2027-01-16T08:00:01Z", T0).is_some());
    }

    #[test]
    fn text_from_a_list_is_printed_on_one_line_and_cut_short() {
        assert_eq!(shown("Храм\n\u{1b}[2J Климента\r"), "Храм [2J Климента");
        // Marks that turn the text round would let a name rewrite the line it is printed on.
        assert_eq!(
            shown("a\u{202e}b\u{2066}c\u{200f}d\u{2069}e\u{202c}"),
            "abcde"
        );
        let long = shown(&"x".repeat(500));
        assert_eq!(long.chars().count(), 121);
        // A credit is not cut at a title's length.
        let credit = format!("{}\n{}", "x".repeat(150), "y".repeat(100));
        assert_eq!(shown_credit(&credit), credit.replace('\n', " "));
        assert_eq!(shown_credit(&"x".repeat(500)).chars().count(), 301);
    }
}
