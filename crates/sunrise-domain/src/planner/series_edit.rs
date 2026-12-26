//! What an edit of one event of a series does to the series
//! (`docs/10-cross-cutting/time.md` §3, #1544).
//!
//! A series is clock times, and what a form or a grid shows and picks is a
//! moment. They part on the nights a clock changes, so every edit that reaches
//! more than one event goes through one rule: **a bound moves by the distance
//! on the clock between what was shown and what was picked, and a length that
//! is kept is kept as clock times.** [`edited_event`] applies it to the event
//! the edit was made on, and [`carried`] moves the series' anchor as far as
//! that event's stored clock times moved. The block editor, the CLI's
//! `block move`, and the planner's drag and resize all call the two.

use super::civil::{clock_of, second_passes, stored_end, with_civil};
use crate::time::SunriseTime;
use jiff::civil::DateTime;
use jiff::tz::TimeZone;
use jiff::Timestamp;

/// What an edit says of an event's end.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EndPick {
    /// The end was left alone.
    Stays,
    /// The event was moved whole.
    KeepsLength,
    /// The end was picked.
    At(Timestamp),
}

/// What an edit of one event of a series picked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SeriesPick {
    /// The start, or `None` where it was left alone.
    pub start: Option<Timestamp>,
    /// The end.
    pub end: EndPick,
}

/// The clock times the event `[start, end)` has once `pick` is made on it and
/// on the rest of its series, in the kind and zone `kind` has.
///
/// A picked bound becomes the clock time picked, with two exceptions, both of
/// times one night does not share with the others:
///
/// - **A stored time that night skips** is shown later than it is stored: 02:00
///   shows as 03:00. Picking 03:15 moves it 15 minutes, to 02:15. Only a pick
///   from before the skipped time is taken as it is, because the time shown
///   was never that far away: 01:45 is 15 minutes before 02:00. A bound moved
///   later, out of the skipped hour, therefore shows that night the clock time
///   its series has, which is earlier than was picked.
/// - **An end picked in the second pass of a repeated hour** has no clock time.
///   The event keeps the length its clock times say, changed by as much as the
///   edit changed how long it lasts. So does an end the first exception would
///   put at or before the start.
///
/// `None` when the picked end is not after the start, `kind` holds no clock
/// time, or the result is off the calendar.
#[must_use]
pub fn edited_event(
    (start, end): (&SunriseTime, &SunriseTime),
    pick: SeriesPick,
    kind: &SunriseTime,
    zone: &TimeZone,
) -> Option<(SunriseTime, SunriseTime)> {
    let clock = clock_of(kind, zone)?;
    let (from, to) = (start.instant_or_last(zone), end.instant_or_last(zone));
    let read = |at: Timestamp| at.to_zoned(clock.clone()).datetime();
    let stored = |t: &SunriseTime| own_clock_time(t, &clock, zone);
    let move_to = |t: &SunriseTime, picked: Timestamp| {
        let stored = stored(t);
        let shown = read(clock.to_zoned(stored).ok()?.timestamp());
        let picked = read(picked);
        if shown == stored || picked < stored {
            Some(picked)
        } else {
            stored.checked_add(picked.duration_since(shown)).ok()
        }
    };

    let new_from = pick.start.unwrap_or(from);
    let new_start = match pick.start {
        Some(at) => move_to(start, at)?,
        None => stored(start),
    };
    let length = match (civil_of(start), civil_of(end)) {
        (Some(s), Some(e)) => e.duration_since(s),
        _ => to.duration_since(from),
    };
    let new_to = match pick.end {
        EndPick::KeepsLength => {
            let new_end = new_start.checked_add(length).ok()?;
            return Some((with_civil(kind, new_start), with_civil(kind, new_end)));
        }
        EndPick::Stays => to,
        EndPick::At(at) => at,
    };
    if new_to <= new_from {
        return None;
    }
    let s = new_to.as_second();
    let new_end = match pick.end {
        EndPick::At(at) if second_passes(kind, (s, s), zone).is_empty() => Some(move_to(end, at)?),
        EndPick::At(_) => None,
        _ => Some(stored(end)),
    };
    let new_end = if let Some(end) = new_end.filter(|e| *e > new_start) {
        end
    } else {
        let longer = new_to.duration_since(new_from) - to.duration_since(from);
        new_start.checked_add(length + longer).ok()?
    };
    // An event that ran through the repeated hour, cut to less than that hour,
    // has no length left on the clock.
    let new_end = if new_end > new_start {
        with_civil(kind, new_end)
    } else {
        stored_end(&with_civil(kind, read(new_to)), new_to, zone)
    };
    Some((with_civil(kind, new_start), new_end))
        .filter(|(start, end)| civil_of(start) < civil_of(end))
}

/// `bound`, the start or end of a series' anchor, moved as far on the clock as
/// the same bound of one of its events went from `was` to `now`, both as
/// stored. It keeps its kind and zone where the edit kept the event's, and
/// takes `now`'s where the edit changed them. `None` where `now` holds no
/// clock time, or off the calendar.
#[must_use]
pub fn carried(
    bound: &SunriseTime,
    was: &SunriseTime,
    now: &SunriseTime,
    zone: &TimeZone,
) -> Option<SunriseTime> {
    let clock = clock_of(now, zone)?;
    let to = civil_of(now)?;
    let (kind, bound, was) = match (civil_of(bound), civil_of(was)) {
        (Some(b), Some(w)) if same_kind(was, now) => (bound, b, w),
        (Some(b), Some(w)) if same_kind(bound, was) => (now, b, w),
        _ => (
            now,
            own_clock_time(bound, &clock, zone),
            own_clock_time(was, &clock, zone),
        ),
    };
    let moved = bound.checked_add(to.duration_since(was)).ok()?;
    Some(with_civil(kind, moved))
}

/// Whether two values are of one kind, and zone, that holds a clock time.
fn same_kind(a: &SunriseTime, b: &SunriseTime) -> bool {
    match (a, b) {
        (SunriseTime::Zoned { tz: a, .. }, SunriseTime::Zoned { tz: b, .. }) => a == b,
        (SunriseTime::Floating { .. }, SunriseTime::Floating { .. }) => true,
        _ => false,
    }
}

/// The clock time `t` stores, when it is told by `clock`, else the one its
/// moment has there.
fn own_clock_time(t: &SunriseTime, clock: &TimeZone, zone: &TimeZone) -> DateTime {
    match civil_of(t) {
        Some(civil) if clock_of(t, zone).as_ref() == Some(clock) => civil,
        _ => t.instant_or_last(zone).to_zoned(clock.clone()).datetime(),
    }
}

/// The clock time a value holds, for the two kinds that hold one.
const fn civil_of(t: &SunriseTime) -> Option<DateTime> {
    match t {
        SunriseTime::Zoned { civil, .. } | SunriseTime::Floating { civil } => Some(*civil),
        _ => None,
    }
}
