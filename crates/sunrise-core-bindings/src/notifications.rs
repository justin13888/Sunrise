//! Notifications across the seam (`docs/08-features/notifications.md`):
//! [`sunrise_client_core::reminders`]'s schedule, its button presses, and the
//! catalog itself as data.
//!
//! One call, [`SunriseCore::schedule_notifications`], answers for every kind:
//! what the OS should hold, what to change, what to post and what to take off
//! the screen. The other, [`SunriseCore::press_notification`], runs a button.
//! Every body here converts a record and delegates.

use sunrise_client_core::reminders as plan;
use sunrise_domain::{
    Delivery, InterruptionLevel, NotificationAction, NotificationAudience, NotificationKind,
};
use sunrise_id::EntityRef;

use crate::dto::{QuietWindow, RemovalRow, RemovedByRow, TimeValue};
use crate::reminders::{ClockStyle, UnscheduledReminderItem};
use crate::{BindingError, SunriseCore};

/// See [`sunrise_domain::NotificationKind`]: one kind of the catalog, in
/// catalog order.
#[uniffi::remote(Enum)]
pub enum NotificationKind {
    TaskReminder,
    Deadline,
    RoutineDue,
    BlockStart,
    MorningBrief,
    TriageNudge,
    EveningPlan,
    WindDown,
    FocusEnd,
    TimezoneChanged,
    WeeklyReview,
    SyncStalled,
    DevicePaired,
    DeviceRevoked,
    RecoveryCode,
    CalendarReconnect,
    SharedChange,
    PlaceArrival,
}

/// See [`sunrise_domain::InterruptionLevel`].
#[uniffi::remote(Enum)]
pub enum InterruptionLevel {
    Passive,
    Active,
    TimeSensitive,
}

/// See [`sunrise_domain::Delivery`].
#[uniffi::remote(Enum)]
pub enum Delivery {
    Scheduled,
    OnEvent,
}

/// See [`sunrise_domain::NotificationAudience`].
#[uniffi::remote(Enum)]
pub enum NotificationAudience {
    EveryDevice,
    ThisDevice,
}

/// See [`sunrise_domain::NotificationAction`].
#[uniffi::remote(Enum)]
pub enum NotificationAction {
    MarkDone,
    SnoozeOneHour,
    SnoozeTomorrow,
    SnoozeFiveMinutes,
    SnoozeFifteenMinutes,
    Defer,
    Skip,
    StartFocus,
    PlanMyDay,
    OpenTriage,
    MoveOpenToTomorrow,
    Open,
    SeeTomorrow,
    AddFiveMinutes,
    StartBreak,
    EndSession,
    ReviewTimes,
    Keep,
    StartReview,
    OpenSyncStatus,
    ReviewDevices,
    ReviewSecurity,
    Reconnect,
    OpenHereNow,
}

/// One row of the catalog, as data: what a Settings screen and a category
/// registration read.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct NotificationKindInfo {
    /// The kind.
    pub kind: NotificationKind,
    /// Its name in keys and identifiers: `morning_brief`.
    pub tag: String,
    /// The key that turns it off; absent for a security event.
    pub enabled_key: Option<String>,
    /// Whether any client sends it yet. A Settings screen shows no switch for
    /// one that is not.
    pub sent: bool,
    /// Whether it is on before its key is set.
    pub default_enabled: bool,
    /// How loud it is.
    pub level: InterruptionLevel,
    /// Scheduled ahead, or posted on an event.
    pub delivery: Delivery,
    /// Which devices show it.
    pub audience: NotificationAudience,
    /// Its buttons, in order.
    pub actions: Vec<NotificationAction>,
    /// The buttons of its other shape, in order; empty for a kind with one.
    pub other_actions: Vec<NotificationAction>,
    /// Whether an in-app focus session lets it through.
    pub passes_focus: bool,
    /// Whether quiet hours hold it.
    pub held_by_quiet_hours: bool,
}

