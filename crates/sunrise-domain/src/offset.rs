//! A deadline given as an offset from an occurrence's plan.

use crate::routine::{Routine, TaskTemplate};
use crate::time::SunriseTime;
use crate::unknown::Unknowns;
use crate::validation::ValidationError;
use jiff::civil::{Date, DateTime, Time};
use jiff::Span;
use serde::{Deserialize, Serialize};

/// The most days after its plan a routine's deadline may fall.
pub const MAX_OFFSET_DAYS: u32 = 366;

/// How long after its planned day an occurrence is due: civil days, and
/// optionally a time of day.
///
/// Days and a wall-clock time, not seconds: "by 18:00 the same day" is at
/// 18:00 on the day the clocks change too, where a number of seconds would be
/// an hour off.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CivilOffset {
    /// Days after the planned day; 0 is the day itself.
    pub days: u32,
    /// The time of day it is due at; `None` is due by the end of the day.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub time: Option<Time>,
    /// Fields this build does not know, re-emitted verbatim. See
    /// [`crate::unknown`].
    #[serde(flatten)]
    pub unknown: Unknowns,
}

impl CivilOffset {
    /// `days` after the planned day, at `time` or by the end of the day.
    #[must_use]
    pub fn new(days: u32, time: Option<Time>) -> Self {
        Self {
            days,
            time,
            unknown: Unknowns::new(),
        }
    }

    /// Read an offset as it is typed and [displayed](std::fmt::Display):
    /// `<days>` or `<days>@<HH:MM>`, so `0@18:00` is by 18:00 the same day.
    /// `None` when it is neither, or is past [`MAX_OFFSET_DAYS`].
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        let (days, time) = match text.trim().split_once('@') {
            Some((days, time)) => (days, Some(Time::strptime("%H:%M", time.trim()).ok()?)),
            None => (text.trim(), None),
        };
        let days = days.trim().parse().ok().filter(|d| *d <= MAX_OFFSET_DAYS)?;
        Some(Self::new(days, time))
    }

    /// The deadline of an occurrence whose intended start is `civil` and
    /// whose plan is `planned`: an all-day date, or a wall-clock time of the
    /// plan's kind, so a deadline follows the reader or stays in a zone as
    /// its occurrence does. `None` when the date is past what a calendar
    /// holds.
    #[must_use]
    pub fn after(&self, civil: DateTime, planned: &SunriseTime) -> Option<SunriseTime> {
        let date: Date = civil
            .date()
            .checked_add(Span::new().try_days(i64::from(self.days)).ok()?)
            .ok()?;
        let Some(time) = self.time else {
            return Some(SunriseTime::all_day(date));
        };
        let at = DateTime::from_parts(date, time);
        Some(match planned {
            SunriseTime::Zoned { tz, .. } => SunriseTime::zoned(at, tz.clone()),
            _ => SunriseTime::floating(at),
        })
    }

    /// Whether the deadline is over before an occurrence of a routine anchored
    /// at the wall clock `anchor` starts.
    fn is_before(&self, anchor: DateTime) -> bool {
        self.days == 0 && self.time.is_some_and(|due| due < anchor.time())
    }

    /// Whether a routine anchored at `starts_at` would be refused this
    /// deadline as one before its occurrence: at an earlier time of the same
    /// day. Never for one that is all day, which starts with its day.
    #[must_use]
    pub fn is_early_for(&self, starts_at: &SunriseTime) -> bool {
        match starts_at {
            SunriseTime::Floating { civil } | SunriseTime::Zoned { civil, .. } => {
                self.is_before(*civil)
            }
            _ => false,
        }
    }

    /// Whether the offset is one a routine anchored at `anchor` may have: at
    /// most [`MAX_OFFSET_DAYS`], and not before the occurrence itself.
    fn check(&self, field: &'static str, anchor: Option<DateTime>) -> Result<(), ValidationError> {
        if self.days > MAX_OFFSET_DAYS {
            return Err(ValidationError::Field {
                field,
                constraint: "at_most_366_days",
            });
        }
        if anchor.is_some_and(|start| self.is_before(start)) {
            return Err(ValidationError::Field {
                field,
                constraint: "not_before_the_occurrence",
            });
        }
        Ok(())
    }
}

