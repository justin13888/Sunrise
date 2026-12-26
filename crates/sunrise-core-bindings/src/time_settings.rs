//! The time preferences, the home clock and the turn of the day across the
//! seam: [`sunrise_client_core::time_settings`] and
//! [`sunrise_client_core::day_turn`], mirrored. None of it is computed here.
//!
//! A setting is written with the existing `CoreCommand::SetPreference` and
//! `ClearPreference`, the vault as target.
//!
//! `tz` and `home` are IANA zone names; an unknown one is
//! [`BindingError::BadTime`], never UTC (ADR-0066 §3).

use sunrise_client_core::{day_turn, time_settings as settings};
use sunrise_domain::{SunriseTime, Weekday};

use crate::calendar::CalendarDayBounds;
use crate::dto::TimeValue;
use crate::editing::zone;
use crate::{BindingError, SunriseCore};

/// See [`sunrise_client_core::time_settings::TimeSettings`].
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct TimeSettingsItem {
    /// `week_start`: the first weekday of every week drawn.
    pub week_start: Weekday,
    /// `home_timezone`: the zone the user calls home; absent when they have
    /// named none.
    pub home_zone: Option<String>,
    /// `planner.default_task_duration_s`: how long a planned task with no
    /// estimate is drawn for.
    pub default_task_duration_s: u32,
    /// `stale_after_days`: `0` turns staleness off.
    pub stale_after_days: u16,
    /// `search.content_language`: absent when nothing has been chosen.
    pub content_language: Option<String>,
}

impl From<settings::TimeSettings> for TimeSettingsItem {
    fn from(s: settings::TimeSettings) -> Self {
        Self {
            week_start: s.week_start,
            home_zone: s.home_zone,
            default_task_duration_s: s.default_task_duration_s,
            stale_after_days: s.stale_after_days,
            content_language: s.content_language,
        }
    }
}

/// The settings of a vault nothing has been changed in: what a screen draws
/// with until it has read the vault's own.
#[uniffi::export]
#[must_use]
pub fn default_time_settings() -> TimeSettingsItem {
    settings::time_settings(&[]).into()
}

/// See [`sunrise_client_core::time_settings::HomeHour`].
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct HomeHourItem {
    /// The hour line, 0 to 23, on the reader's clock.
    pub hour: i8,
    /// An instant for each reading the home clock has on it, epoch
    /// milliseconds: format each in the home zone.
    pub at_ms: Vec<i64>,
}

/// The home clock's reading on every hour line of a grid drawing `days`;
/// empty when the reader's clock agrees with it on all of them.
#[uniffi::export]
pub fn home_hours(
    days: Vec<CalendarDayBounds>,
    home: String,
    tz: String,
) -> Result<Vec<HomeHourItem>, BindingError> {
    let days: Vec<_> = days.into_iter().map(Into::into).collect();
    Ok(settings::home_hours(&days, &zone(&home)?, &zone(&tz)?)
        .into_iter()
        .map(|h| HomeHourItem {
            hour: h.hour,
            at_ms: h.at_ms,
        })
        .collect())
}

/// Whether a label for `value` says its time in `home` too: a `zoned` value,
/// while the two clocks disagree at that instant.
#[uniffi::export]
pub fn shows_home_time(value: TimeValue, home: String, tz: String) -> Result<bool, BindingError> {
    Ok(settings::shows_home_time(
        &SunriseTime::from(value),
        &zone(&home)?,
        &zone(&tz)?,
    ))
}

/// A grid's anchor after the clock or the zone moved under it: today stays
/// today, and any other date stays that date. See
/// [`sunrise_client_core::time_settings::follow_anchor`].
#[uniffi::export]
pub fn follow_calendar_anchor(
    anchor_ms: i64,
    then_ms: i64,
    then_tz: String,
    now_ms: i64,
    tz: String,
) -> Result<i64, BindingError> {
    Ok(settings::follow_anchor(
        anchor_ms,
        then_ms,
        &zone(&then_tz)?,
        now_ms,
        &zone(&tz)?,
    ))
}

/// See [`sunrise_client_core::day_turn::DayMark`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Record)]
pub struct DayMarkItem {
    /// The civil date in the reader's zone.
    pub civil: jiff::civil::Date,
    /// The planner date.
    pub planner: jiff::civil::Date,
    /// When either next changes, epoch milliseconds.
    pub changes_at_ms: i64,
}

impl From<DayMarkItem> for day_turn::DayMark {
    fn from(m: DayMarkItem) -> Self {
        Self {
            civil: m.civil,
            planner: m.planner,
            changes_at_ms: m.changes_at_ms,
        }
    }
}

impl From<day_turn::DayMark> for DayMarkItem {
    fn from(m: day_turn::DayMark) -> Self {
        Self {
            civil: m.civil,
            planner: m.planner,
            changes_at_ms: m.changes_at_ms,
        }
    }
}

/// Whether a client that last drew the day `last` has to read everything
/// again now that it is `now`.
#[uniffi::export]
#[must_use]
pub fn day_turned(last: DayMarkItem, now: DayMarkItem) -> bool {
    day_turn::DayMark::from(last).turned(&now.into())
}

#[uniffi::export(async_runtime = "tokio")]
impl SunriseCore {
    /// The time preferences, resolved together.
    ///
    /// # Errors
    ///
    /// [`BindingError::Core`] when the vault cannot be read.
    pub async fn time_settings(&self) -> Result<TimeSettingsItem, BindingError> {
        Ok(settings::read_time_settings(self.core()).await?.into())
    }

    /// The day it is in this vault and when it next changes. Compare two
    /// with [`day_turned`].
    ///
    /// # Errors
    ///
    /// [`BindingError::Core`] when the vault cannot be read.
    pub async fn day_mark(&self) -> Result<DayMarkItem, BindingError> {
        Ok(day_turn::day_mark(self.core()).await?.into())
    }
}
