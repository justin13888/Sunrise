//! Where a time is drawn down a day's column, and what time a place on it is.
//!
//! A column is ruled by the **clock**: 24 equal hours from midnight, whatever
//! the day. So 9:00 is at the same height on every day of a week, beside the
//! gutter's one label for it, and an item is beside the label of the time it
//! says. Elapsed time cannot do that: on the day the clocks go forward nine
//! hours after midnight is 10:00, and every item after the change sat an hour
//! off its label.
//!
//! Two hours a year do not fit such a column, and each has one rule:
//!
//! * **Skipped** (the clocks go forward). Its rows are drawn and stay empty:
//!   an item that ends at the change stops above them, and one that starts at
//!   the change starts below. The whole gap is one moment, so whatever is
//!   dropped in it lands on the change.
//! * **Repeated** (the clocks go back). Both passes are drawn in the hour's one
//!   set of rows. An item runs from the time it starts to the latest the clock
//!   reaches before it ends, and items in different passes share the width
//!   ([`super::place_spans`]). A place in the hour is its first pass, as a
//!   wall clock written there resolves (`docs/10-cross-cutting/time.md` §3),
//!   except where the drag says otherwise: a moved item stays on its side of
//!   the change, and an end is never put before its start.

use jiff::civil::{Date, Time};
use jiff::tz::{AmbiguousOffset, Offset, TimeZone};
use jiff::{Span, Timestamp};

use super::GridRange;
use crate::civil::{instant, CivilError};

/// How long a column is: 24 hours on the clock.
const DAY_CLOCK_MS: i64 = 86_400_000;

/// A stretch of a day's column, each end a time on the clock in milliseconds
/// from midnight, from `0` to 24 hours. `9:00` is `32_400_000` on every day.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClockSpan {
    /// The upper end.
    pub top_ms: i64,
    /// The lower end, never above `top_ms`.
    pub bottom_ms: i64,
}

/// Where `range` is drawn on the column covering `day`, clamped to it.
///
/// From the time its start reads down to the latest the clock reaches before
/// its end: past a repeated hour that is not always the time the end reads.
///
/// # Errors
/// [`CivilError::OutOfRange`] for milliseconds no timestamp holds.
pub fn clock_span(
    range: GridRange,
    day: GridRange,
    reader: &TimeZone,
) -> Result<ClockSpan, CivilError> {
    let date = date_of(day.start_ms, reader)?;
    let start_ms = range.start_ms.max(day.start_ms);
    let end_ms = range.end_ms.min(day.end_ms);
    let top_ms = clock_at(start_ms, date, reader)?.clamp(0, DAY_CLOCK_MS);
    let bottom_ms = latest_reached(start_ms, end_ms, date, reader)?;
    Ok(ClockSpan {
        top_ms,
        bottom_ms: bottom_ms.clamp(top_ms, DAY_CLOCK_MS),
    })
}

/// What the clocks do to a stretch of a column.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClockChangeKind {
    /// They go forward over it: no moment of the day reads these times.
    Skipped,
    /// They go back over it: two moments of the day read each of these times.
    Repeated,
}

/// A stretch of a column the clocks skip or repeat, for the client to mark.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClockChange {
    /// Which.
    pub kind: ClockChangeKind,
    /// The times on the clock it covers.
    pub clock: ClockSpan,
}

/// The stretches of the column covering `day` that the clocks skip or repeat:
/// none, on all but two days a year.
///
/// # Errors
/// [`CivilError::OutOfRange`] for milliseconds no timestamp holds.
pub fn clock_changes(day: GridRange, reader: &TimeZone) -> Result<Vec<ClockChange>, CivilError> {
    let date = date_of(day.start_ms, reader)?;
    let mut changes = Vec::new();
    // From the moment before midnight, so a change at midnight is on the day
    // it opens.
    for at_ms in changes_between(day.start_ms - 1, day.end_ms, reader)? {
        let before = clock_before(at_ms, date, reader)?;
        let after = clock_at(at_ms, date, reader)?;
        let kind = if after > before {
            ClockChangeKind::Skipped
        } else {
            ClockChangeKind::Repeated
        };
        let clock = ClockSpan {
            top_ms: before.min(after).clamp(0, DAY_CLOCK_MS),
            bottom_ms: before.max(after).clamp(0, DAY_CLOCK_MS),
        };
        if clock.top_ms < clock.bottom_ms {
            changes.push(ClockChange { kind, clock });
        }
    }
    Ok(changes)
}