/// Every kind of the catalog, in catalog order.
#[uniffi::export]
#[must_use]
pub fn notification_catalog() -> Vec<NotificationKindInfo> {
    NotificationKind::ALL
        .into_iter()
        .map(|kind| NotificationKindInfo {
            kind,
            tag: kind.tag().to_owned(),
            enabled_key: kind.enabled_key().map(str::to_owned),
            sent: kind.is_sent(),
            default_enabled: kind.default_enabled(),
            level: kind.level(),
            delivery: kind.delivery(),
            audience: kind.audience(),
            actions: kind.actions().to_vec(),
            other_actions: kind.other_actions().to_vec(),
            passes_focus: kind.passes_focus(),
            held_by_quiet_hours: kind.held_by_quiet_hours(),
        })
        .collect()
}

/// The identifier namespaces of the app's notifications.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct NotificationPrefixes {
    /// Everything the app hands the OS: what to withdraw when the vault it
    /// came from goes.
    pub app: String,
    /// Posted alerts; no plan cancels these.
    pub alert: String,
}

/// The identifier namespaces.
#[uniffi::export]
#[must_use]
pub fn notification_prefixes() -> NotificationPrefixes {
    NotificationPrefixes {
        app: plan::PREFIX.to_owned(),
        alert: plan::ALERT_PREFIX.to_owned(),
    }
}

/// See [`sunrise_client_core::reminders::IdentityNotice`]: the parts of a sentence that
/// the client writes from its catalog.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum IdentityNotice {
    /// `by` replaced the account identity.
    Replaced {
        /// The device's name, where it is known.
        by: Option<String>,
    },
    /// There are several replacements to choose from.
    Contested {
        /// Who made the one this device does not follow, where that is known.
        by: Option<String>,
        /// Whether that was this device.
        this_device: bool,
        /// What its list removed, by who did it. That does not count on this device.
        removed: Vec<RemovedByRow>,
        /// How `by` was removed itself, where it was.
        removal: Option<RemovalRow>,
    },
    /// `by` was removed and replaced the identity. This device did not take that.
    Refused {
        /// The device's name, where it is known.
        by: Option<String>,
        /// The other device that removed it, where that is known.
        removed_by: Option<String>,
        /// Whether the person removed it on this device.
        removed_here: bool,
        /// Whether `removed_by` was removed as well.
        remover_removed: bool,
    },
    /// This device follows what `by` made, and `by` was removed since the person chose it.
    Doubted {
        /// The device's name, where it is known.
        by: Option<String>,
        /// The other device that removed it, where that is known.
        removed_by: Option<String>,
        /// Whether `removed_by` was removed as well.
        remover_removed: bool,
    },
    /// `device` was removed and may hold the identity's secret still.
    RemovalUnfinished {
        /// The device's name, where it is known.
        device: Option<String>,
    },
}

impl From<plan::IdentityNotice> for IdentityNotice {
    fn from(n: plan::IdentityNotice) -> Self {
        match n {
            plan::IdentityNotice::Replaced { by } => Self::Replaced { by },
            plan::IdentityNotice::Contested {
                by,
                this_device,
                removed,
                removal,
            } => Self::Contested {
                by,
                this_device,
                removed: removed.iter().map(Into::into).collect(),
                removal: removal.map(Into::into),
            },
            plan::IdentityNotice::Refused {
                by,
                removed_by,
                removed_here,
                remover_removed,
            } => Self::Refused {
                by,
                removed_by,
                removed_here,
                remover_removed,
            },
            plan::IdentityNotice::Doubted {
                by,
                removed_by,
                remover_removed,
            } => Self::Doubted {
                by,
                removed_by,
                remover_removed,
            },
            plan::IdentityNotice::RemovalUnfinished { device } => {
                Self::RemovalUnfinished { device }
            }
        }
    }
}

