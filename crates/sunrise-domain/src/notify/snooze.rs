//! How far a "not now" pushes, and the snoozes every device of the account
//! reads (`docs/08-features/notifications.md` §Snooze).
//!
//! A [`Snooze`] is an entry of the vault's preferences, one register per
//! notification, so pressing it on one device moves that notification on all of
//! them and a build that does not know the key keeps it. A task reminder's
//! moves the task's plan too, where it rings again after the task was to start.
//! Where each span lands is `sunrise_client_core`'s.

use crate::notify_catalog::NotificationKind;
use crate::preferences::{pref_spec, PrefValue};
use crate::time::SunriseTime;
use crate::unknown::CborValue;
use std::collections::BTreeMap;
use sunrise_id::{EntityKind, EntityRef};

/// How far a "not now" pushes something out.
///
/// They are an enum
/// rather than a number of milliseconds because two of them are **civil**
/// decisions, not durations: "tomorrow" is a date, and a client adding
/// 86,400,000 ms gets it wrong twice a year — an hour early or an hour late
/// across a DST boundary, on exactly the reminders someone was relying on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SnoozeSpan {
    /// One hour from now. A real duration, and the only one of the three
    /// that is.
    OneHour,
    /// The same wall-clock time tomorrow.
    Tomorrow,
    /// The same wall-clock time next week.
    NextWeek,
}

/// The map-valued preference the snoozes are entries of.
pub const SNOOZED_PREFIX: &str = "notifications.snoozed";

/// Which notification a snooze is for: a kind, and the entity it is about,
/// if it is about one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SnoozeKey {
    /// The kind.
    pub kind: NotificationKind,
    /// What it is about: `None` for a kind about a day.
    pub entity: Option<EntityRef>,
}

/// A notification moved to another instant.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Snooze {
    /// Which firing of it was moved ([`occurrence_token`], or a date): a
    /// deadline that changes, or the next night's wind-down, is not snoozed.
    pub of: String,
    /// When it fires instead, epoch ms.
    pub until_ms: i64,
}

/// What a snoozable kind is about.
enum Subject {
    Day,
    Entity(EntityKind),
}

/// What `kind` is about, or `None` for one that is not snoozed here.
const fn subject(kind: NotificationKind) -> Option<Subject> {
    match kind {
        NotificationKind::TaskReminder
        | NotificationKind::Deadline
        | NotificationKind::RoutineDue => Some(Subject::Entity(EntityKind::Task)),
        NotificationKind::BlockStart => Some(Subject::Entity(EntityKind::Block)),
        NotificationKind::FocusEnd => Some(Subject::Entity(EntityKind::FocusSession)),
        NotificationKind::WindDown | NotificationKind::WeeklyReview => Some(Subject::Day),
        _ => None,
    }
}

impl SnoozeKey {
    /// Its preference key, `notifications.snoozed.<kind>[-<entity>]`.
    #[must_use]
    pub fn key(&self) -> String {
        match self.entity {
            Some(e) => format!("{SNOOZED_PREFIX}.{}-{e}", self.kind.tag()),
            None => format!("{SNOOZED_PREFIX}.{}", self.kind.tag()),
        }
    }

    /// The notification a preference key names, or `None` when it names none
    /// this build snoozes.
    #[must_use]
    pub fn parse_key(key: &str) -> Option<Self> {
        let tail = key.strip_prefix(SNOOZED_PREFIX)?.strip_prefix('.')?;
        let (tag, entity) = match tail.split_once('-') {
            Some((tag, entity)) => (tag, Some(entity)),
            None => (tail, None),
        };
        let kind = NotificationKind::from_tag(tag)?;
        let entity = match (subject(kind)?, entity) {
            (Subject::Entity(of), Some(text)) => Some(EntityRef::parse(text, of).ok()?),
            (Subject::Day, None) => None,
            _ => return None,
        };
        let read = Self { kind, entity };
        // Exactly the spelling `key` writes, so one notification has one key.
        (read.key() == key).then_some(read)
    }
}