impl std::fmt::Display for CivilOffset {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.days)?;
        match self.time {
            Some(t) => write!(f, "@{:02}:{:02}", t.hour(), t.minute()),
            None => Ok(()),
        }
    }
}

impl TaskTemplate {
    /// Check the deadlines the template gives an occurrence of a routine
    /// anchored at `anchor`.
    ///
    /// # Errors
    /// [`ValidationError::Field`] naming the offset that fails.
    pub fn validate_deadlines(&self, anchor: Option<DateTime>) -> Result<(), ValidationError> {
        for (offset, field) in [
            (&self.target_offset, "routine.template.target_offset"),
            (&self.hard_due_offset, "routine.template.hard_due_offset"),
        ] {
            if let Some(o) = offset {
                o.check(field, anchor)?;
            }
        }
        Ok(())
    }
}

impl Routine {
    /// The target and the hard deadline of the occurrence whose intended
    /// start is `civil` and whose plan is `planned`.
    #[must_use]
    pub fn deadlines_of(
        &self,
        civil: DateTime,
        planned: &SunriseTime,
    ) -> (Option<SunriseTime>, Option<SunriseTime>) {
        let at = |o: &Option<CivilOffset>| o.as_ref().and_then(|o| o.after(civil, planned));
        (
            at(&self.template.target_offset),
            at(&self.template.hard_due_offset),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use jiff::civil::{date, time};
    use jiff::tz::TimeZone;

    #[test]
    fn an_offset_reads_back_as_it_is_shown() {
        for text in ["0", "3", "0@18:00", "366@07:05"] {
            assert_eq!(CivilOffset::parse(text).unwrap().to_string(), text);
        }
        assert_eq!(
            CivilOffset::parse(" 1 @ 9:30 "),
            Some(CivilOffset::new(1, Some(time(9, 30, 0, 0))))
        );
        for text in ["", "-1", "367", "1@", "1@25:00", "@09:00", "tomorrow"] {
            assert_eq!(CivilOffset::parse(text), None, "{text}");
        }
    }

    #[test]
    fn a_deadline_with_a_time_keeps_its_wall_clock_across_a_dst_change() {
        // Berlin springs forward on 2026-03-29.
        let start = date(2026, 3, 28).at(9, 0, 0, 0);
        let planned = SunriseTime::zoned(start, "Europe/Berlin");
        let due = CivilOffset::new(1, Some(time(18, 0, 0, 0)))
            .after(start, &planned)
            .unwrap();
        assert_eq!(
            due,
            SunriseTime::zoned(date(2026, 3, 29).at(18, 0, 0, 0), "Europe/Berlin")
        );
        let utc = TimeZone::UTC;
        let apart = due.resolve_in(&utc).unwrap() - planned.resolve_in(&utc).unwrap();
        assert_eq!(apart.get_seconds(), 32 * 3600, "a day that is 23h long");
    }

    #[test]
    fn a_deadline_follows_the_kind_of_the_plan_and_none_is_a_whole_day() {
        let start = date(2026, 1, 31).at(9, 0, 0, 0);
        let floating = SunriseTime::floating(start);
        assert_eq!(
            CivilOffset::new(1, Some(time(8, 0, 0, 0))).after(start, &floating),
            Some(SunriseTime::floating(date(2026, 2, 1).at(8, 0, 0, 0)))
        );
        assert_eq!(
            CivilOffset::new(0, None).after(start, &floating),
            Some(SunriseTime::all_day(date(2026, 1, 31)))
        );
    }

    #[test]
    fn a_deadline_before_its_occurrence_or_too_far_after_it_is_refused() {
        let nine = Some(date(2026, 1, 1).at(9, 0, 0, 0));
        let check = |o: CivilOffset| o.check("f", nine).is_ok();
        assert!(!check(CivilOffset::new(0, Some(time(8, 59, 0, 0)))));
        assert!(check(CivilOffset::new(0, Some(time(9, 0, 0, 0)))));
        assert!(check(CivilOffset::new(1, Some(time(0, 0, 0, 0)))));
        assert!(!check(CivilOffset::new(367, None)));
    }
}
