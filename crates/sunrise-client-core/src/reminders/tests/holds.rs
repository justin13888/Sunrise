//! What moves a notification or takes it down: quiet hours, a focus session,
//! a snooze, and the clear of what is on screen.

use super::*;

// --- quiet hours and focus ----------------------------------------------

fn quiet(from: i8, to: i8) -> ResolvedPref {
    set(
        "notifications.quiet_hours.window",
        PrefValue::TimeWindow {
            start: time(from, 0, 0, 0),
            end: time(to, 0, 0, 0),
        },
    )
}

/// A held reminder says when it was due, and a re-plan inside the quiet
/// window keeps it: it is due and has not rung.
#[test]
fn a_reminder_in_quiet_hours_waits_and_says_so() {
    let mut c = Case::bare();
    c.prefs.push(quiet(6, 9));
    c.reminders = vec![task_at(1, "2026-03-02T13:00Z")];
    let before = c.fresh();
    assert_eq!(before[0].fire_at_ms, ms("2026-03-02T14:00Z"), "09:00 EST");
    assert_eq!(before[0].deferred_from_ms, Some(ms("2026-03-02T13:00Z")));
    assert_eq!(before[0].body, "Held for quiet hours · due 08:00");
    let during = c.at("2026-03-02T13:30Z");
    assert_eq!(during.fresh(), before);
}

/// What falls due during a session waits for its end, is still planned while
/// it runs, and goes out when it ends early.
#[test]
fn a_reminder_held_by_a_focus_session_goes_out_when_it_ends() {
    let mut c = Case::bare();
    c.prefs.push(off("notifications.focus_end.enabled"));
    c.reminders = vec![task_at(1, "2026-03-02T10:20Z")];
    c.sessions = vec![session(
        FocusKind::Work,
        "2026-03-02T10:00Z",
        Some("2026-03-02T11:00Z"),
    )];
    let mut ledger = NotificationLedger::new();
    let held = c.plan(&mut ledger);
    assert_eq!(held[0].fire_at_ms, ms("2026-03-02T11:00:30Z"));
    assert_eq!(held[0].body, "Held for focus · due 05:20");

    let mut c = c.at("2026-03-02T10:30Z");
    assert_eq!(c.plan(&mut ledger), held, "due, and still to ring");

    // It ends half an hour early.
    c.sessions.clear();
    let out = c.plan(&mut ledger);
    assert_eq!(out[0].fire_at_ms, ms("2026-03-02T10:30:30Z"));
    let c = c.at("2026-03-02T10:30:10Z");
    assert_eq!(c.plan(&mut ledger), out, "a re-plan does not put it off");
    let c = c.at("2026-03-02T10:31Z");
    assert!(c.plan(&mut ledger).is_empty(), "it rang once");
    let c = c.at("2026-03-02T10:32Z");
    assert!(c.plan(&mut ledger).is_empty());
}

/// An open-ended session lets go of what it holds when it ends, and four hours
/// after it began at the latest: that one is with the OS from the start.
#[test]
fn an_open_ended_session_releases_what_it_held() {
    let mut c = Case::bare();
    c.reminders = vec![
        task_at(1, "2026-03-02T10:20Z"),
        task_at(2, "2026-03-02T12:00Z"),
    ];
    c.sessions = vec![session(FocusKind::Work, "2026-03-02T10:00Z", None)];
    let mut ledger = NotificationLedger::new();
    let fires =
        |plan: &[PlannedNotification]| -> Vec<i64> { plan.iter().map(|n| n.fire_at_ms).collect() };
    let cap = ms("2026-03-02T14:00Z");
    assert_eq!(fires(&c.plan(&mut ledger)), [cap, cap]);
    let mut c = c.at("2026-03-02T11:00Z");
    c.sessions.clear();
    assert_eq!(
        fires(&c.plan(&mut ledger)),
        [ms("2026-03-02T11:00:30Z"), ms("2026-03-02T12:00Z")]
    );
}

