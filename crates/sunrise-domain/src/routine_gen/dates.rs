//! Which of some dates a rule has an occurrence on, without walking there from
//! the anchor.
//!
//! [`super::expand`] starts at the anchor whatever its window, so asking it
//! about one far date costs every period before it. A date's period is
//! arithmetic, though, and only a `COUNT` needs to know what came earlier.

use super::{period_dates, week_start, week_starts_on, within_bound, MAX_PERIODS};
use crate::rrule::{Frequency, RRule};
use crate::time::SunriseTime;
use jiff::civil::{Date, DateTime, Weekday as JiffWeekday};
use jiff::tz::TimeZone;
use std::collections::BTreeSet;

/// What [`occurrence_dates`] found.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OccurrenceDates {
    /// The dates the rule has an occurrence on.
    pub dates: BTreeSet<Date>,
    /// The first date that was not looked at, when the steps ran out: it and
    /// every later one may or may not be an occurrence.
    pub stopped_at: Option<Date>,
}

/// The dates among `named` that `rrule`, anchored at wall-clock `anchor`, has
/// an occurrence on: those [`super::expand`] would give over a window holding
/// them all, in UTC, except that it can give up on a long one.
///
/// `UNTIL` is compared in that civil-as-UTC frame, so a caller with a zone
/// states it as wall clock first. A date past the [`MAX_PERIODS`]th period is
/// no occurrence, as no expansion reaches it.
///
/// `steps` is what the caller has left to spend, and each period looked at
/// takes from it in proportion to the days it holds and the values the rule
/// lists. One period is looked at for each that holds a date of `named`; and
/// for a rule with a `COUNT` whose periods do not all hold as many
/// occurrences, each one before it too.
#[must_use]
pub fn occurrence_dates(
    rrule: &RRule,
    anchor: DateTime,
    named: &BTreeSet<Date>,
    steps: &mut usize,
) -> OccurrenceDates {
    let mut found = OccurrenceDates::default();
    if rrule.freq == Frequency::AfterCompletion
        || !rrule.is_understood()
        || rrule.until.as_ref().is_some_and(SunriseTime::is_unknown)
    {
        return found;
    }
    let first = anchor.date();
    let wkst = week_starts_on(rrule);
    let interval = i64::from(rrule.interval.max(1));
    let cost = steps_per_period(rrule);
    let mut look = |period: i64| -> Option<Vec<Date>> {
        *steps = steps.checked_sub(cost)?;
        Some(period_dates(rrule, first, wkst, period, interval))
    };
    let count = rrule.count.map_or(u64::MAX, u64::from);
    let steady = periods_hold_as_many(rrule);
    // How many occurrences the periods before `counted` hold.
    let (mut before, mut counted) = (0_u64, 0_i64);
    let mut open: Option<(i64, Vec<Date>)> = None;

    for &date in named {
        if date < first || !until_allows(rrule, date.to_datetime(anchor.time())) {
            continue;
        }
        let Some(period) = period_of(rrule, first, wkst, interval, date) else {
            continue;
        };
        if open.as_ref().is_none_or(|(p, _)| *p != period) {
            while rrule.count.is_some() && counted < period && before < count {
                let Some(dates) = look(counted) else {
                    found.stopped_at = Some(date);
                    return found;
                };
                // The first period starts at the anchor, so it may hold fewer.
                let alike = if steady && counted > 0 {
                    period - counted
                } else {
                    1
                };
                let held = u64::try_from(dates.len()).unwrap_or(u64::MAX);
                before = before.saturating_add(held.saturating_mul(alike.unsigned_abs()));
                counted += alike;
            }
            if before >= count {
                return found;
            }
            let Some(dates) = look(period) else {
                found.stopped_at = Some(date);
                return found;
            };
            open = Some((period, dates));
        }
        let place = open
            .as_ref()
            .and_then(|(_, dates)| dates.binary_search(&date).ok())
            .and_then(|i| u64::try_from(i).ok());
        if place.is_some_and(|i| before.saturating_add(i) < count) {
            found.dates.insert(date);
        }
    }
    found
}

