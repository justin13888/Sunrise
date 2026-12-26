//! A routine that repeats after it was last done (ADR-0082): which day the
//! next occurrence falls on, which task is the nth, and its streak.
//!
//! Its occurrences are not a function of its rule, so they are the ones it
//! already has, and the engine hands them in.

use super::{occurrence_task_id, OccurrenceKey};
use crate::routine::Routine;
use crate::rrule::CompletionUnit;
use crate::streak::DerivedStreak;
use jiff::civil::{Date, DateTime};
use jiff::{Span, Timestamp};
use std::collections::BTreeMap;
use sunrise_id::EntityRef;

/// How many places past the number of tasks a routine has are tried when its
/// tasks are matched to their places. A replica may hold a later occurrence
/// before an earlier one has arrived.
const PLACE_SLACK: usize = 256;

/// One occurrence of a routine that repeats after completion, as its streak
/// counts it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PastPlace {
    /// Its place in the series, from 1.
    pub place: u32,
    /// When it was due.
    pub due: Timestamp,
    /// Whether it is still open.
    pub open: bool,
}

impl Routine {
    /// The intended wall-clock start of the occurrence that follows one
    /// resolved on `resolved`: that day plus the interval, at the anchor's
    /// time of day. A month is a calendar month, clamped to its last day.
    /// `None` when the rule is not one that repeats after completion, or not
    /// one this build can follow.
    #[must_use]
    pub fn civil_after(&self, resolved: Date) -> Option<DateTime> {
        if !self.repeats_after_completion() || !self.rrule.is_understood() {
            return None;
        }
        let n = i64::from(self.rrule.interval.max(1));
        let span = match self.rrule.unit.as_ref()? {
            CompletionUnit::Day => Span::new().try_days(n),
            CompletionUnit::Week => Span::new().try_weeks(n),
            CompletionUnit::Month => Span::new().try_months(n),
            CompletionUnit::Unknown(_) => return None,
        }
        .ok()?;
        let day = resolved.checked_add(span).ok()?;
        Some(DateTime::from_parts(day, self.anchor_civil()?.time()))
    }

    /// The place in the series of each of `tasks` that is an occurrence of
    /// this routine under a rule that repeats after completion. A task id is
    /// a function of the place, so the place is recovered by trying each in
    /// turn; an occurrence of a calendar rule the routine had before has none.
    #[must_use]
    pub fn places(&self, tasks: &[EntityRef]) -> BTreeMap<u32, EntityRef> {
        let root = self.series_root();
        let mut left: std::collections::BTreeSet<EntityRef> = tasks.iter().copied().collect();
        let mut out = BTreeMap::new();
        let last = u32::try_from(tasks.len().saturating_add(PLACE_SLACK)).unwrap_or(u32::MAX);
        for n in 1..=last {
            if left.is_empty() {
                break;
            }
            let id = occurrence_task_id(&root, &OccurrenceKey::of_place(n));
            if left.remove(&id) {
                out.insert(n, id);
            }
        }
        out
    }

    /// The streak over `places` as of `now`: one completed on time counts, a
    /// skipped one is neutral, and any other is a miss once it is closed or
    /// its grace window has.
    #[must_use]
    pub fn completion_streak(&self, places: &[PastPlace], now: Timestamp) -> DerivedStreak {
        let mut places = places.to_vec();
        places.sort_by_key(|p| p.place);
        let grace = jiff::SignedDuration::from_secs(
            i64::try_from(self.grace_window_seconds()).unwrap_or(i64::MAX),
        );
        let mut run = DerivedStreak::default();
        for p in places {
            let key = OccurrenceKey::of_place(p.place);
            if self.streak_key_seen(&key) {
                run.count(p.due);
            } else if !self.is_skipped(&key)
                && (!p.open || p.due.checked_add(grace).is_ok_and(|end| end < now))
            {
                run.miss(p.due, self.forgiveness_enabled);
            }
        }
        run
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rrule::RRule;
    use crate::time::SunriseTime;
    use jiff::civil::date;

    fn routine(n: u32, unit: CompletionUnit) -> Routine {
        let mut r = crate::streak::tests::routine();
        r.rrule = RRule::after_completion(n, unit);
        r.starts_at = SunriseTime::floating(date(2026, 1, 5).at(8, 30, 0, 0));
        r
    }

    #[test]
    fn the_next_day_counts_from_the_day_it_was_resolved() {
        let at = |r: Routine, d| r.civil_after(d).unwrap();
        assert_eq!(
            at(routine(3, CompletionUnit::Day), date(2026, 2, 27)),
            date(2026, 3, 2).at(8, 30, 0, 0)
        );
        assert_eq!(
            at(routine(2, CompletionUnit::Week), date(2026, 1, 7)),
            date(2026, 1, 21).at(8, 30, 0, 0)
        );
        assert_eq!(
            at(routine(1, CompletionUnit::Month), date(2026, 1, 31)),
            date(2026, 2, 28).at(8, 30, 0, 0),
            "clamped to the last day"
        );
        let newer = routine(1, CompletionUnit::from_raw("lunation"));
        assert_eq!(newer.civil_after(date(2026, 1, 31)), None);
        assert_eq!(
            crate::streak::tests::routine().civil_after(date(2026, 1, 31)),
            None
        );
    }

    #[test]
    fn a_place_is_recovered_from_its_task_past_nine_and_across_a_hole() {
        let r = routine(1, CompletionUnit::Day);
        let id = |n| r.occurrence_task_id(&OccurrenceKey::of_place(n));
        let tasks = [id(2), id(12), id(10), r.id];
        let places: Vec<_> = r.places(&tasks).into_keys().collect();
        assert_eq!(places, [2, 10, 12]);
    }

    /// The tenth comes after the second: places are walked as numbers.
    #[test]
    fn the_streak_walks_places_in_order() {
        let mut r = routine(1, CompletionUnit::Day);
        r.forgiveness_enabled = false;
        let day = |n: u32| Timestamp::from_second(1_767_600_000 + i64::from(n) * 86_400).unwrap();
        let places: Vec<_> = (1..=11)
            .map(|n| PastPlace {
                place: n,
                due: day(n),
                open: n == 11,
            })
            .collect();
        // The second was missed; the fifth was skipped.
        r.streak_keys = [1, 3, 4, 6, 7, 8, 9, 10]
            .into_iter()
            .map(OccurrenceKey::of_place)
            .collect();
        r.streak_keys.sort_by(|a, b| a.as_str().cmp(b.as_str()));
        r.skipped_keys = vec![OccurrenceKey::of_place(5)];
        let s = r.completion_streak(&places, day(11));
        assert_eq!(s.streak_counter, 7);
        assert_eq!(s.streak_started_at, Some(day(3)));
        let lapsed = r.completion_streak(&places, day(13));
        assert_eq!(lapsed.streak_counter, 0);
    }
}