/// The end came while the phone slept: what was held rang at the cap, and the
/// next plan does not ring it again.
#[test]
fn an_open_ended_session_that_ends_unseen_costs_no_reminder() {
    let mut c = Case::bare();
    c.reminders = vec![
        task_at(1, "2026-03-02T10:20Z"),
        task_at(2, "2026-03-03T09:00Z"),
    ];
    c.sessions = vec![session(FocusKind::Work, "2026-03-02T10:00Z", None)];
    let mut ledger = NotificationLedger::new();
    let held = c.plan(&mut ledger);
    let fires: Vec<_> = held.iter().map(|n| n.fire_at_ms).collect();
    assert_eq!(
        fires,
        [ms("2026-03-02T14:00Z"), ms("2026-03-03T09:00Z")],
        "the next day's is not this session's to hold"
    );
    let mut c = c.at("2026-03-02T15:00Z");
    c.sessions.clear();
    assert_eq!(c.plan(&mut ledger), held[1..]);
}

/// Left running for days, or synced long after it began, a session holds
/// nothing past its cap.
#[test]
fn a_session_left_running_holds_nothing_past_its_cap() {
    let mut c = Case::bare().at("2026-03-04T10:00Z");
    c.reminders = vec![
        task_at(1, "2026-03-04T10:20Z"),
        task_at(2, "2026-03-04T18:00Z"),
    ];
    c.sessions = vec![session(FocusKind::Work, "2026-03-02T10:00Z", None)];
    let fires: Vec<_> = c.fresh().iter().map(|n| n.fire_at_ms).collect();
    assert_eq!(fires, [ms("2026-03-04T10:20Z"), ms("2026-03-04T18:00Z")]);
}

/// A session another device started reaches this one after a reminder rang
/// here: it is not rung a second time when the session ends.
#[test]
fn a_session_synced_late_does_not_ring_again_what_rang() {
    let mut c = Case::bare();
    c.reminders = vec![
        task_at(1, "2026-03-02T10:20Z"),
        task_at(2, "2026-03-02T10:24Z"),
    ];
    let mut ledger = NotificationLedger::new();
    assert_eq!(c.plan(&mut ledger).len(), 2);
    let mut c = c.at("2026-03-02T10:22Z");
    c.sessions = vec![session(FocusKind::Work, "2026-03-02T10:00Z", None)];
    for _ in 0..2 {
        let held = c.plan(&mut ledger);
        let ids: Vec<_> = held.iter().filter_map(|n| n.entity).collect();
        assert_eq!(ids, [task(2)], "and only what is still to ring is held");
    }
    // One this device never had a request for has not rung here.
    c.reminders.push(task_at(3, "2026-03-02T10:21Z"));
    assert_eq!(c.plan(&mut ledger).len(), 2);
}

/// A reminder that rang before the session began is not released by its end.
#[test]
fn a_session_releases_only_what_it_held() {
    let mut c = Case::bare().at("2026-03-02T10:30Z");
    c.reminders = vec![task_at(1, "2026-03-02T10:20Z")];
    c.sessions = vec![session(FocusKind::Work, "2026-03-02T10:25Z", None)];
    let mut ledger = NotificationLedger::new();
    assert!(c.plan(&mut ledger).is_empty());
    c.sessions.clear();
    assert!(c.plan(&mut ledger).is_empty());
}

/// The `drop` rule drops in a session too, and its end brings nothing back.
#[test]
fn the_drop_rule_loses_what_a_session_holds() {
    let mut c = Case::bare();
    c.prefs.extend([
        quiet(22, 23),
        set(
            "notifications.quiet_hours.policy",
            PrefValue::Text("drop".into()),
        ),
    ]);
    c.reminders = vec![task_at(1, "2026-03-02T10:20Z")];
    c.sessions = vec![session(FocusKind::Work, "2026-03-02T10:00Z", None)];
    let mut ledger = NotificationLedger::new();
    assert!(c.plan(&mut ledger).is_empty());
    let mut c = c.at("2026-03-02T10:30Z");
    c.sessions.clear();
    assert!(c.plan(&mut ledger).is_empty());
}

