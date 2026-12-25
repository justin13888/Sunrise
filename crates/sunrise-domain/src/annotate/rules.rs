//! The annotate tokens that say when and where a task may be done (#1478):
//! `only:` for a rule it must keep, `prefer:` for one it should.
//!
//! | Value | Rule |
//! |---|---|
//! | `9am-12pm`, `22:00-02:00` | time of day; an end before the start is after midnight |
//! | `weekdays`, `weekends`, `mon,wed`, `mon-fri` | days of the week |
//! | `2026-08-01..2026-08-31`, `today..` | dates, both ends included |
//! | `at:office` | a place |
//!
//! Each token is one rule, and rules of different kinds combine as they do
//! everywhere (`docs/02-domain/scheduling-constraints.md` §Semantics): two
//! times of day are alternatives, a time of day and a weekday must both hold.
//! `only:-weekdays` takes that rule away, `only:-` every rule the task must
//! keep, and `prefer:-` every one it should.

use jiff::tz::TimeZone;
use jiff::Timestamp;
use sunrise_id::EntityRef;

use super::{resolve, EditError};
use crate::capture::{parse_time, parse_weekday, parse_when_time, NamedRef};
use crate::constraint::{
    ConstraintSeverity, DateRange, ScheduleConstraint, TimeOfDayRange, WeekdaySet,
};
use crate::rrule::Weekday;
use crate::time::SunriseTime;
use crate::unknown::Unknowns;

/// What one token does to the task's list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum RuleEdit {
    /// Add this rule.
    Add(ScheduleConstraint),
    /// Take this rule away; one that names a place takes that place off
    /// every rule of its severity.
    Remove(ScheduleConstraint),
    /// Take away every rule of this severity.
    Clear(ConstraintSeverity),
}

/// `only:value` and `prefer:value`, split into the severity each means and
/// the value.
pub(super) fn strip(w: &str) -> Option<(ConstraintSeverity, &str)> {
    let (severity, body) = if let Some(b) = w.strip_prefix("only:") {
        (ConstraintSeverity::Hard, b)
    } else {
        (ConstraintSeverity::Soft, w.strip_prefix("prefer:")?)
    };
    (!body.is_empty()).then_some((severity, body))
}