/// See [`sunrise_client_core::reminders::PlannedNotification`].
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct PlannedNotificationItem {
    /// Stable across re-plans: what it is about, never the fire time.
    pub identifier: String,
    /// Changes when anything shown, fired on or handed back changes. Store it
    /// with the request and hand it back in [`PendingNotificationItem`].
    pub revision: String,
    /// Which kind.
    pub kind: NotificationKind,
    /// Which firing of it. Store it with the request, and hand it back in
    /// [`DeliveredNotificationItem`] and to
    /// [`SunriseCore::press_notification`].
    pub occurrence: String,
    /// The title, in English unless it is the entity's.
    pub title: String,
    /// The line under it, in English; empty when the title says everything.
    pub body: String,
    /// Where present, the title and the line are empty and the client writes them.
    pub notice: Option<IdentityNotice>,
    /// The task, block, session or device it is about.
    pub entity: Option<EntityRef>,
    /// A name it carries: a device's nickname, a zone.
    pub subject: Option<String>,
    /// A number it carries: the triage queue's length.
    pub count: Option<u32>,
    /// What a tap opens.
    pub link: String,
    /// Its buttons, in order.
    pub actions: Vec<NotificationAction>,
    /// How loud.
    pub level: InterruptionLevel,
    /// The absolute instant to fire at, epoch ms. Arm a trigger that stays at
    /// this instant across a zone change (a calendar trigger whose components
    /// carry their zone); a floating reminder follows the zone by re-planning.
    pub fire_at_ms: i64,
    /// When focus or quiet hours moved it, the instant it was due.
    pub deferred_from_ms: Option<i64>,
}

impl From<plan::PlannedNotification> for PlannedNotificationItem {
    fn from(n: plan::PlannedNotification) -> Self {
        Self {
            identifier: n.identifier,
            revision: n.revision,
            kind: n.kind,
            occurrence: n.occurrence,
            title: n.title,
            body: n.body,
            notice: n.notice.map(IdentityNotice::from),
            entity: n.entity,
            subject: n.subject,
            count: n.count,
            link: n.link,
            actions: n.actions,
            level: n.level,
            fire_at_ms: n.fire_at_ms,
            deferred_from_ms: n.deferred_from_ms,
        }
    }
}

/// See [`sunrise_client_core::reminders::PendingNotification`]: a request the
/// OS holds, read back.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct PendingNotificationItem {
    /// Its identifier.
    pub identifier: String,
    /// The revision it was scheduled with; absent is always replaced.
    pub revision: Option<String>,
}

/// See [`sunrise_client_core::reminders::DeliveredNotification`]: a
/// notification still on screen, read back.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct DeliveredNotificationItem {
    /// Its identifier.
    pub identifier: String,
    /// The occurrence it was scheduled with; absent never stands.
    pub occurrence: Option<String>,
}

/// See [`sunrise_client_core::reminders::Changes`].
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct NotificationChanges {
    /// Not held yet: schedule each.
    pub add: Vec<PlannedNotificationItem>,
    /// Held with another revision: schedule each again, replacing it.
    pub replace: Vec<PlannedNotificationItem>,
    /// Ours and no longer wanted: withdraw each pending request.
    pub cancel: Vec<String>,
    /// Held and right: leave alone.
    pub kept: Vec<String>,
    /// On screen and no longer true: remove each delivered notification.
    pub clear: Vec<String>,
}

impl From<plan::Changes> for NotificationChanges {
    fn from(c: plan::Changes) -> Self {
        Self {
            add: c.add.into_iter().map(Into::into).collect(),
            replace: c.replace.into_iter().map(Into::into).collect(),
            cancel: c.cancel,
            kept: c.kept,
            clear: c.clear,
        }
    }
}

/// One kind's switch, resolved for this device.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct NotificationToggle {
    /// The kind.
    pub kind: NotificationKind,
    /// Whether it is on. A security event always is.
    pub enabled: bool,
}

/// See [`sunrise_client_core::reminders::NotificationPolicy`]: this device's
/// notification preferences, read off the core's `Preferences`.
#[derive(Debug, Clone, uniffi::Record)]
pub struct NotificationPolicyItem {
    /// `notifications.enabled`: whether this device reminds at all.
    pub enabled: bool,
    /// Every kind in catalog order, with whether it is on.
    pub toggles: Vec<NotificationToggle>,
    /// `notifications.task_reminder.lead_s`.
    pub task_lead_s: u32,
    /// The quiet window; absent means never quiet.
    pub quiet_hours: Option<QuietWindow>,
}

