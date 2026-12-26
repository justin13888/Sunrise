//! Noticing that the day has changed under an open app.
//!
//! Today, lateness, the calendar's marker and every relative date are read
//! against the reader's planner day, and nothing in the vault changes when
//! that day ends. A client left open overnight, or woken from sleep in the
//! morning, has to be told to read everything again. This module says
//! **whether** the day turned since the client last looked and **when** it
//! will next, so the client only has to look: when its timer runs out, when
//! the machine wakes, and when the OS says the clock or the date moved.

use jiff::civil::Date;
use jiff::{Span, Timestamp};
use sunrise_core::{Core, CoreError, Query, QueryResult};

/// The day a client last drew.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DayMark {
    /// The civil date in the reader's zone: the calendar's columns.
    pub civil: Date,
    /// The planner date (`docs/02-domain/day-schedule.md` §Planner day):
    /// Today, and what counts as late. The day before `civil` from midnight
    /// to the wake time, under a schedule.
    pub planner: Date,
    /// The first instant either of them changes, epoch milliseconds.
    pub changes_at_ms: i64,
}

impl DayMark {
    /// Whether a client that last drew `self` has to read everything again
    /// now that the day is `now`.
    ///
    /// A mark whose next change merely moved, because the schedule was
    /// edited, is the same day.
    #[must_use]
    pub fn turned(&self, now: &Self) -> bool {
        (self.civil, self.planner) != (now.civil, now.planner)
    }
}

/// The day it is in `core`: by its clock, in its reader's zone, under its day
/// schedule.
///
/// # Errors
/// A failed read of the vault.
pub async fn day_mark(core: &Core) -> Result<DayMark, CoreError> {
    let at_ms = core.now_ms();
    let zone = core.reader_zone();
    let now = i64::try_from(at_ms)
        .ok()
        .and_then(|ms| Timestamp::from_millisecond(ms).ok())
        .unwrap_or(Timestamp::MAX);
    let civil = now.to_zoned(zone.clone()).date();
    let midnight = civil
        .checked_add(Span::new().days(1))
        .and_then(|next| zone.to_zoned(next.at(0, 0, 0, 0)))
        .map_or(Timestamp::MAX, |z| z.timestamp());
    let (planner, end) = match core.query(Query::DaySchedule { at_ms }).await? {
        QueryResult::DaySchedule(day) => (day.date, day.end),
        _ => (civil, midnight),
    };
    Ok(DayMark {
        civil,
        planner,
        changes_at_ms: midnight.min(end).as_millisecond(),
    })
}

#[cfg(test)]
mod tests;
