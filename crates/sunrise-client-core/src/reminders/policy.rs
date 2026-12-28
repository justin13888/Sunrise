//! The notification preferences, read off the core's `Preferences`
//! (`docs/08-features/notifications.md` §Preference keys, #489).
//!
//! Every one is a key in the core's key table, resolved there (this device's
//! overlay, then the vault, then the default), so this module reads them from
//! [`sunrise_core::Query::Preferences`] and nothing is kept beside the vault.

use std::collections::BTreeMap;

use jiff::civil;
use sunrise_domain::{
    NotificationKind, PrefValue, QuietHours, QuietHoursPolicy, ReminderSettings, ResolvedPref,
    Weekday,
};

use crate::preferences::resolved as value;

/// What this device's notifications are allowed to do, from its preferences.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotificationPolicy {
    /// `notifications.enabled`: this device's own switch. Off means nothing
    /// is handed to the OS but security alerts, and anything held is
    /// withdrawn.
    pub enabled: bool,
    /// Each toggleable kind's `.enabled`.
    pub kinds: BTreeMap<NotificationKind, bool>,
    /// Lead times and quiet hours.
    pub reminders: ReminderSettings,
    /// `notifications.deadline.lead_s`.
    pub deadline_lead_s: u32,
    /// `notifications.morning_brief.offset_s`: after wake.
    pub morning_offset_s: i32,
    /// `notifications.evening_plan.offset_s`: before sleep.
    pub evening_offset_s: i32,
    /// `notifications.wind_down.lead_s`: before sleep.
    pub wind_down_lead_s: u32,
    /// `review.cadence`: when the weekly review is due.
    pub cadence: Option<(Weekday, civil::Time)>,
}

impl NotificationPolicy {
    /// Whether `kind` is on. A security event always is.
    #[must_use]
    pub fn is_on(&self, kind: NotificationKind) -> bool {
        kind.is_security()
            || self
                .kinds
                .get(&kind)
                .copied()
                .unwrap_or_else(|| kind.default_enabled())
    }

    /// The same, with every kind on: what a notification already delivered is
    /// looked up under, whichever switch was turned since.
    #[must_use]
    pub(super) fn with_every_kind(mut self) -> Self {
        for on in self.kinds.values_mut() {
            *on = true;
        }
        self
    }
}

fn flag(prefs: &[ResolvedPref], key: &str, default: bool) -> bool {
    match value(prefs, key) {
        Some(PrefValue::Bool(b)) => b,
        _ => default,
    }
}

fn uint(prefs: &[ResolvedPref], key: &str, default: u32) -> u32 {
    match value(prefs, key) {
        Some(PrefValue::Uint(v)) => u32::try_from(v).unwrap_or(u32::MAX),
        _ => default,
    }
}

fn offset(prefs: &[ResolvedPref], key: &str, default: i32) -> i32 {
    match value(prefs, key) {
        Some(PrefValue::Int(v)) => i32::try_from(v.clamp(-86_400, 86_400)).unwrap_or(default),
        _ => default,
    }
}