/// Every snooze the vault's preference `values` hold. One this build cannot
/// read is left where it is and not returned.
#[must_use]
pub fn snoozes(values: &BTreeMap<String, CborValue>) -> BTreeMap<SnoozeKey, Snooze> {
    values
        .iter()
        .filter_map(|(key, value)| {
            let entry = SnoozeKey::parse_key(key)?;
            match pref_spec(key)?.ty.decode(value)? {
                PrefValue::Snooze { of, until_ms } => Some((entry, Snooze { of, until_ms })),
                _ => None,
            }
        })
        .collect()
}

/// Which firing of a notification a stored time is: the same on every device
/// and in every zone, and different once the time is changed.
#[must_use]
pub fn occurrence_token(at: &SunriseTime) -> String {
    match at {
        SunriseTime::Instant { at } => at.as_millisecond().to_string(),
        SunriseTime::Zoned { civil, tz } => format!("{civil}[{tz}]"),
        SunriseTime::Floating { civil } => civil.to_string(),
        SunriseTime::AllDay { date } => date.to_string(),
        SunriseTime::Unknown { kind, .. } => format!("{kind}?"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::preferences::{is_pref_key, PrefScope};
    use jiff::civil::date;

    fn task(n: u8) -> EntityRef {
        EntityRef::new(EntityKind::Task, [n; 16])
    }

    #[test]
    fn a_key_names_one_notification_and_reads_back() {
        for (kind, entity) in [
            (NotificationKind::TaskReminder, Some(task(1))),
            (NotificationKind::Deadline, Some(task(1))),
            (NotificationKind::RoutineDue, Some(task(2))),
            (
                NotificationKind::BlockStart,
                Some(EntityRef::new(EntityKind::Block, [3; 16])),
            ),
            (
                NotificationKind::FocusEnd,
                Some(EntityRef::new(EntityKind::FocusSession, [4; 16])),
            ),
            (NotificationKind::WindDown, None),
            (NotificationKind::WeeklyReview, None),
        ] {
            let k = SnoozeKey { kind, entity };
            assert!(is_pref_key(&k.key()), "{}", k.key());
            assert_eq!(SnoozeKey::parse_key(&k.key()), Some(k));
            assert_eq!(pref_spec(&k.key()).unwrap().scope, PrefScope::Vault);
        }
        for bad in [
            "notifications.snoozed",
            "notifications.snoozed.deadline",
            "notifications.snoozed.wind_down-x",
            "notifications.snoozed.task_reminder",
            "notifications.snoozed.morning_brief",
            "notifications.snoozed.nothing",
            "notifications.snoozed.deadline-tsk_x",
        ] {
            assert_eq!(SnoozeKey::parse_key(bad), None, "{bad}");
        }
    }

    #[test]
    fn a_snooze_round_trips_and_an_unreadable_one_is_skipped() {
        let k = SnoozeKey {
            kind: NotificationKind::Deadline,
            entity: Some(task(1)),
        };
        let value = PrefValue::Snooze {
            of: "2026-03-04".into(),
            until_ms: 1_772_000_000_000,
        };
        let mut values = BTreeMap::from([(k.key(), value.encode())]);
        values.insert(
            "notifications.snoozed.wind_down".into(),
            CborValue(ciborium::value::Value::Bool(true)),
        );
        values.insert("week_start".into(), PrefValue::Text("MO".into()).encode());
        assert_eq!(
            snoozes(&values),
            BTreeMap::from([(
                k,
                Snooze {
                    of: "2026-03-04".into(),
                    until_ms: 1_772_000_000_000
                }
            )])
        );
    }

    #[test]
    fn a_token_is_the_time_as_it_is_stored() {
        let civil = date(2026, 3, 4).at(9, 0, 0, 0);
        let tokens = [
            occurrence_token(&SunriseTime::floating(civil)),
            occurrence_token(&SunriseTime::floating(date(2026, 3, 5).at(9, 0, 0, 0))),
            occurrence_token(&SunriseTime::Zoned {
                civil,
                tz: "Europe/Berlin".into(),
            }),
            occurrence_token(&SunriseTime::AllDay {
                date: date(2026, 3, 4),
            }),
            occurrence_token(&SunriseTime::instant(
                jiff::Timestamp::from_millisecond(5).unwrap(),
            )),
        ];
        assert_eq!(
            tokens,
            [
                "2026-03-04T09:00:00",
                "2026-03-05T09:00:00",
                "2026-03-04T09:00:00[Europe/Berlin]",
                "2026-03-04",
                "5",
            ]
        );
    }
}