impl From<&plan::NotificationPolicy> for NotificationPolicyItem {
    fn from(p: &plan::NotificationPolicy) -> Self {
        Self {
            enabled: p.enabled,
            toggles: NotificationKind::ALL
                .into_iter()
                .map(|kind| NotificationToggle {
                    kind,
                    enabled: p.is_on(kind),
                })
                .collect(),
            task_lead_s: p.reminders.default_lead_s,
            quiet_hours: p.reminders.quiet_hours.as_ref().map(|q| QuietWindow {
                start: q.start,
                end: q.end,
                policy: q.policy,
            }),
        }
    }
}

/// See [`sunrise_client_core::reminders::ScheduleRequest`]: what the client
/// knows and the vault does not.
#[derive(Debug, Clone, uniffi::Record)]
pub struct NotificationScheduleRequest {
    /// "Now", from the core's clock (epoch ms).
    pub now_ms: u64,
    /// Whether the OS lets the app notify.
    pub authorized: bool,
    /// The streams the Focus filter in force picked; empty for none.
    pub focus_scope: Vec<EntityRef>,
    /// What the OS holds, every one of the app's.
    pub pending: Vec<PendingNotificationItem>,
    /// What is on screen, every one of the app's.
    pub delivered: Vec<DeliveredNotificationItem>,
    /// How times are written.
    pub clock: ClockStyle,
    /// What the last call returned as `ledger_json`; absent the first time.
    pub ledger_json: Option<String>,
    /// Whether the OS says there is a network, for the sync-stalled rule.
    pub network_available: bool,
}

/// See [`sunrise_client_core::reminders::Schedule`]: one re-plan's answer.
#[derive(Debug, Clone, uniffi::Record)]
pub struct NotificationSchedule {
    /// What the OS should hold, every scheduled kind, earliest first.
    pub planned: Vec<PlannedNotificationItem>,
    /// What to change to make it so.
    pub changes: NotificationChanges,
    /// Alerts to post now, each once, never cancelled.
    pub alerts: Vec<PlannedNotificationItem>,
    /// The preferences the plan was made under.
    pub policy: NotificationPolicyItem,
    /// The ledger after this plan: keep it on this device once the alerts are
    /// posted, and pass it to the next call.
    pub ledger_json: String,
    /// Reminders that could not be placed, each with why.
    pub unscheduled: Vec<UnscheduledReminderItem>,
    /// The reader's zone is a stand-in: report the OS zone
    /// ([`SunriseCore::on_time_zone_changed`]) and schedule again.
    pub zone_unknown: bool,
    /// The account removed this device: nothing is planned, and the client
    /// posts nothing of its own that names a task.
    pub device_removed: bool,
}

/// See [`sunrise_client_core::reminders::PressOutcome`].
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum NotificationPressOutcome {
    /// The notification stands, and what the button does in the vault is
    /// done. What it opens is the client's to open.
    Done,
    /// The notification no longer stands: do nothing.
    Stale,
    /// Complete this task as the lists do, so that it can be undone.
    CompleteTask {
        /// The task.
        task: EntityRef,
    },
    /// The reminder is put off, and its task has to move with it: defer this
    /// task as the lists do, so that it can be undone.
    MoveTask {
        /// The task.
        task: EntityRef,
        /// Its new plan, for `DeferTaskTo`.
        to: TimeValue,
    },
    /// Skip this occurrence with `SkipRoutineOccurrence`, as the routines
    /// screen does, so that it can be undone.
    SkipOccurrence {
        /// The routine.
        routine: EntityRef,
        /// The occurrence's key.
        occurrence_key: String,
        /// The routine's title, for the undo label.
        title: String,
        /// When the occurrence was due, for the undo label.
        at: jiff::Timestamp,
    },
}

