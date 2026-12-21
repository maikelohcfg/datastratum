//! The decision and the local activity dates, kept in `usage-statistics.json` in the private
//! state directory. The dates never leave this file: only the ranges derived from them are
//! sent.

use datastratum_core::{UsageActiveDays, UsageActivity, UsageDecision, UsageInstallAge};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use time::Date;

pub(super) const FILE: &str = "usage-statistics.json";
const VERSION: u8 = 1;
/// Days kept for the 30-day count, the first launch date apart.
const ACTIVE_WINDOW: i64 = 30;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Stored {
    version: u8,
    pub decision: UsageDecision,
    /// The first day a build with usage statistics ran here, for the install-age range,
    /// as a Julian day number.
    first_seen: Option<i32>,
    /// Days started with usage statistics on, within the last 30, as Julian day numbers.
    active_days: Vec<i32>,
    /// The ISO week (`year`, `week`) and calendar month (`year`, `month`) already sent.
    sent_week: Option<(i32, u8)>,
    sent_month: Option<(i32, u8)>,
}

impl Default for Stored {
    fn default() -> Self {
        Self {
            version: VERSION,
            decision: UsageDecision::Undecided,
            first_seen: None,
            active_days: Vec::new(),
            sent_week: None,
            sent_month: None,
        }
    }
}

/// What a day brought: the activity events still due for this week and this month.
#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct Due {
    pub week: Option<UsageActivity>,
    pub month: Option<UsageActivity>,
}

impl Stored {
    /// Reads the file. A missing, unreadable or unknown file is undecided, so the
    /// first-launch question returns rather than anything being sent.
    pub fn load(path: &Path) -> Self {
        std::fs::read(path)
            .ok()
            .filter(|bytes| bytes.len() <= 16 * 1024)
            .and_then(|bytes| serde_json::from_slice::<Self>(&bytes).ok())
            .filter(|stored| stored.version == VERSION && stored.active_days.len() <= 64)
            .unwrap_or_default()
    }

    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        let directory = path
            .parent()
            .ok_or_else(|| std::io::Error::other("no parent"))?;
        crate::private_state::private_dir(directory)?;
        let mut file = tempfile::NamedTempFile::new_in(directory)?;
        serde_json::to_writer(&mut file, self)?;
        file.as_file().sync_all()?;
        file.persist(path).map_err(|error| error.error)?;
        Ok(())
    }

    /// The first launch of a build with usage statistics: remember the day.
    pub fn first_seen(&mut self, today: Date) -> bool {
        let today = today.to_julian_day();
        if self.first_seen.is_some_and(|day| day <= today) {
            return false;
        }
        self.first_seen = Some(today);
        true
    }

    /// Turning statistics off forgets the activity days and which periods were sent.
    pub fn decide(&mut self, decision: UsageDecision) {
        self.decision = decision;
        if decision != UsageDecision::On {
            self.active_days.clear();
            self.sent_week = None;
            self.sent_month = None;
        }
    }

    /// Records `today` as active and returns the weekly and monthly events not yet sent
    /// for its week and month. Only called while statistics are on. The caller saves.
    pub fn active(&mut self, today: Date) -> Due {
        self.first_seen(today);
        let julian = today.to_julian_day();
        self.active_days
            .retain(|day| i64::from(julian - *day) < ACTIVE_WINDOW && *day <= julian);
        if !self.active_days.contains(&julian) {
            self.active_days.push(julian);
        }
        self.active_days.sort_unstable();
        let first = self.first_seen.unwrap_or(julian);
        let activity = UsageActivity {
            install_age: UsageInstallAge::of_days(i64::from(julian - first)),
            days_active_last_30: UsageActiveDays::of(self.active_days.len()),
        };
        let (year, week, _) = today.to_iso_week_date();
        let month = (today.year(), u8::from(today.month()));
        let mut due = Due::default();
        if self.sent_week != Some((year, week)) {
            self.sent_week = Some((year, week));
            due.week = Some(activity);
        }
        if self.sent_month != Some(month) {
            self.sent_month = Some(month);
            due.month = Some(activity);
        }
        due
    }
}

