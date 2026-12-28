//! Identifiers and revisions, and the reconcile against what the OS holds.

use super::*;

/// Neither a new time nor a new title changes the identifier; each changes
/// the revision, so the request is replaced and not doubled.
#[test]
fn a_reminder_that_moved_or_was_renamed_is_replaced_under_its_identifier() {
    let mut c = Case::bare();
    c.reminders = vec![task_at(1, "2026-03-02T14:00Z")];
    let before = c.fresh();
    let held = pending_of(&before);
    assert!(reconcile(&c.fresh(), &held).is_empty());

    c.reminders[0].title = "Renew the passport".into();
    let r = reconcile(&c.fresh(), &held);
    assert_eq!(r.replace.len(), 1);
    assert_eq!(r.replace[0].title, "Renew the passport");
    assert!(r.add.is_empty() && r.cancel.is_empty());

    c.reminders = vec![task_at(1, "2026-03-02T15:00Z")];
    assert_eq!(reconcile(&c.fresh(), &held).replace.len(), 1);
}

/// What an older build scheduled goes, under any of its names; an alert and
/// another app's request stay.
#[test]
fn an_older_builds_requests_are_withdrawn_and_alerts_are_not() {
    let id = |id: &str| PendingNotification {
        identifier: id.to_owned(),
        revision: None,
    };
    let older = [
        "sunrise.notify.morning_brief",
        "sunrise.notify.wind_down",
        "sunrise.reminder.task.tsk_1.1700000000000",
    ];
    let mut pending: Vec<_> = older.map(id).to_vec();
    pending.extend(["com.apple.x", "sunrise.alert.sync_stalled"].map(id));
    let r = reconcile(&[], &pending);
    assert_eq!(r.cancel, older);
    let mut c = Case::bare();
    c.reminders = vec![task_at(1, "2026-03-02T14:00Z")];
    let plan = c.fresh();
    let unversioned = id(&plan[0].identifier);
    assert_eq!(reconcile(&plan, &[unversioned]).replace, plan);
}

/// Ties on the instant break on the identifier, so the cut at the cap is the
/// same on every run.
#[test]
fn a_plan_is_in_order_of_time_then_identifier() {
    let mut c = Case::bare();
    c.reminders = vec![
        task_at(3, "2026-03-02T14:00Z"),
        task_at(1, "2026-03-02T15:00Z"),
        task_at(2, "2026-03-02T14:00Z"),
    ];
    let order: Vec<_> = c.fresh().iter().filter_map(|n| n.entity).collect();
    assert_eq!(order, [task(2), task(3), task(1)]);
}

/// A zone change re-plans a floating reminder and a brief to their wall
/// clock in the new zone under the same identifiers (#520); one at an instant
/// keeps its revision.
#[test]
fn a_zone_change_replaces_what_is_floating_and_keeps_the_rest() {
    let nine = civil::date(2026, 3, 2).at(9, 0, 0, 0);
    let mut c = Case::new();
    c.prefs.push(off(NO_EVENING));
    c.reminders = vec![
        candidate(ReminderKind::Task, task(1), SunriseTime::floating(nine)),
        task_at(2, "2026-03-02T18:00Z"),
    ];
    let armed = c.fresh();
    assert_eq!(armed.len(), 3);
    c.zone = "America/Los_Angeles";
    let r = reconcile(&c.fresh(), &pending_of(&armed));
    assert!(r.add.is_empty() && r.cancel.is_empty(), "{r:?}");
    let moved: Vec<_> = r.replace.iter().map(|n| n.fire_at_ms).collect();
    assert_eq!(moved, [ms("2026-03-02T15:15Z"), ms("2026-03-02T17:00Z")]);
    assert_eq!(
        r.kept,
        [identifier(
            NotificationKind::TaskReminder,
            Some(task(2)),
            None
        )]
    );
}

/// A wall clock in the fold fires once, at its earlier instant; one in the
/// gap moves forward by it; planning again later on either day arms nothing.
#[test]
fn a_reminder_on_a_dst_day_fires_once_at_its_wall_clock() {
    for (date, fires, from, later) in [
        (
            civil::date(2026, 11, 1).at(1, 30, 0, 0),
            "2026-11-01T05:30Z",
            "2026-11-01T04:00Z",
            "2026-11-01T05:00Z",
        ),
        (
            civil::date(2026, 3, 8).at(2, 30, 0, 0),
            "2026-03-08T07:30Z",
            "2026-03-08T05:00Z",
            "2026-03-08T07:00Z",
        ),
    ] {
        let mut c = Case::bare().at(from);
        c.reminders = vec![
            candidate(ReminderKind::Task, task(1), SunriseTime::floating(date)),
            candidate(
                ReminderKind::Task,
                task(2),
                SunriseTime::zoned(date, "America/New_York"),
            ),
        ];
        let armed = c.fresh();
        assert_eq!(
            armed.iter().map(|n| n.fire_at_ms).collect::<Vec<_>>(),
            [ms(fires); 2]
        );
        let c = c.at(later);
        let again = reconcile(&c.fresh(), &pending_of(&armed));
        assert!(again.is_empty(), "{from}: {again:?}");
        assert_eq!(again.kept.len(), 2);
        let c = c.at(&(ts(fires) + SignedDuration::from_secs(60)).to_string());
        assert!(c.fresh().is_empty(), "the fold's second pass is no firing");
    }
}
