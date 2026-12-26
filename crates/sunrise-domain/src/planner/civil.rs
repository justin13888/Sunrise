//! A solved instant written as the wall-clock time an item stores, on the
//! nights a clock changes (`docs/10-cross-cutting/time.md` §3, #1541, #1544).
//!
//! A `Zoned` or `Floating` value holds its wall clock alone, and a wall clock
//! that a fall-back night repeats reads as its first pass. An instant in the
//! second pass therefore has no value that reads back as it.

use super::{to_ts, Edge};
use crate::time::SunriseTime;
use jiff::civil::DateTime;
use jiff::tz::{AmbiguousOffset, TimeZone};
use jiff::Timestamp;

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

/// The second passes of repeated wall-clock time that hold an instant of
/// `[from, to]`, epoch seconds, on `template`'s clock: each half open, in
/// order. An instant in one is written as a wall clock that reads back
/// earlier, and every other instant reads back as itself.
///
/// `to` is one of the instants: an item may end where a search window does,
/// and a pass that starts there makes that end read back earlier.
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
        .map(|change| change.timestamp())
        .take_while(|at| at.as_second() <= to)
        .filter_map(|at| {
            // Read as a stored value is, not from the offsets either side of
            // the change, so a pass here is one a value cannot say.
            let civil = at.to_zoned(clock.clone()).datetime();
            match clock.to_ambiguous_timestamp(civil).offset() {
                AmbiguousOffset::Fold { before, after } => {
                    let repeated = i64::from(before.seconds()) - i64::from(after.seconds());
                    Some((at.as_second(), at.as_second() + repeated))
                }
                _ => None,
            }
        })
        .filter(|&(_, end)| from < end)
        .collect()
}

/// An item's computed end `at`, epoch seconds, in the kind `template` is, and
/// the instant that value reads back as.
///
/// An end in the second pass of a repeated hour is stored as the wall clock
/// at which that hour finishes, the first that reads after it: the item is
/// longer by at most the time repeated, never shorter and never empty.
pub(super) fn end_at(template: &SunriseTime, at: i64, zone: &TimeZone) -> (SunriseTime, i64) {
    let at = second_passes(template, (at, at), zone)
        .first()
        .map_or(at, |&(_, finished)| finished);
    (retime(template, at, zone), at)
}

/// What stores an item's end picked at `at`: `value`, the wall clock `at` has,
/// or where `at` is in the second pass of a repeated hour, the wall clock at
/// which that hour finishes. It is `end_at`'s rule, for the clients' forms and
/// grids, which pick to the millisecond. A value with no wall clock is itself.
#[must_use]
pub fn stored_end(value: &SunriseTime, at: Timestamp, zone: &TimeZone) -> SunriseTime {
    let s = at.as_millisecond().div_euclid(1000);
    match second_passes(value, (s, s), zone).first() {
        Some(&(_, finished)) => retime(value, finished, zone),
        None => value.clone(),
    }
}

/// A resized `edge` dragged to `to`, epoch seconds, in the kind `template` is,
/// and the instant that value reads back as.
///
/// An end follows [`end_at`]. A start in the second pass of a repeated hour is
/// written as it is and reads as the first. Either way the item is no shorter
/// than it was dragged to.
pub(super) fn edge_at(
    edge: Edge,
    template: &SunriseTime,
    to: i64,
    zone: &TimeZone,
) -> (SunriseTime, i64) {
    if edge == Edge::End {
        return end_at(template, to, zone);
    }
    let start = retime(template, to, zone);
    let at = start.resolve_in(zone).map_or(to, Timestamp::as_second);
    (start, at)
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
