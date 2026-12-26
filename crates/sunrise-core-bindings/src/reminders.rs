//! What a notification schedule across the seam is asked with and answers
//! about: the clock style, and a reminder that could not be placed. The
//! schedule itself is [`crate::notifications`].

use sunrise_client_core::reminders as plan;
use sunrise_domain::ReminderKind;
use sunrise_id::EntityRef;

use crate::SunriseCore;

/// See [`sunrise_client_core::reminders::ClockStyle`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum ClockStyle {
    /// `6:30 AM`.
    H12,
    /// `06:30`.
    H24,
}

impl From<ClockStyle> for plan::ClockStyle {
    fn from(c: ClockStyle) -> Self {
        match c {
            ClockStyle::H12 => Self::H12,
            ClockStyle::H24 => Self::H24,
        }
    }
}

impl From<plan::ClockStyle> for ClockStyle {
    fn from(c: plan::ClockStyle) -> Self {
        match c {
            plan::ClockStyle::H12 => Self::H12,
            plan::ClockStyle::H24 => Self::H24,
        }
    }
}

/// See [`sunrise_domain::UnscheduledReminder`]: a reminder whose time has no
/// instant for this reader, so nothing was scheduled for it.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct UnscheduledReminderItem {
    /// What it is about.
    pub entity: EntityRef,
    /// Which source.
    pub kind: ReminderKind,
    /// Why its time has no instant, as a sentence.
    pub reason: String,
}

impl From<&sunrise_domain::UnscheduledReminder> for UnscheduledReminderItem {
    fn from(u: &sunrise_domain::UnscheduledReminder) -> Self {
        Self {
            entity: u.entity,
            kind: u.kind,
            reason: u.reason.to_string(),
        }
    }
}

#[uniffi::export]
impl SunriseCore {
    /// Whether the reader's zone is a stand-in, so times read in UTC. A
    /// client that sees it reports the OS zone through
    /// [`SunriseCore::on_time_zone_changed`].
    pub fn zone_unknown(&self) -> bool {
        self.inner.zone_unknown()
    }
}

/// The clock style for a `time_format` preference value, with
/// `locale_uses_24h` answering `"locale"`.
#[uniffi::export]
#[must_use]
pub fn clock_style(time_format: Option<String>, locale_uses_24h: bool) -> ClockStyle {
    plan::ClockStyle::from_time_format(time_format.as_deref(), locale_uses_24h).into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_clock_style_is_the_client_layers() {
        assert_eq!(clock_style(Some("h24".into()), false), ClockStyle::H24);
        assert_eq!(clock_style(None, false), ClockStyle::H12);
    }
}
