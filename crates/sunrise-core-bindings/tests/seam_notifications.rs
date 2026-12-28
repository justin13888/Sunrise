//! The notification schedule against a real vault through the seam: every kind
//! in one list, a re-plan that changes nothing, a ledger that round-trips, a
//! button that runs once, and a switch that silences its kind.

use sunrise_core_bindings::dto::{PreferenceTarget, PreferenceValue, TimeValue};
use sunrise_core_bindings::notifications::{
    DeliveredNotificationItem, NotificationPressOutcome, NotificationSchedule,
    NotificationScheduleRequest, PendingNotificationItem,
};
use sunrise_core_bindings::reminders::ClockStyle;
use sunrise_core_bindings::{CoreCommand, SunriseCore};
use sunrise_domain::{NotificationAction, NotificationKind};

mod support;
use support::{draft, open_core};

fn request(core: &SunriseCore) -> NotificationScheduleRequest {
    NotificationScheduleRequest {
        now_ms: core.now_ms(),
        authorized: true,
        focus_scope: vec![],
        pending: vec![],
        delivered: vec![],
        clock: ClockStyle::H24,
        ledger_json: None,
        network_available: true,
    }
}

fn held(s: &NotificationSchedule) -> Vec<PendingNotificationItem> {
    s.planned
        .iter()
        .map(|n| PendingNotificationItem {
            identifier: n.identifier.clone(),
            revision: Some(n.revision.clone()),
        })
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn one_call_plans_every_kind_and_reconciles_to_nothing() {
    let (_dir, core) = open_core().await;
    let asked = request(&core);
    let now = i64::try_from(asked.now_ms).unwrap();
    let at = |ms: i64| jiff::Timestamp::from_millisecond(now + ms).unwrap();
    let mut d = draft("File taxes");
    d.scheduled_at = Some(TimeValue::Instant { at: at(600_000) });
    d.due_at = Some(TimeValue::Instant {
        at: at(4 * 3_600_000),
    });
    core.submit(CoreCommand::CreateTask { draft: d })
        .await
        .unwrap();

    let first = core.schedule_notifications(asked.clone()).await.unwrap();
    for kind in [
        NotificationKind::TaskReminder,
        NotificationKind::Deadline,
        NotificationKind::EveningPlan,
    ] {
        assert!(first.planned.iter().any(|n| n.kind == kind), "{kind:?}");
    }
    assert!(first.alerts.is_empty(), "a fresh ledger adopts");
    assert_eq!(first.policy.toggles.len(), 18);
    assert!(first.policy.enabled && first.unscheduled.is_empty());

    let again = NotificationScheduleRequest {
        pending: held(&first),
        ledger_json: Some(first.ledger_json.clone()),
        ..asked.clone()
    };
    let second = core.schedule_notifications(again).await.unwrap();
    assert_eq!(second.changes.kept.len(), first.planned.len());
    assert!(second.changes.add.is_empty() && second.changes.replace.is_empty());
    assert!(second.changes.cancel.is_empty());
    assert_eq!(second.ledger_json, first.ledger_json);

    core.submit(CoreCommand::SetPreference {
        key: "notifications.deadline.enabled".into(),
        value: PreferenceValue::Bool { value: false },
        target: PreferenceTarget::Device,
    })
    .await
    .unwrap();
    let policy = core.notification_policy().await.unwrap();
    let deadline = policy
        .toggles
        .iter()
        .find(|t| t.kind == NotificationKind::Deadline)
        .unwrap();
    assert!(!deadline.enabled);
    core.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_snooze_pressed_twice_runs_once_and_clears_the_one_on_screen() {
    let (_dir, core) = open_core().await;
    let asked = request(&core);
    let now = i64::try_from(asked.now_ms).unwrap();
    let mut d = draft("File taxes");
    d.due_at = Some(TimeValue::Instant {
        at: jiff::Timestamp::from_millisecond(now + 3_601_000).unwrap(),
    });
    core.submit(CoreCommand::CreateTask { draft: d })
        .await
        .unwrap();
    let plan = core.schedule_notifications(asked.clone()).await.unwrap();
    let rang = plan
        .planned
        .iter()
        .find(|n| n.kind == NotificationKind::Deadline)
        .unwrap()
        .clone();
    let press = || {
        core.press_notification(
            asked.now_ms + 2_000,
            rang.identifier.clone(),
            rang.occurrence.clone(),
            NotificationAction::SnoozeOneHour,
        )
    };
    assert_eq!(press().await.unwrap(), NotificationPressOutcome::Done);
    assert_eq!(press().await.unwrap(), NotificationPressOutcome::Stale);

    let later = NotificationScheduleRequest {
        delivered: vec![DeliveredNotificationItem {
            identifier: rang.identifier.clone(),
            occurrence: Some(rang.occurrence.clone()),
        }],
        ..asked
    };
    let after = core.schedule_notifications(later).await.unwrap();
    assert_eq!(after.changes.clear, std::slice::from_ref(&rang.identifier));
    let moved = after
        .planned
        .iter()
        .find(|n| n.identifier == rang.identifier)
        .unwrap();
    assert_eq!(moved.fire_at_ms, now + 2_000 + 3_600_000);
    core.shutdown().await;
}
