//! A solved instant written as the wall-clock time an item stores, on the
//! nights a clock changes (`docs/10-cross-cutting/time.md` §3, #1541).
//!
//! A `Zoned` or `Floating` value holds its wall clock alone, and a wall clock
//! that a fall-back night repeats reads as its first pass. An instant in the
//! second pass therefore has no value that reads back as it.

use super::to_ts;
use crate::time::SunriseTime;
use jiff::civil::DateTime;
use jiff::tz::TimeZone;
use jiff::{SignedDuration, Timestamp};

/// How far before a span a clock change can lie and still repeat a time in
/// it: more than any zone has ever turned its clocks back.
const LONGEST_REPEAT_S: i64 = 2 * 86_400;

/// The zone `t`'s wall clock is read in by a reader in `zone`, or `None` for
/// a kind with no wall clock. A zone this build does not know reads in the
/// reader's, as [`SunriseTime::resolve_in`] reads it.
fn clock_of(t: &SunriseTime, zone: &TimeZone) -> Option<TimeZone> {
    match t {
        SunriseTime::Zoned { tz, .. } => Some(TimeZone::get(tz).unwrap_or_else(|_| zone.clone())),
        SunriseTime::Floating { .. } => Some(zone.clone()),
        _ => None,
    }
}

/// `at`, epoch seconds, written in the kind `template` is: an instant stays
/// an instant, a zoned time keeps its zone, and a floating time stays
/// floating in the reader's zone `zone`.
///
/// In the second pass of a repeated hour the value reads back as the first:
/// [`end_at`] is what writes an end.
pub(super) fn retime(template: &SunriseTime, at: i64, zone: &TimeZone) -> SunriseTime {
    let ts = to_ts(at);
    match clock_of(template, zone) {
        Some(clock) => with_civil(template, ts.to_zoned(clock).datetime()),
        None => SunriseTime::instant(ts),
    }
}

/// `civil` in the kind, and the zone, `template` has.
fn with_civil(template: &SunriseTime, civil: DateTime) -> SunriseTime {
    match template {
        SunriseTime::Zoned { tz, .. } => SunriseTime::zoned(civil, tz.clone()),
        _ => SunriseTime::floating(civil),
    }
}

/// The second passes of repeated wall-clock time that meet `[from, to)`,
/// epoch seconds, on `template`'s clock: each half open, in order. An instant
/// in one is written as a wall clock that reads back earlier, and every other
/// instant reads back as itself.
pub(super) fn second_passes(
    template: &SunriseTime,
    (from, to): (i64, i64),
    zone: &TimeZone,
) -> Vec<(i64, i64)> {
    let Some(clock) = clock_of(template, zone) else {
        return Vec::new();
    };
    clock
        .following(to_ts(from.saturating_sub(LONGEST_REPEAT_S)))
        .map(|change| (change.timestamp(), change.offset()))
        .take_while(|(at, _)| at.as_second() < to)
        .filter_map(|(at, offset)| {
            let before = clock.to_offset(at.checked_sub(SignedDuration::from_secs(1)).ok()?);
            let repeated = i64::from(before.seconds()) - i64::from(offset.seconds());
            Some((at.as_second(), at.as_second() + repeated))
        })
        .filter(|&(start, end)| start < end && from < end)
        .collect()
}

/// An item's computed end `at`, epoch seconds, in the kind `template` is, and
/// the instant that value reads back as.
///
/// An end in the second pass of a repeated hour is stored as the wall clock
/// at which that hour finishes, the first that reads after it: the item is
/// longer by at most the time repeated, never shorter and never empty.
pub(super) fn end_at(template: &SunriseTime, at: i64, zone: &TimeZone) -> (SunriseTime, i64) {
    let at = second_passes(template, (at, at.saturating_add(1)), zone)
        .first()
        .map_or(at, |&(_, finished)| finished);
    (retime(template, at, zone), at)
}

/// `t`, a wall-clock time, moved by the wall-clock distance from `from` to
/// `to`, both read on `t`'s own clock: how a drag of one event of a series
/// moves every event it reaches (`docs/08-features/planner.md` §Recurring
/// blocks). `None` for a kind with no wall clock, or off the calendar.
#[must_use]
pub fn shift_with(
    t: &SunriseTime,
    from: &SunriseTime,
    to: &SunriseTime,
    zone: &TimeZone,
) -> Option<SunriseTime> {
    let clock = clock_of(t, zone)?;
    let read = |v: &SunriseTime| match (v, t) {
        (SunriseTime::Floating { civil }, SunriseTime::Floating { .. }) => Some(*civil),
        (SunriseTime::Zoned { civil, tz }, SunriseTime::Zoned { tz: own, .. }) if tz == own => {
            Some(*civil)
        }
        _ => v
            .resolve_in(zone)
            .map(|at: Timestamp| at.to_zoned(clock.clone()).datetime()),
    };
    let moved = read(to)?.duration_since(read(from)?);
    Some(with_civil(t, read(t)?.checked_add(moved).ok()?))
}