pub(super) fn path(directory: &Path) -> PathBuf {
    directory.join(FILE)
}

#[cfg(test)]
mod tests {
    use super::*;
    use time::{Duration, Month};

    fn day(year: i32, month: Month, day: u8) -> Date {
        Date::from_calendar_date(year, month, day).unwrap()
    }

    #[test]
    fn a_missing_or_foreign_file_is_undecided() {
        let directory = tempfile::tempdir().unwrap();
        let file = path(directory.path());
        assert_eq!(Stored::load(&file), Stored::default());
        std::fs::write(&file, br#"{"version":1,"decision":"on","extra":1}"#).unwrap();
        assert_eq!(Stored::load(&file).decision, UsageDecision::Undecided);
        std::fs::write(&file, b"not json").unwrap();
        assert_eq!(Stored::load(&file).decision, UsageDecision::Undecided);
    }

    #[test]
    fn the_decision_survives_a_restart_in_a_private_file() {
        let directory = tempfile::tempdir().unwrap();
        let file = path(directory.path());
        let mut stored = Stored::default();
        stored.decide(UsageDecision::Off);
        stored.save(&file).unwrap();
        assert_eq!(Stored::load(&file).decision, UsageDecision::Off);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&file).unwrap().permissions().mode();
            assert_eq!(mode & 0o077, 0, "{mode:o}");
        }
    }

    #[test]
    fn weekly_and_monthly_events_come_once_per_period_across_simulated_days() {
        let mut stored = Stored::default();
        stored.decide(UsageDecision::On);
        let start = day(2026, Month::December, 21); // Monday, ISO week 52
        let first = stored.active(start);
        let expected = UsageActivity {
            install_age: UsageInstallAge::FirstWeek,
            days_active_last_30: UsageActiveDays::One,
        };
        assert_eq!(first.week, Some(expected));
        assert_eq!(first.month, Some(expected));
        // A second launch the same day, and later the same week and month: nothing due.
        assert_eq!(stored.active(start), Due::default());
        assert_eq!(stored.active(start + Duration::days(3)), Due::default());
        // Monday of the next week is in January: both are due again.
        let next = stored.active(day(2026, Month::December, 28));
        assert!(next.week.is_some());
        assert_eq!(next.month, None);
        let january = stored.active(day(2027, Month::January, 2));
        assert_eq!(
            january.week, None,
            "2 January 2027 is still ISO week 53 of 2026"
        );
        assert_eq!(
            january.month.unwrap(),
            UsageActivity {
                install_age: UsageInstallAge::UpTo4Weeks,
                days_active_last_30: UsageActiveDays::UpTo4,
            }
        );
        // Months later, only the days within the last 30 count.
        let later = stored.active(day(2027, Month::April, 1));
        assert_eq!(
            later.week.unwrap(),
            UsageActivity {
                install_age: UsageInstallAge::Over3Months,
                days_active_last_30: UsageActiveDays::One,
            }
        );
    }

    #[test]
    fn turning_off_forgets_the_activity_days_but_not_the_first_day() {
        let mut stored = Stored::default();
        stored.decide(UsageDecision::On);
        let start = day(2026, Month::December, 1);
        stored.active(start);
        stored.active(start + Duration::days(1));
        stored.decide(UsageDecision::Off);
        assert!(stored.active_days.is_empty());
        assert_eq!(stored.sent_week, None);
        stored.decide(UsageDecision::On);
        let again = stored.active(start + Duration::days(10));
        assert_eq!(
            again.week.unwrap(),
            UsageActivity {
                install_age: UsageInstallAge::UpTo4Weeks,
                days_active_last_30: UsageActiveDays::One,
            }
        );
    }
}
