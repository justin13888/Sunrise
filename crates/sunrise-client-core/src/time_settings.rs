//! The time preferences every screen shares, read in one go, and the home
//! zone's clock beside the reader's while the user is away from it
//! (`docs/10-cross-cutting/time.md` §4 and §7).
//!
//! The calendar, Upcoming and Settings each need the first weekday, the home
//! zone and the length of a task with no estimate. Read separately they
//! disagree for as long as one of them has not caught up; read here, from the
//! one resolved list, they cannot.

use jiff::civil::Time;
use jiff::tz::TimeZone;
use sunrise_core::{Core, CoreError, Query, QueryResult};
use sunrise_domain::{PrefValue, ResolvedPref, SunriseTime, Weekday};

use crate::calendar::CalendarDay;
use crate::civil::instant;
use crate::preferences::resolved;

/// The preferences that say how time is drawn and counted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TimeSettings {
    /// `week_start`: the first weekday of every week a client draws.
    pub week_start: Weekday,
    /// `home_timezone`: the zone the user calls home, or `None` when they
    /// have named none.
    pub home_zone: Option<String>,
    /// `planner.default_task_duration_s`: how long a planned task with no
    /// estimate is drawn and planned for.
    pub default_task_duration_s: u32,
    /// `stale_after_days`: `0` turns staleness off.
    pub stale_after_days: u16,
    /// `search.content_language`: the language search stems for, or `None`
    /// when nothing has been chosen.
    pub content_language: Option<String>,
}

/// The settings `prefs` describe. A key `prefs` leaves out reads as the key
/// table's default.
#[must_use]
pub fn time_settings(prefs: &[ResolvedPref]) -> TimeSettings {
    let text = |key| match resolved(prefs, key) {
        Some(PrefValue::Text(s)) => Some(s),
        _ => None,
    };
    let count = |key| match resolved(prefs, key) {
        Some(PrefValue::Uint(n)) => n,
        _ => 0,
    };
    TimeSettings {
        week_start: match resolved(prefs, "week_start") {
            Some(PrefValue::Weekday(d)) => d,
            _ => Weekday::Su,
        },
        home_zone: text("home_timezone"),
        default_task_duration_s: u32::try_from(count("planner.default_task_duration_s"))
            .unwrap_or(u32::MAX),
        stale_after_days: u16::try_from(count("stale_after_days")).unwrap_or(u16::MAX),
        content_language: text("search.content_language"),
    }
}

/// [`time_settings`], read from the vault.
///
/// # Errors
/// A failed read of the vault.
pub async fn read_time_settings(core: &Core) -> Result<TimeSettings, CoreError> {
    match core.query(Query::Preferences).await? {
        QueryResult::Preferences(prefs) => Ok(time_settings(&prefs)),
        _ => Ok(time_settings(&[])),
    }
}

/// Whether a label for `value` says its time in `home` as well as in
/// `reader`.
///
/// Only for a `zoned` value, a commitment in a place, and only while the two
/// clocks disagree at that instant. A `floating` habit happens at 09:00
/// wherever the user is, so its time at home says nothing, and a date has no
/// time to say.
#[must_use]
pub fn shows_home_time(value: &SunriseTime, home: &TimeZone, reader: &TimeZone) -> bool {
    matches!(value, SunriseTime::Zoned { .. })
        && value
            .resolve_in(reader)
            .is_some_and(|at| home.to_offset(at) != reader.to_offset(at))
}

/// What the home clock says beside one hour line of a grid.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HomeHour {
    /// The hour line, 0 to 23, on the reader's clock.
    pub hour: i8,
    /// An instant for each reading the home clock has on that line over the
    /// days drawn, earliest first, epoch milliseconds: format each in the
    /// home zone. One almost always; two in a week where one of the zones
    /// changes its clocks and the other does not.
    pub at_ms: Vec<i64>,
}

/// The home clock's reading on every hour line of a grid drawing `days`.
///
/// Empty when the two clocks agree on all of `days`, which is what being at
/// home looks like whatever either zone is called. An hour the reader's clock
/// skips on a day has no instant that day and adds no reading.
#[must_use]
pub fn home_hours(days: &[CalendarDay], home: &TimeZone, reader: &TimeZone) -> Vec<HomeHour> {
    let mut away = false;
    let hours = (0..24)
        .map(|hour| {
            let mut seen: Vec<Time> = Vec::new();
            let mut at_ms = Vec::new();
            for day in days {
                let local = day.date.at(hour, 0, 0, 0);
                let Ok(at) = reader.to_zoned(local) else {
                    continue;
                };
                if at.datetime() != local {
                    continue;
                }
                let there = at.timestamp().to_zoned(home.clone()).datetime();
                away |= there != local;
                if !seen.contains(&there.time()) {
                    seen.push(there.time());
                    at_ms.push(at.timestamp().as_millisecond());
                }
            }
            HomeHour { hour, at_ms }
        })
        .collect();
    if away {
        hours
    } else {
        Vec::new()
    }
}

/// The grid's anchor after the clock or the zone has moved under it: from
/// `anchor_ms`, chosen while the clock read `then_ms` in `then_zone`, to
/// where it belongs now that it reads `now_ms` in `zone`.
///
/// A grid left on today stays on today, so an app open overnight shows the
/// new day in the morning. A grid the user turned to another date keeps that
/// date, on the new zone's calendar when the zone changed. Milliseconds no
/// timestamp holds leave the anchor where it was.
#[must_use]
pub fn follow_anchor(
    anchor_ms: i64,
    then_ms: i64,
    then_zone: &TimeZone,
    now_ms: i64,
    zone: &TimeZone,
) -> i64 {
    let civil = |ms: i64, tz: &TimeZone| Some(instant(ms).ok()?.to_zoned(tz.clone()).datetime());
    let moved = || {
        let anchor = civil(anchor_ms, then_zone)?;
        if anchor.date() == civil(then_ms, then_zone)?.date() {
            return Some(now_ms);
        }
        if then_zone == zone {
            return None;
        }
        Some(zone.to_zoned(anchor).ok()?.timestamp().as_millisecond())
    };
    moved().unwrap_or(anchor_ms)
}

#[cfg(test)]
mod tests;