/// The policy `prefs` describe, with the key table's defaults for anything
/// unset.
///
/// **Quiet hours.** `notifications.quiet_hours.window` absent means never
/// quiet. The key table refuses a window whose start equals its end, so one
/// never reaches the planner.
#[must_use]
pub fn notification_policy(prefs: &[ResolvedPref]) -> NotificationPolicy {
    let policy = match value(prefs, "notifications.quiet_hours.policy") {
        Some(PrefValue::Text(p)) if p == "drop" => QuietHoursPolicy::Drop,
        _ => QuietHoursPolicy::Queue,
    };
    let quiet_hours = match value(prefs, "notifications.quiet_hours.window") {
        Some(PrefValue::TimeWindow { start, end }) if start != end => {
            Some(QuietHours { start, end, policy })
        }
        _ => None,
    };
    let defaults = ReminderSettings::default();
    let morning_offset_s = offset(
        prefs,
        "notifications.morning_brief.offset_s",
        defaults.morning_offset_s,
    );
    NotificationPolicy {
        enabled: flag(prefs, "notifications.enabled", true),
        kinds: NotificationKind::ALL
            .into_iter()
            .filter_map(|k| Some((k, flag(prefs, k.enabled_key()?, k.default_enabled()))))
            .collect(),
        reminders: ReminderSettings {
            default_lead_s: uint(
                prefs,
                "notifications.task_reminder.lead_s",
                defaults.default_lead_s,
            ),
            block_lead_s: uint(
                prefs,
                "notifications.block_start.lead_s",
                defaults.block_lead_s,
            ),
            morning_offset_s,
            quiet_hours,
        },
        deadline_lead_s: uint(prefs, "notifications.deadline.lead_s", 3600),
        morning_offset_s,
        evening_offset_s: offset(prefs, "notifications.evening_plan.offset_s", 7200),
        wind_down_lead_s: uint(prefs, "notifications.wind_down.lead_s", 3600),
        cadence: match value(prefs, "review.cadence") {
            Some(PrefValue::Cadence { day, at }) => Some((day, at)),
            _ => None,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sunrise_domain::{PrefScope, PrefSource, BLOCK_DEFAULT_LEAD_S};

    fn set(key: &'static str, value: PrefValue) -> ResolvedPref {
        ResolvedPref {
            key,
            scope: PrefScope::Device,
            value: Some(value),
            source: PrefSource::Overlay,
            vault_set: false,
        }
    }

    fn time(s: &str) -> civil::Time {
        s.parse().unwrap()
    }

    #[test]
    fn a_fresh_install_is_on_and_fires_at_the_scheduled_time() {
        let p = notification_policy(&[]);
        assert!(p.enabled);
        assert_eq!(
            p.reminders.default_lead_s, 0,
            "the spec's default lead time"
        );
        assert_eq!(p.reminders.block_lead_s, BLOCK_DEFAULT_LEAD_S);
        assert!(p.reminders.quiet_hours.is_none(), "no window, never quiet");
        for kind in NotificationKind::ALL {
            assert_eq!(p.is_on(kind), kind.default_enabled(), "{kind:?}");
        }
    }

    #[test]
    fn the_quiet_window_and_its_policy_are_carried_through() {
        let prefs = [
            set(
                "notifications.quiet_hours.window",
                PrefValue::TimeWindow {
                    start: time("22:30"),
                    end: time("07:00"),
                },
            ),
            set(
                "notifications.quiet_hours.policy",
                PrefValue::Text("drop".into()),
            ),
        ];
        let q = notification_policy(&prefs).reminders.quiet_hours.unwrap();
        assert_eq!((q.start, q.end), (time("22:30"), time("07:00")));
        assert_eq!(q.policy, QuietHoursPolicy::Drop);
        let queue = notification_policy(&prefs[..1]).reminders.quiet_hours;
        assert_eq!(
            queue.unwrap().policy,
            QuietHoursPolicy::Queue,
            "the spec's default policy is queue"
        );
    }

    /// Every timing key reaches the plan; `block_start.lead_s` did not
    /// (#1484).
    #[test]
    fn every_timing_key_is_read() {
        let p = notification_policy(&[
            set("notifications.task_reminder.lead_s", PrefValue::Uint(900)),
            set("notifications.block_start.lead_s", PrefValue::Uint(300)),
            set("notifications.deadline.lead_s", PrefValue::Uint(60)),
            set("notifications.morning_brief.offset_s", PrefValue::Int(-60)),
            set("notifications.evening_plan.offset_s", PrefValue::Int(120)),
            set("notifications.wind_down.lead_s", PrefValue::Uint(30)),
            set(
                "review.cadence",
                PrefValue::Cadence {
                    day: Weekday::Su,
                    at: time("18:00"),
                },
            ),
        ]);
        assert_eq!(
            (p.reminders.default_lead_s, p.reminders.block_lead_s),
            (900, 300)
        );
        assert_eq!((p.deadline_lead_s, p.wind_down_lead_s), (60, 30));
        assert_eq!((p.morning_offset_s, p.evening_offset_s), (-60, 120));
        assert_eq!(p.cadence, Some((Weekday::Su, time("18:00"))));
    }

    #[test]
    fn the_master_switch_and_each_kind_are_read() {
        let p = notification_policy(&[
            set("notifications.enabled", PrefValue::Bool(false)),
            set("notifications.block_start.enabled", PrefValue::Bool(false)),
        ]);
        assert!(!p.enabled);
        assert!(p.is_on(NotificationKind::TaskReminder));
        assert!(!p.is_on(NotificationKind::BlockStart));
        assert!(p.is_on(NotificationKind::DeviceRevoked), "always on");
        assert!(p.with_every_kind().is_on(NotificationKind::BlockStart));
    }
}