/// Which interval period `date`, on or after `first`, is in: `None` when it
/// falls between two of them, or in one no expansion reaches.
fn period_of(
    rrule: &RRule,
    first: Date,
    wkst: JiffWeekday,
    interval: i64,
    date: Date,
) -> Option<i64> {
    let days = |from: Date, to: Date| from.duration_until(to).as_hours() / 24;
    let years = i64::from(date.year()) - i64::from(first.year());
    let units = match rrule.freq {
        Frequency::Daily => days(first, date),
        Frequency::Weekly => days(week_start(first, wkst), week_start(date, wkst)) / 7,
        Frequency::Monthly => years * 12 + i64::from(date.month()) - i64::from(first.month()),
        Frequency::Yearly => years,
        Frequency::AfterCompletion | Frequency::Unknown(_) => return None,
    };
    let most = i64::try_from(MAX_PERIODS).unwrap_or(i64::MAX);
    (units % interval == 0)
        .then_some(units / interval)
        .filter(|period| *period < most)
}

/// Whether the rule's `UNTIL` lets an occurrence start at wall-clock `civil`.
fn until_allows(rrule: &RRule, civil: DateTime) -> bool {
    // The last hours of the calendar are no instant, and no occurrence.
    TimeZone::UTC.to_timestamp(civil).is_ok_and(|at| {
        rrule
            .until
            .as_ref()
            .is_none_or(|until| within_bound(until, civil, at, &TimeZone::UTC).unwrap_or(false))
    })
}

/// Whether every period of the rule after the first holds the same number of
/// occurrences. A month's length and a date's weekday make the others differ.
fn periods_hold_as_many(rrule: &RRule) -> bool {
    let by_week = match rrule.freq {
        Frequency::Daily => rrule.by_day.is_empty(),
        Frequency::Weekly => true,
        _ => false,
    };
    by_week && rrule.by_month.is_empty() && rrule.by_month_day.is_empty()
}

/// What finding one period's dates takes: something to find the period, and
/// each day in it compared with each value the rule lists.
fn steps_per_period(rrule: &RRule) -> usize {
    let days = match rrule.freq {
        Frequency::Daily => 1,
        Frequency::Weekly => 7,
        Frequency::Yearly => 31 * rrule.by_month.len().max(1),
        _ => 31,
    };
    let values = rrule.by_day.len() + rrule.by_month_day.len() + rrule.by_month.len();
    16 + days * (1 + values) + rrule.by_set_pos.len()
}

#[cfg(test)]
mod tests {
    use super::*;
    use jiff::civil::date;

    /// The dates of `rule` from 1 January 2026 among `named`, what it did not
    /// look at, and what it spent of `steps`.
    fn found(rule: &str, named: &[Date], steps: usize) -> (Vec<Date>, Option<Date>, usize) {
        let mut left = steps;
        let named = named.iter().copied().collect();
        let anchor = date(2026, 1, 1).at(9, 0, 0, 0);
        let rule = RRule::parse(rule).expect("a rule");
        let found = occurrence_dates(&rule, anchor, &named, &mut left);
        (
            found.dates.into_iter().collect(),
            found.stopped_at,
            steps - left,
        )
    }

    /// A date centuries on costs what tomorrow does, `COUNT` or not, wherever
    /// the periods are alike.
    #[test]
    fn a_far_date_costs_no_more_than_a_near_one() {
        let (near, far) = (date(2026, 1, 8), date(2290, 1, 2));
        for rule in ["FREQ=DAILY", "FREQ=WEEKLY;BYDAY=TH", "FREQ=MONTHLY"] {
            let of = |day| found(rule, &[day], 10_000).2;
            assert_eq!(of(near), of(far), "{rule}");
        }
        for (rule, held) in [
            ("FREQ=DAILY;COUNT=99999", 1),
            ("FREQ=WEEKLY;COUNT=20000", 1),
            ("FREQ=WEEKLY;COUNT=13000", 0),
        ] {
            let (dates, _, spent) = found(rule, &[far], 1_000);
            assert!(spent < 100, "{rule}: {spent}");
            assert_eq!(dates.len(), held, "{rule}");
        }
    }