/// Read one token's value.
pub(super) fn parse(
    severity: ConstraintSeverity,
    body: &str,
    places: &[NamedRef<'_>],
    now: Timestamp,
    tz: &TimeZone,
) -> Result<RuleEdit, EditError> {
    if body == "-" {
        return Ok(RuleEdit::Clear(severity));
    }
    let (value, removes) = body.strip_prefix('-').map_or((body, false), |v| (v, true));
    let mut rule = ScheduleConstraint {
        time_of_day: None,
        days_of_week: WeekdaySet::default(),
        date_range: None,
        at_place: Vec::new(),
        severity,
        unknown: Unknowns::new(),
    };
    if let Some(name) = value.strip_prefix("at:") {
        let id = resolve(name, places).ok_or_else(|| EditError::UnknownPlace(name.into()))?;
        rule.at_place.push(id);
    } else if let Some(dates) = date_range(value, now, tz) {
        rule.date_range = Some(dates);
    } else if let Some(window) = time_window(value) {
        rule.time_of_day = Some(window);
    } else if let Some(days) = weekdays(value) {
        rule.days_of_week = days;
    }
    // One that read as nothing is empty, and one that read as a window with no
    // length or a range that ends before it starts is no rule either.
    if rule.validate().is_err() {
        return Err(EditError::BadRule(body.into()));
    }
    Ok(if removes {
        RuleEdit::Remove(rule)
    } else {
        RuleEdit::Add(rule)
    })
}

/// `edits` applied to `list` in the order they were typed.
pub(super) fn apply(list: &[ScheduleConstraint], edits: &[RuleEdit]) -> Vec<ScheduleConstraint> {
    let mut next = list.to_vec();
    for edit in edits {
        match edit {
            RuleEdit::Clear(severity) => next.retain(|c| c.severity != *severity),
            RuleEdit::Add(rule) => add(&mut next, rule),
            RuleEdit::Remove(rule) => match rule.at_place.first() {
                Some(place) => remove_place(&mut next, *place, &rule.severity),
                None => next.retain(|c| c != rule),
            },
        }
    }
    next
}

/// Add `rule` once. A place joins the first constraint that holds only places
/// of its severity: any one of them satisfies it, which is what naming a
/// second place means.
fn add(list: &mut Vec<ScheduleConstraint>, rule: &ScheduleConstraint) {
    if list.contains(rule) {
        return;
    }
    if let Some(place) = rule.at_place.first() {
        if let Some(held) = list
            .iter_mut()
            .find(|c| c.severity == rule.severity && names_only_places(c))
        {
            if !held.at_place.contains(place) {
                held.at_place.push(*place);
            }
            return;
        }
    }
    list.push(rule.clone());
}

/// Take `place` off every constraint of `severity`, dropping one that named
/// only it.
fn remove_place(
    list: &mut Vec<ScheduleConstraint>,
    place: EntityRef,
    severity: &ConstraintSeverity,
) {
    list.retain_mut(|c| {
        if c.severity != *severity || !c.at_place.contains(&place) {
            return true;
        }
        let only_places = names_only_places(c);
        c.at_place.retain(|p| *p != place);
        !(only_places && c.at_place.is_empty())
    });
}

/// Whether `c` names places and restricts nothing else, unknown dimensions
/// included.
fn names_only_places(c: &ScheduleConstraint) -> bool {
    !c.at_place.is_empty()
        && c.time_of_day.is_none()
        && c.days_of_week.is_empty()
        && c.date_range.is_none()
        && c.unknown.is_empty()
}

/// `a..b`, or `a..` with no end; each a date in one word.
fn date_range(value: &str, now: Timestamp, tz: &TimeZone) -> Option<DateRange> {
    let (start, end) = value.split_once("..")?;
    let date = |word: &str| match parse_when_time(word, now, tz) {
        Some(SunriseTime::AllDay { date }) => Some(date),
        _ => None,
    };
    let end = if end.is_empty() {
        None
    } else {
        Some(date(end)?)
    };
    Some(DateRange::new(date(start)?, end))
}

/// `9am-12pm` or `09:00-12:00`. A bare number is an hour, as in capture.
fn time_window(value: &str) -> Option<TimeOfDayRange> {
    let value = value.to_ascii_lowercase();
    let (start, end) = value.split_once('-')?;
    Some(TimeOfDayRange::new(parse_time(start)?, parse_time(end)?))
}

/// `weekdays`, `weekends`, or days and spans of days apart by commas:
/// `mon,wed`, `mon-fri`, `sat-mon`.
fn weekdays(value: &str) -> Option<WeekdaySet> {
    use Weekday::{Fr, Mo, Sa, Su, Th, Tu, We};
    const WEEK: [Weekday; 7] = [Mo, Tu, We, Th, Fr, Sa, Su];
    let index = |word: &str| {
        parse_weekday(word).map(|d| usize::try_from(d.to_monday_zero_offset()).unwrap_or(0))
    };
    let value = value.to_ascii_lowercase();
    let mut set = WeekdaySet::new();
    for part in value.split(',') {
        let (from, to) = match part {
            "weekdays" => (0, 4),
            "weekends" => (5, 6),
            _ => match part.split_once('-') {
                Some((a, b)) => (index(a)?, index(b)?),
                None => (index(part)?, index(part)?),
            },
        };
        let mut day = from;
        loop {
            set.insert(WEEK[day].clone());
            if day == to {
                break;
            }
            day = (day + 1) % WEEK.len();
        }
    }
    Some(set)
}