/// A session announces its planned end, a break its own way, and an
/// open-ended one nothing. `+5 min` moves the end for every device.
#[test]
fn a_session_announces_its_planned_end() {
    let mut c = Case::bare();
    c.sessions = vec![session(
        FocusKind::Work,
        "2026-03-02T10:00Z",
        Some("2026-03-02T10:25Z"),
    )];
    let n = c.fresh().remove(0);
    assert_eq!(
        (n.title.as_str(), n.body.as_str()),
        (FOCUS_OVER, "Write the report")
    );
    assert_eq!(n.fire_at_ms, ms("2026-03-02T10:25Z"));
    assert_eq!(
        n.actions,
        [
            NotificationAction::AddFiveMinutes,
            NotificationAction::StartBreak
        ]
    );
    let (kind, id) = (NotificationKind::FocusEnd, n.entity);
    c.snooze(kind, id, &n.occurrence, "2026-03-02T10:30Z");
    c.reminders = vec![task_at(1, "2026-03-02T10:27Z")];
    let longer = c.fresh();
    assert_eq!(longer[0].fire_at_ms, ms("2026-03-02T10:30Z"));
    assert_eq!(
        longer[1].fire_at_ms,
        ms("2026-03-02T10:30:30Z"),
        "the added minutes hold what falls due in them"
    );

    c.reminders.clear();
    c.snoozes.clear();
    c.sessions[0].kind = FocusKind::Break;
    let n = c.fresh().remove(0);
    assert_eq!(n.title, BREAK_OVER);
    assert_eq!(n.actions[1], NotificationAction::EndSession);
    c.sessions[0].end = None;
    assert!(c.fresh().is_empty());
}

// --- snoozes ------------------------------------------------------------

/// A snooze moves its own firing and no other: a deadline moved since keeps
/// its new time.
#[test]
fn a_snooze_moves_only_the_firing_it_was_pressed_on() {
    let mut c = Case::bare();
    let due = SunriseTime::instant(ts("2026-03-02T11:00Z"));
    c.deadlines = vec![deadline(1, due.clone())];
    let rang = c.fresh();
    c.now = ts("2026-03-02T10:05Z");
    let kind = NotificationKind::Deadline;
    c.snooze(
        kind,
        Some(task(1)),
        &occurrence_token(&due),
        "2026-03-02T11:05Z",
    );
    let snoozed = c.fresh();
    assert_eq!(snoozed[0].fire_at_ms, ms("2026-03-02T11:05Z"));
    assert_eq!(snoozed[0].identifier, rang[0].identifier);
    assert_ne!(snoozed[0].occurrence, rang[0].occurrence);
    assert_eq!(
        c.cleared(&rang),
        [rang[0].identifier.clone()],
        "the one on another device's screen goes once the snooze syncs"
    );

    c.deadlines = vec![deadline(1, SunriseTime::instant(ts("2026-03-02T14:00Z")))];
    assert_eq!(c.fresh()[0].fire_at_ms, ms("2026-03-02T13:00Z"));
}

/// A snooze is a time the user picked: quiet hours do not hold it.
#[test]
fn a_snooze_is_not_held_for_quiet_hours() {
    let mut c = Case::new();
    c.prefs = vec![off(NO_BRIEF), off(NO_EVENING), quiet(22, 7)];
    let mut c = c.at("2026-03-03T03:30Z");
    c.horizon_s = 3600;
    let kind = NotificationKind::WindDown;
    c.snooze(kind, None, "2026-03-02", "2026-03-03T03:45Z");
    assert_eq!(c.kinds(), [(kind, ms("2026-03-03T03:45Z"))]);
}

// --- what is on screen --------------------------------------------------

/// Completing a task, moving it or a newer brief makes the notification on
/// screen stale; one that still stands stays, and so does everything that is
/// not this app's schedule.
#[test]
fn a_delivered_notification_is_cleared_once_it_no_longer_stands() {
    let mut c = Case::new();
    c.reminders = vec![
        task_at(1, "2026-03-02T11:00Z"),
        task_at(2, "2026-03-02T11:00Z"),
    ];
    let mut shown = c.fresh();
    shown.truncate(3);
    assert_eq!(shown[2].kind, NotificationKind::MorningBrief);
    let mut c = c.at("2026-03-02T13:00Z");
    assert!(c.cleared(&shown).is_empty(), "all three still stand");

    c.reminders.remove(0);
    assert_eq!(c.cleared(&shown), [shown[0].identifier.clone()], "done");
    c.reminders[0] = task_at(2, "2026-03-02T18:00Z");
    assert_eq!(c.cleared(&shown).len(), 2, "and the other moved");

    let c = c.at("2026-03-03T13:00Z");
    assert!(
        c.cleared(&shown).contains(&shown[2].identifier),
        "Tuesday's brief takes Monday's place"
    );
    let foreign = ["com.apple.x", "sunrise.alert.sync_stalled"].map(|id| DeliveredNotification {
        identifier: id.to_owned(),
        occurrence: None,
    });
    assert!(stale(&[], &foreign, c.now).is_empty());
}