    /// Two dates in one period look at it once.
    #[test]
    fn dates_in_one_period_share_its_cost() {
        let rule = "FREQ=YEARLY;BYMONTH=1,2;BYMONTHDAY=1,2,3";
        let one = found(rule, &[date(2030, 1, 1)], 10_000).2;
        let two = found(rule, &[date(2030, 1, 1), date(2030, 2, 3)], 10_000);
        assert_eq!(two.2, one);
        assert_eq!(two.0.len(), 2);
    }

    /// Repeating a value costs more, as it takes longer.
    #[test]
    fn every_value_of_the_rule_is_charged_for() {
        let of = |rule: &str| found(rule, &[date(2027, 1, 1)], 100_000).2;
        for (short, long) in [
            ("FREQ=YEARLY;BYMONTH=1", "FREQ=YEARLY;BYMONTH=1,1"),
            ("FREQ=YEARLY;BYDAY=MO", "FREQ=YEARLY;BYDAY=MO,MO"),
            ("FREQ=YEARLY;BYMONTHDAY=1", "FREQ=YEARLY;BYMONTHDAY=1,1"),
            (
                "FREQ=YEARLY;BYDAY=MO;BYSETPOS=1",
                "FREQ=YEARLY;BYDAY=MO;BYSETPOS=1,1",
            ),
        ] {
            assert!(of(short) < of(long), "{long}");
        }
        assert_eq!(of("FREQ=YEARLY"), 16 + 31);
        assert_eq!(of("FREQ=MONTHLY"), 16 + 31);
        assert_eq!(found("FREQ=WEEKLY", &[date(2026, 1, 8)], 99).2, 16 + 7);
        assert_eq!(found("FREQ=DAILY", &[date(2026, 1, 8)], 99).2, 16 + 1);
    }

    /// What is found before the steps run out stands, and the rest is named.
    #[test]
    fn running_out_of_steps_says_where() {
        let named = [date(2026, 1, 2), date(2026, 1, 3), date(2026, 1, 4)];
        let (dates, stopped, spent) = found("FREQ=DAILY", &named, 2 * 17 + 16);
        assert_eq!(dates, named[..2]);
        assert_eq!(stopped, Some(named[2]));
        assert_eq!(spent, 2 * 17);
        // Counting what came earlier can use them up too.
        let far = [date(2100, 1, 1)];
        let (dates, stopped, spent) = found("FREQ=MONTHLY;COUNT=2000", &far, 47 * 10);
        assert!(dates.is_empty());
        assert_eq!((stopped, spent), (Some(far[0]), 470));
        assert_eq!(
            found("FREQ=MONTHLY;COUNT=2000", &far, 47 * 889).0,
            far,
            "888 months before it, and its own"
        );
        assert_eq!(found("FREQ=MONTHLY;COUNT=888", &far, 100_000).0, []);
    }

    /// The last period an expansion looks at, and the end of the calendar.
    #[test]
    fn a_date_past_every_expansion_is_no_occurrence() {
        let last = date(2026, 1, 1)
            .checked_add(jiff::Span::new().days(99_999))
            .expect("in range");
        let after = last.tomorrow().expect("in range");
        assert_eq!(found("FREQ=DAILY", &[last, after], 99).0, [last]);
        let end = [date(9999, 12, 30), date(9999, 12, 31)];
        assert_eq!(
            found("FREQ=MONTHLY;BYMONTHDAY=30,31", &end, 999).0,
            end[..1]
        );
    }
}