/// `clock_ms` snapped to the nearest `minutes` step of the clock, half a step
/// rounding up.
///
/// On the clock rather than the timeline, so every zone and every day snaps to
/// :00 and :15. `docs/07-clients/interaction-patterns.md` §Drag-and-drop UX
/// tokens sets the default at 15 minutes and the choices at
/// {5, 10, 15, 30, 60}; a step under one minute is one minute.
#[must_use]
pub fn snap(clock_ms: i64, minutes: i64) -> i64 {
    let step = step_ms(minutes);
    let up = if clock_ms.rem_euclid(step) >= step / 2 {
        step
    } else {
        0
    };
    clock_ms.div_euclid(step) * step + up
}

/// The block a drag from `from_ms` to `to_ms` down the column of the day
/// starting at `day_start_ms` draws, both times on the clock.
///
/// Both ends snapped, in order, and never shorter than one step: a flick that
/// snapped to one slot becomes one slot long rather than nothing, and so does
/// one drawn inside a skipped hour.
///
/// # Errors
/// [`CivilError`] for a time off the end of the calendar.
pub fn drawn_range(
    from_ms: i64,
    to_ms: i64,
    minutes: i64,
    day_start_ms: i64,
    reader: &TimeZone,
) -> Result<GridRange, CivilError> {
    let date = date_of(day_start_ms, reader)?;
    let (a, b) = (snap(from_ms, minutes), snap(to_ms, minutes));
    let top = a.min(b);
    let bottom = a.max(b).max(top + step_ms(minutes));
    let start_ms = moment(top, date, Pass::First, reader)?;
    let end_ms = moment(bottom, date, Pass::After(start_ms), reader)?;
    Ok(GridRange {
        start_ms,
        end_ms: if end_ms > start_ms {
            end_ms
        } else {
            start_ms.saturating_add(step_ms(minutes))
        },
    })
}

/// When a task dropped at `clock_ms` down the column of the day starting at
/// `day_start_ms` starts: the snapped drop point.
///
/// # Errors
/// [`CivilError`] for a time off the end of the calendar.
pub fn dropped_start(
    clock_ms: i64,
    minutes: i64,
    day_start_ms: i64,
    reader: &TimeZone,
) -> Result<i64, CivilError> {
    let date = date_of(day_start_ms, reader)?;
    moment(snap(clock_ms, minutes), date, Pass::First, reader)
}

/// Which end of a block a drag holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DragMode {
    /// Both ends: the block keeps its length and changes when it is.
    Move,
    /// The end only: the block keeps its start and changes its length.
    ResizeEnd,
}

/// The moment the edge a drag holds is over, after dragging `item` by
/// `delta_ms` of clock down the column of the day starting at `day_start_ms`:
/// its start for a move, its end for a resize.
///
/// The edge starts from where it is drawn and lands on the snapped time under
/// it, so a block dragged to the 9:00 line starts at 9:00 on every day. An
/// edge let go on the time it started from has not moved, whichever pass of a
/// repeated hour that was in.
///
/// # Errors
/// [`CivilError`] for a time off the end of the calendar.
pub fn dragged_edge(
    mode: DragMode,
    item: GridRange,
    delta_ms: i64,
    minutes: i64,
    day_start_ms: i64,
    reader: &TimeZone,
) -> Result<i64, CivilError> {
    let date = date_of(day_start_ms, reader)?;
    let (held_ms, drawn, pass) = match mode {
        DragMode::Move => (
            item.start_ms,
            clock_at(item.start_ms, date, reader)?,
            Pass::SideOf(item.start_ms),
        ),
        DragMode::ResizeEnd => (
            item.end_ms,
            latest_reached(item.start_ms, item.end_ms, date, reader)?,
            Pass::After(item.start_ms),
        ),
    };
    let target = snap(drawn.saturating_add(delta_ms), minutes);
    if target == drawn {
        return Ok(held_ms);
    }
    moment(target, date, pass, reader)
}

/// Which of the two moments a time in a repeated hour names.
#[derive(Debug, Clone, Copy)]
enum Pass {
    /// The earlier.
    First,
    /// The one on the same side of the change as this moment.
    SideOf(i64),
    /// The earliest after this moment.
    After(i64),
}