#[uniffi::export(async_runtime = "tokio")]
impl SunriseCore {
    /// Re-plan this device's notifications, every kind, and say what the OS
    /// must change. Call it on every change batch, every clock or zone change
    /// and every Focus change: an unchanged plan comes back with nothing to
    /// do. See [`sunrise_client_core::reminders::schedule`].
    pub async fn schedule_notifications(
        &self,
        request: NotificationScheduleRequest,
    ) -> Result<NotificationSchedule, BindingError> {
        let s = plan::schedule(
            &self.inner,
            plan::ScheduleRequest {
                now_ms: request.now_ms,
                authorized: request.authorized,
                focus_scope: sunrise_client_core::focus::scope(request.focus_scope),
                pending: request
                    .pending
                    .into_iter()
                    .map(|p| plan::PendingNotification {
                        identifier: p.identifier,
                        revision: p.revision,
                    })
                    .collect(),
                delivered: request
                    .delivered
                    .into_iter()
                    .map(|d| plan::DeliveredNotification {
                        identifier: d.identifier,
                        occurrence: d.occurrence,
                    })
                    .collect(),
                clock: request.clock.into(),
                ledger: plan::NotificationLedger::from_json(request.ledger_json.as_deref()),
                network_available: request.network_available,
            },
        )
        .await?;
        Ok(NotificationSchedule {
            planned: s.planned.into_iter().map(Into::into).collect(),
            changes: s.changes.into(),
            alerts: s.alerts.into_iter().map(Into::into).collect(),
            policy: (&s.policy).into(),
            ledger_json: s.ledger.to_json(),
            unscheduled: s.unscheduled.iter().map(Into::into).collect(),
            zone_unknown: s.zone_unknown,
            device_removed: s.device_removed,
        })
    }

    /// Run the button `action` of the notification scheduled as `identifier`
    /// and `occurrence`, once: a press on one that no longer stands is
    /// [`NotificationPressOutcome::Stale`] and changes nothing. A snooze
    /// counts from `now_ms`. See [`sunrise_client_core::reminders::press`].
    pub async fn press_notification(
        &self,
        now_ms: u64,
        identifier: String,
        occurrence: String,
        action: NotificationAction,
    ) -> Result<NotificationPressOutcome, BindingError> {
        let press = plan::Press {
            identifier,
            occurrence,
            action,
        };
        Ok(match plan::press(&self.inner, now_ms, &press).await? {
            plan::PressOutcome::Done => NotificationPressOutcome::Done,
            plan::PressOutcome::Stale => NotificationPressOutcome::Stale,
            plan::PressOutcome::CompleteTask(task) => {
                NotificationPressOutcome::CompleteTask { task }
            }
            plan::PressOutcome::MoveTask(task, to) => NotificationPressOutcome::MoveTask {
                task,
                to: (&to).into(),
            },
            plan::PressOutcome::SkipOccurrence {
                routine,
                key,
                title,
                at,
            } => NotificationPressOutcome::SkipOccurrence {
                routine,
                occurrence_key: key.as_str().to_owned(),
                title,
                at,
            },
        })
    }

    /// This device's notification preferences, for a Settings screen.
    pub async fn notification_policy(&self) -> Result<NotificationPolicyItem, BindingError> {
        Ok((&plan::read_policy(&self.inner).await?).into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_catalog_crosses_in_catalog_order_with_its_rules() {
        let all = notification_catalog();
        assert_eq!(all.len(), 18);
        assert_eq!(all[0].kind, NotificationKind::TaskReminder);
        let paired = all
            .iter()
            .find(|k| k.kind == NotificationKind::DevicePaired)
            .unwrap();
        assert_eq!(paired.enabled_key, None);
        assert_eq!(paired.audience, NotificationAudience::EveryDevice);
        assert!(paired.passes_focus && !paired.held_by_quiet_hours);
        let tz = all.iter().find(|k| k.tag == "timezone_changed").unwrap();
        assert!(!tz.default_enabled);
        assert_eq!(tz.delivery, Delivery::OnEvent);
        let p = notification_prefixes();
        assert!(p.alert.starts_with(&p.app) && p.alert != p.app);
        let unsent: Vec<_> = all.iter().filter(|k| !k.sent).map(|k| k.kind).collect();
        assert_eq!(unsent, [NotificationKind::CalendarReconnect]);
    }
}
