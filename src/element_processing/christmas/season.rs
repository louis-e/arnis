//! When the Christmas decorations go up: the `--christmas` switch and its season.

/// Whether a run puts up Christmas markets, trees and lights.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, clap::ValueEnum)]
pub enum ChristmasMode {
    /// On from 20 November to 6 January, by the date of the run
    #[default]
    Auto,
    On,
    Off,
}

/// First day of the season (month, day), about when German markets open.
pub const SEASON_START: (u32, u32) = (11, 20);
/// Last day of the season: Epiphany, when trees and arches come down.
pub const SEASON_END: (u32, u32) = (1, 6);

/// Whether a (month, day) falls in the season.
pub fn in_season(date: (u32, u32)) -> bool {
    date >= SEASON_START || date <= SEASON_END
}

impl ChristmasMode {
    pub fn from_str_lossy(s: &str) -> Self {
        match s {
            "on" => ChristmasMode::On,
            "off" => ChristmasMode::Off,
            _ => ChristmasMode::Auto,
        }
    }

    /// Auto settled by `date`; on and off stay as they are.
    pub fn resolved(self, date: (u32, u32)) -> Self {
        match self {
            ChristmasMode::Auto if in_season(date) => ChristmasMode::On,
            ChristmasMode::Auto => ChristmasMode::Off,
            mode => mode,
        }
    }

    /// Only a settled on decorates, so an Args no entry point resolved stays plain.
    pub fn is_on(self) -> bool {
        self == ChristmasMode::On
    }

    pub fn name(self) -> &'static str {
        match self {
            ChristmasMode::Auto => "auto",
            ChristmasMode::On => "on",
            ChristmasMode::Off => "off",
        }
    }
}

/// Today as (month, day) in UTC, by the clock, never a build date such as SOURCE_DATE_EPOCH.
pub fn today() -> (u32, u32) {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64);
    month_day(secs)
}

/// The (month, day) of a Unix time, in UTC.
fn month_day(secs: i64) -> (u32, u32) {
    // Howard Hinnant's civil_from_days.
    let z = secs.div_euclid(86_400) + 719_468;
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (month, day)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_season_follows_the_clock_not_a_build_date() {
        const CHILD: &str = "ARNIS_SEASON_TEST_CHILD";
        let clock = || {
            month_day(
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_secs() as i64,
            )
        };
        if std::env::var_os(CHILD).is_some() {
            assert_eq!(today(), clock());
            return;
        }
        // Set only in a child, so no other test sees the variable change.
        let name = "element_processing::christmas::season::tests::the_season_follows_the_clock_not_a_build_date";
        let out = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", name, "--test-threads=1"])
            .env(CHILD, "1")
            .env("SOURCE_DATE_EPOCH", "315532800")
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stdout)
        );
        assert!(String::from_utf8_lossy(&out.stdout).contains("1 passed"));
    }

    #[test]
    fn the_season_runs_from_late_november_to_epiphany() {
        for on in [
            (11, 20),
            (11, 30),
            (12, 1),
            (12, 24),
            (12, 31),
            (1, 1),
            (1, 6),
        ] {
            assert!(in_season(on), "{on:?}");
        }
        for off in [(11, 19), (1, 7), (2, 14), (7, 1), (10, 31)] {
            assert!(!in_season(off), "{off:?}");
        }
    }

    #[test]
    fn auto_settles_by_the_date_and_the_rest_stay() {
        assert_eq!(ChristmasMode::Auto.resolved((12, 9)), ChristmasMode::On);
        assert_eq!(ChristmasMode::Auto.resolved((3, 9)), ChristmasMode::Off);
        assert_eq!(ChristmasMode::On.resolved((3, 9)), ChristmasMode::On);
        assert_eq!(ChristmasMode::Off.resolved((12, 9)), ChristmasMode::Off);
        assert!(!ChristmasMode::Auto.is_on());
    }

    #[test]
    fn unix_times_land_on_their_calendar_day() {
        assert_eq!(month_day(0), (1, 1));
        // 2026-12-09 12:00 UTC.
        assert_eq!(month_day(1_796_817_600), (12, 9));
        // 2024-02-29 23:59:59 UTC.
        assert_eq!(month_day(1_709_251_199), (2, 29));
        assert_eq!(month_day(-1), (12, 31));
    }

    #[test]
    fn names_round_trip() {
        for m in [ChristmasMode::Auto, ChristmasMode::On, ChristmasMode::Off] {
            assert_eq!(ChristmasMode::from_str_lossy(m.name()), m);
        }
    }
}