/// The moment the clock reads `clock_ms` past midnight on `date`. A time the
/// clocks skip is the moment they change.
fn moment(clock_ms: i64, date: Date, pass: Pass, reader: &TimeZone) -> Result<i64, CivilError> {
    let out_of_range = || CivilError::OutOfRange { ms: clock_ms };
    let local = date
        .to_datetime(Time::midnight())
        .checked_add(Span::new().milliseconds(clock_ms))
        .map_err(|_| out_of_range())?;
    let at = |offset: Offset| {
        offset
            .to_timestamp(local)
            .map(Timestamp::as_millisecond)
            .map_err(|_| out_of_range())
    };
    match reader.to_ambiguous_timestamp(local).offset() {
        AmbiguousOffset::Unambiguous { offset } => at(offset),
        // Read with the clock not yet changed, a skipped time is at or just
        // after the change.
        AmbiguousOffset::Gap { before, .. } => last_change(at(before)?, reader),
        AmbiguousOffset::Fold { before, after } => {
            let (first, second) = (at(before)?, at(after)?);
            let is_second = match pass {
                Pass::First => false,
                Pass::SideOf(held_ms) => held_ms >= last_change(second, reader)?,
                Pass::After(start_ms) => first <= start_ms,
            };
            Ok(if is_second { second } else { first })
        }
    }
}

/// The latest the clock reaches from `start_ms` until just before `end_ms`,
/// from midnight on `date`. The time `end_ms` reads, but for a range that runs
/// into a repeated hour, whose clock had been further before it went back.
fn latest_reached(
    start_ms: i64,
    end_ms: i64,
    date: Date,
    reader: &TimeZone,
) -> Result<i64, CivilError> {
    if end_ms <= start_ms {
        return clock_at(start_ms, date, reader);
    }
    changes_between(start_ms, end_ms, reader)?
        .into_iter()
        .chain([end_ms])
        .try_fold(i64::MIN, |latest, at_ms| {
            Ok(latest.max(clock_before(at_ms, date, reader)?))
        })
}

/// What the clock reads at `ms`, from midnight on `date`: negative on the day
/// before, past 24 hours on the day after.
fn clock_at(ms: i64, date: Date, reader: &TimeZone) -> Result<i64, CivilError> {
    let local = instant(ms)?.to_zoned(reader.clone()).datetime();
    let from_midnight = date.to_datetime(Time::midnight()).duration_until(local);
    i64::try_from(from_midnight.as_millis()).map_err(|_| CivilError::OutOfRange { ms })
}

/// What the clock has reached as `ms` arrives: midnight is the end of the day
/// before, and a change of the clocks is the time they change at.
fn clock_before(ms: i64, date: Date, reader: &TimeZone) -> Result<i64, CivilError> {
    Ok(clock_at(ms.saturating_sub(1), date, reader)? + 1)
}

/// The moments strictly between `from_ms` and `to_ms` at which `reader`'s
/// clocks change, in order.
fn changes_between(from_ms: i64, to_ms: i64, reader: &TimeZone) -> Result<Vec<i64>, CivilError> {
    Ok(reader
        .following(instant(from_ms)?)
        .map(|change| change.timestamp().as_millisecond())
        .take_while(|at_ms| *at_ms < to_ms)
        .collect())
}

/// The last change of `reader`'s clocks at or before `ms`, or `ms` in a zone
/// that has had none.
fn last_change(ms: i64, reader: &TimeZone) -> Result<i64, CivilError> {
    Ok(reader
        .preceding(instant(ms.saturating_add(1))?)
        .next()
        .map_or(ms, |change| change.timestamp().as_millisecond()))
}

/// The date of the day that starts at `day_start_ms`.
fn date_of(day_start_ms: i64, reader: &TimeZone) -> Result<Date, CivilError> {
    Ok(instant(day_start_ms)?.to_zoned(reader.clone()).date())
}

/// A snap step of `minutes`, at least one minute, in milliseconds.
const fn step_ms(minutes: i64) -> i64 {
    let minutes = if minutes < 1 { 1 } else { minutes };
    minutes.saturating_mul(60_000)
}

#[cfg(test)]
mod tests;
