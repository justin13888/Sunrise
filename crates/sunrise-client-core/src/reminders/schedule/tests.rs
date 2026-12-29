//! The whole re-plan against a vault.

use super::*;
use crate::reminders::{press, Press, PressOutcome, FOCUS_NOTE};
use std::sync::Arc;
use sunrise_core::{Command, CoreConfig, Unlock};
use sunrise_domain::{
    NotificationAction as Action, PrefTarget, PrefValue, SnoozeSpan, StreamDraft, SunriseTime,
    TaskDraft,
};

/// 2026-06-01T12:00:00Z.
const NOW: u64 = 1_780_315_200_000;

fn now() -> u64 {
    NOW
}

async fn vault(dir: &std::path::Path) -> Core {
    vault_in(dir, "America/Toronto").await
}

/// The vault in `dir`, on a device in `zone`.
async fn vault_in(dir: &std::path::Path, zone: &str) -> Core {
    Core::open(
        CoreConfig::with_clock(
            dir.to_path_buf(),
            "test",
            Arc::new(crate::host::HostClock::new(now, zone)),
            Arc::new(sunrise_core::SystemRng),
        ),
        Unlock::DevicePaired {
            root: sunrise_crypto::keys::VaultRootKey::from_bytes([4; 32]),
            paired: None,
        },
    )
    .await
    .unwrap()
}

async fn task_in(core: &Core, name: &str, minutes: i64) -> (EntityRef, EntityRef) {
    task_led(core, name, minutes, 0).await
}

/// A task `minutes` from [`NOW`], reminded of `lead` minutes before.
async fn task_led(core: &Core, name: &str, minutes: i64, lead: i64) -> (EntityRef, EntityRef) {
    let stream = core
        .submit(Command::CreateStream(StreamDraft {
            name: name.into(),
            ..StreamDraft::default()
        }))
        .await
        .unwrap()
        .entity;
    let at =
        jiff::Timestamp::from_millisecond(i64::try_from(NOW).unwrap() + minutes * 60_000).unwrap();
    let task = core
        .submit(Command::CreateTask(TaskDraft {
            title: format!("{name} task"),
            stream_id: Some(stream),
            planned_at: Some(SunriseTime::instant(at)),
            reminder_lead_s: (lead > 0).then(|| u32::try_from(lead * 60).unwrap()),
            ..TaskDraft::default()
        }))
        .await
        .unwrap()
        .entity;
    (stream, task)
}

fn request(pending: Vec<PendingNotification>) -> ScheduleRequest {
    ScheduleRequest {
        now_ms: NOW,
        authorized: true,
        focus_scope: None,
        pending,
        delivered: Vec::new(),
        clock: ClockStyle::H24,
        ledger: NotificationLedger::new(),
        network_available: true,
    }
}

fn held(s: &Schedule) -> Vec<PendingNotification> {
    s.planned
        .iter()
        .map(|n| PendingNotification {
            identifier: n.identifier.clone(),
            revision: Some(n.revision.clone()),
        })
        .collect()
}

/// What `s` planned of the kinds that are about a task.
fn about_tasks(s: &Schedule) -> Vec<&PlannedNotification> {
    s.planned.iter().filter(|n| n.entity.is_some()).collect()
}

async fn set(core: &Core, key: &str, value: PrefValue, target: PrefTarget) {
    core.submit(Command::SetPreference {
        key: key.into(),
        value,
        target,
    })
    .await
    .unwrap();
}

async fn plan(core: &Core) -> Schedule {
    schedule(core, request(Vec::new())).await.unwrap()
}

async fn later(core: &Core, now_ms: u64) -> Schedule {
    let req = ScheduleRequest {
        now_ms,
        ..request(Vec::new())
    };
    schedule(core, req).await.unwrap()
}

fn at(ms: u64) -> i64 {
    i64::try_from(ms).unwrap()
}

/// Press `action` on `n`, `now_ms` being when.
async fn pressed(
    core: &Core,
    now_ms: u64,
    n: &PlannedNotification,
    action: Action,
) -> PressOutcome {
    let p = Press {
        identifier: n.identifier.clone(),
        occurrence: n.occurrence.clone(),
        action,
    };
    press(core, now_ms, &p).await.unwrap()
}

/// The whole loop against a vault: plan, hold, re-plan to nothing, mute a
/// stream under a Focus, and go quiet when the switch or the OS says so.
#[tokio::test]
async fn a_vaults_reminders_are_planned_muted_and_withdrawn() {
    let dir = tempfile::tempdir().unwrap();
    let core = vault(dir.path()).await;
    let (work, _) = task_in(&core, "Work", 10).await;
    let (_, home_task) = task_in(&core, "Home", 20).await;

    let first = plan(&core).await;
    assert_eq!(about_tasks(&first).len(), 2);
    assert_eq!(first.changes.add.len(), first.planned.len());
    assert!(!first.zone_unknown);
    assert!(first.alerts.is_empty() && first.ledger.initialized);
    assert_eq!(first.ledger.last_zone.as_deref(), Some("America/Toronto"));

    let again = schedule(&core, request(held(&first))).await.unwrap();
    assert!(again.changes.is_empty(), "{:?}", again.changes);

    let focused = ScheduleRequest {
        focus_scope: crate::focus::scope([work]),
        ..request(held(&first))
    };
    let focused = schedule(&core, focused).await.unwrap();
    assert_eq!(about_tasks(&focused).len(), 1);
    assert_eq!(
        focused.changes.cancel,
        [format!("sunrise.notify.task_reminder.{home_task}")],
        "a muted reminder is withdrawn, not merely not added"
    );

    let refused = ScheduleRequest {
        authorized: false,
        ..request(held(&first))
    };
    let refused = schedule(&core, refused).await.unwrap();
    assert!(refused.planned.is_empty());
    assert_eq!(refused.changes.cancel.len(), first.planned.len());

    let off = PrefValue::Bool(false);
    set(&core, "notifications.enabled", off, PrefTarget::Device).await;
    let off = schedule(&core, request(held(&first))).await.unwrap();
    assert!(off.planned.is_empty() && !off.policy.enabled);
    assert_eq!(off.changes.cancel.len(), first.planned.len());
    core.shutdown().await;
}

/// The soonest fill the OS limit, whatever their kind, and the alerts the OS
/// still holds are counted in it.
#[tokio::test]
async fn the_soonest_fill_the_limit() {
    let dir = tempfile::tempdir().unwrap();
    let core = vault(dir.path()).await;
    let (_, far) = task_in(&core, "Far", 40 * 24 * 60).await;
    let (_, near) = task_in(&core, "Near", 20 * 24 * 60).await;
    let s = plan(&core).await;
    assert_eq!(s.planned.len(), MAX_SCHEDULED, "a month of briefs fills it");
    let entities: Vec<_> = about_tasks(&s).iter().filter_map(|n| n.entity).collect();
    assert_eq!(entities, [near], "and {far} is past what fits");
    assert!(s
        .planned
        .windows(2)
        .all(|w| w[0].fire_at_ms <= w[1].fire_at_ms));

    let alert = PendingNotification {
        identifier: "sunrise.alert.sync_stalled".into(),
        revision: None,
    };
    let fewer = schedule(&core, request(vec![alert])).await.unwrap();
    assert_eq!(fewer.planned.len(), MAX_SCHEDULED - 1);
    assert!(fewer.changes.cancel.is_empty());

    for kind in ["morning_brief", "evening_plan"] {
        let key = format!("notifications.{kind}.enabled");
        set(&core, &key, PrefValue::Bool(false), PrefTarget::Device).await;
    }
    let wide = plan(&core).await;
    let entities: Vec<_> = wide.planned.iter().filter_map(|n| n.entity).collect();
    assert_eq!(entities, [near, far], "with room, the window grows");
    core.shutdown().await;
}

/// A task dropped, as `sunrise drop` and the triage sheet do, or deleted has
/// its reminder and its deadline withdrawn, whether they wait or are on screen.
/// Both are read from the vault, so every device does the same.
#[tokio::test]
async fn a_dropped_or_deleted_task_reminds_no_more() {
    let dir = tempfile::tempdir().unwrap();
    let core = vault(dir.path()).await;
    let (_, dropped) = task_in(&core, "Dropped", 10).await;
    let (_, deleted) = task_in(&core, "Deleted", 20).await;
    for id in [dropped, deleted] {
        let due = jiff::Timestamp::from_millisecond(at(NOW) + 3 * 3_600_000).unwrap();
        let patch = sunrise_domain::TaskPatch {
            hard_due_at: Some(Some(SunriseTime::instant(due))),
            ..Default::default()
        };
        core.submit(Command::UpdateTask { id, patch })
            .await
            .unwrap();
    }
    let first = plan(&core).await;
    let mut gone: Vec<String> = about_tasks(&first)
        .iter()
        .map(|n| n.identifier.clone())
        .collect();
    assert_eq!(gone.len(), 4, "a reminder and a deadline each");
    let delivered = about_tasks(&first)
        .iter()
        .map(|n| DeliveredNotification {
            identifier: n.identifier.clone(),
            occurrence: Some(n.occurrence.clone()),
        })
        .collect();

    core.submit(Command::Triage {
        ids: vec![dropped],
        action: sunrise_domain::TriageAction::Drop { reason: None },
    })
    .await
    .unwrap();
    core.submit(Command::DeleteTask(deleted)).await.unwrap();
    let after = ScheduleRequest {
        delivered,
        ..request(held(&first))
    };
    let mut after = schedule(&core, after).await.unwrap();
    assert!(about_tasks(&after).is_empty());
    gone.sort();
    after.changes.cancel.sort();
    after.changes.clear.sort();
    assert_eq!(after.changes.cancel, gone);
    assert_eq!(after.changes.clear, gone);
    core.shutdown().await;
}

/// Once a sleep time is set the plan carries a wind-down an hour before it,
/// and a zone change re-plans it to the same wall clock in the new zone under
/// the same identifier.
#[tokio::test]
async fn a_sleep_time_plans_a_wind_down_that_follows_the_zone() {
    let dir = tempfile::tempdir().unwrap();
    let core = vault(dir.path()).await;
    let wind_down = |s: &Schedule| {
        s.planned
            .iter()
            .find(|n| n.kind == NotificationKind::WindDown)
            .cloned()
    };
    assert_eq!(wind_down(&plan(&core).await), None);
    let night = PrefValue::DayWindow {
        wake: jiff::civil::time(7, 0, 0, 0),
        sleep: jiff::civil::time(23, 0, 0, 0),
    };
    set(&core, "day_schedule.weekday.MO", night, PrefTarget::Vault).await;
    // 2026-06-01 is a Monday: 23:00 EDT in Toronto is 03:00Z the next day.
    let w = wind_down(&plan(&core).await).unwrap();
    assert_eq!(w.fire_at_ms, 1_780_365_600_000, "22:00 EDT");
    core.on_time_zone_changed("America/Vancouver").unwrap();
    let moved = wind_down(&plan(&core).await).unwrap();
    assert_eq!(moved.identifier, w.identifier);
    assert_eq!(moved.fire_at_ms, 1_780_376_400_000, "22:00 PDT");
    core.shutdown().await;
}

/// A focus session in the vault holds a reminder, and ending it early lets
/// the reminder go, the ledger carrying what was held from plan to plan.
#[tokio::test]
async fn a_running_session_holds_reminders_until_it_ends() {
    let dir = tempfile::tempdir().unwrap();
    let core = vault(dir.path()).await;
    let (_, task) = task_in(&core, "Work", 10).await;
    let session = core
        .submit(Command::StartFocus(sunrise_core::FocusStartDraft {
            task_id: task,
            kind: sunrise_domain::FocusKind::Work,
            length: sunrise_domain::SessionLength::OnePomodoro,
            energy: None,
        }))
        .await
        .unwrap()
        .entity;
    let first = plan(&core).await;
    let reminder = about_tasks(&first)
        .into_iter()
        .find(|n| n.kind == NotificationKind::TaskReminder)
        .unwrap()
        .clone();
    assert_eq!(reminder.fire_at_ms, at(NOW) + 25 * 60_000 + 30_000);
    assert!(reminder.body.starts_with(FOCUS_NOTE), "{}", reminder.body);
    let end = first
        .planned
        .iter()
        .find(|n| n.kind == NotificationKind::FocusEnd)
        .unwrap();
    assert_eq!(end.fire_at_ms, at(NOW) + 25 * 60_000);

    core.submit(Command::EndFocus {
        session,
        actual_focused_ms: None,
        completed_task: false,
    })
    .await
    .unwrap();
    let now_ms = NOW + 15 * 60_000;
    let after = ScheduleRequest {
        now_ms,
        ledger: first.ledger.clone(),
        ..request(held(&first))
    };
    let after = schedule(&core, after).await.unwrap();
    let released = about_tasks(&after)[0];
    assert_eq!(released.identifier, reminder.identifier);
    assert_eq!(released.fire_at_ms, at(now_ms) + 30_000);
    assert!(after.changes.cancel.contains(&end.identifier));
    core.shutdown().await;
}

/// The vault's triage queue reaches the morning brief: a task past its hard
/// deadline is counted in the brief's line.
#[tokio::test]
async fn the_triage_queue_is_folded_into_the_morning_brief() {
    let dir = tempfile::tempdir().unwrap();
    let core = vault(dir.path()).await;
    let past = jiff::Timestamp::from_millisecond(at(NOW) - 86_400_000).unwrap();
    core.submit(Command::CreateTask(TaskDraft {
        title: "Renew passport".into(),
        hard_due_at: Some(SunriseTime::instant(past)),
        ..TaskDraft::default()
    }))
    .await
    .unwrap();
    let s = plan(&core).await;
    let brief = &s.planned[0];
    assert_eq!(brief.kind, NotificationKind::MorningBrief);
    assert_eq!(brief.count, Some(1));
    assert_eq!(brief.body, "1 task needs a decision");
    core.shutdown().await;
}

/// A snooze is written to the vault, so every device moves the notification;
/// the same press again finds nothing to do.
#[tokio::test]
async fn a_snooze_pressed_twice_moves_the_notification_once() {
    let dir = tempfile::tempdir().unwrap();
    let core = vault(dir.path()).await;
    let due = jiff::Timestamp::from_millisecond(at(NOW) + 60 * 60_000).unwrap();
    let id = core
        .submit(Command::CreateTask(TaskDraft {
            title: "File taxes".into(),
            hard_due_at: Some(SunriseTime::instant(due)),
            ..TaskDraft::default()
        }))
        .await
        .unwrap()
        .entity;
    let rang = about_tasks(&plan(&core).await)[0].clone();
    assert_eq!(
        (rang.kind, rang.fire_at_ms),
        (NotificationKind::Deadline, at(NOW))
    );

    let press_at = NOW + 60_000;
    let hour = Action::SnoozeOneHour;
    assert_eq!(
        pressed(&core, press_at, &rang, hour).await,
        PressOutcome::Done
    );
    let request = ScheduleRequest {
        now_ms: press_at,
        delivered: vec![DeliveredNotification {
            identifier: rang.identifier.clone(),
            occurrence: Some(rang.occurrence.clone()),
        }],
        ..request(Vec::new())
    };
    let s = schedule(&core, request).await.unwrap();
    let again = about_tasks(&s)[0].clone();
    assert_eq!(again.fire_at_ms, at(press_at) + 60 * 60_000);
    assert_eq!(s.changes.clear, std::slice::from_ref(&rang.identifier));
    assert_eq!(
        pressed(&core, press_at, &rang, hour).await,
        PressOutcome::Stale
    );
    // The snoozed one can be snoozed in its turn.
    let next = press_at + 60 * 60_000;
    assert_eq!(pressed(&core, next, &again, hour).await, PressOutcome::Done);
    let s = later(&core, next).await;
    assert_eq!(about_tasks(&s)[0].fire_at_ms, at(next) + 60 * 60_000);

    // Mark Done on the one on screen now is the client's to run, so that it can
    // be undone, and after that no button does anything.
    let rings = s.planned.iter().find(|n| n.entity == Some(id)).unwrap();
    let done = Action::MarkDone;
    assert_eq!(
        pressed(&core, next, rings, done).await,
        PressOutcome::CompleteTask(id)
    );
    core.submit(Command::CompleteTask(id)).await.unwrap();
    assert_eq!(pressed(&core, next, rings, done).await, PressOutcome::Stale);
    core.shutdown().await;
}

/// A task reminder's snooze is a move of the task's plan, the client's to
/// make; a time since changed makes it stale.
#[tokio::test]
async fn a_task_reminders_snooze_is_handed_back() {
    let dir = tempfile::tempdir().unwrap();
    let core = vault(dir.path()).await;
    let (_, task) = task_in(&core, "Work", 0).await;
    let rang = about_tasks(&plan(&core).await)[0].clone();
    assert_eq!(
        pressed(&core, NOW, &rang, Action::SnoozeTomorrow).await,
        PressOutcome::SnoozeTask(task, SnoozeSpan::Tomorrow)
    );
    core.submit(Command::DeferTaskTo {
        id: task,
        to: SunriseTime::instant(jiff::Timestamp::from_millisecond(at(NOW) + 1).unwrap()),
    })
    .await
    .unwrap();
    assert_eq!(
        pressed(&core, NOW, &rang, Action::SnoozeTomorrow).await,
        PressOutcome::Stale
    );
    core.shutdown().await;
}

/// "Snooze until tomorrow" on a task that is on tomorrow's date or later moves
/// nothing, so a reminder that rings the day before does not offer it.
#[tokio::test]
async fn tomorrows_task_is_not_offered_a_snooze_until_tomorrow() {
    const DAY: i64 = 24 * 60;
    let dir = tempfile::tempdir().unwrap();
    let core = vault(dir.path()).await;
    let without = [Action::MarkDone, Action::SnoozeOneHour];
    let with = [
        Action::MarkDone,
        Action::SnoozeOneHour,
        Action::SnoozeTomorrow,
    ];
    // It is 08:00 in Toronto; each task, in minutes from then, with its lead.
    for (name, minutes, lead, offered) in [
        ("a day before", DAY + 60, DAY, &without[..]),
        ("two days before", 2 * DAY + 60, 2 * DAY, &without[..]),
        ("before midnight", 16 * 60 + 5, 10, &without[..]),
        ("after midnight", 16 * 60 + 15, 10, &with[..]),
        ("the same day", 120, 60, &with[..]),
    ] {
        let (_, task) = task_led(&core, name, minutes, lead).await;
        let plan = plan(&core).await;
        let rings = about_tasks(&plan)
            .into_iter()
            .find(|n| n.entity == Some(task))
            .unwrap();
        assert_eq!(rings.actions, offered, "{name}");
    }
    core.shutdown().await;
}

/// The press still comes from a notification that rang with the button. The
/// vault says what it asks for, so nothing is written, and the reminder goes
/// up again saying so. An hour on still moves the task.
#[tokio::test]
async fn a_snooze_until_the_day_the_task_is_on_already_is_answered() {
    let dir = tempfile::tempdir().unwrap();
    let core = vault(dir.path()).await;
    // 23:55 in Toronto, when it rings ten minutes before the task.
    let late = NOW + (15 * 60 + 55) * 60_000;
    let (_, task) = task_led(&core, "Work", 16 * 60 + 5, 10).await;
    let rang = about_tasks(&plan(&core).await)[0].clone();
    let tomorrow = Action::SnoozeTomorrow;
    for _ in 0..2 {
        let PressOutcome::Answer(said) = pressed(&core, late, &rang, tomorrow).await else {
            panic!("the press was dropped");
        };
        assert_eq!(said.body, "Already planned for tomorrow");
        assert_eq!(said.title, rang.title);
        assert_eq!(said.fire_at_ms, at(late));
        assert_eq!(said.level, sunrise_domain::InterruptionLevel::Passive);
        assert_eq!(said.actions, [Action::MarkDone, Action::SnoozeOneHour]);
        // In the pressed one's place, and there for as long as it would be.
        assert_eq!(said.identifier, rang.identifier);
        let shown = ScheduleRequest {
            now_ms: late,
            delivered: vec![DeliveredNotification {
                identifier: said.identifier.clone(),
                occurrence: Some(said.occurrence.clone()),
            }],
            ..request(Vec::new())
        };
        let after = schedule(&core, shown).await.unwrap();
        assert!(after.changes.clear.is_empty());
    }
    assert_eq!(
        pressed(&core, late, &rang, Action::SnoozeOneHour).await,
        PressOutcome::SnoozeTask(task, SnoozeSpan::OneHour)
    );
    // Before it rings, there is a reminder to come and nothing to say.
    assert_eq!(
        pressed(&core, late - 60_000, &rang, tomorrow).await,
        PressOutcome::Stale
    );
    // The same press ten minutes later, on the task's own day, moves it.
    assert_eq!(
        pressed(&core, late + 10 * 60_000, &rang, tomorrow).await,
        PressOutcome::SnoozeTask(task, SnoozeSpan::Tomorrow)
    );
    core.shutdown().await;
}

/// A task further off than tomorrow would be brought forward by the press.
#[tokio::test]
async fn a_snooze_until_tomorrow_never_brings_a_task_forward() {
    let dir = tempfile::tempdir().unwrap();
    let core = vault(dir.path()).await;
    task_led(&core, "Work", 2 * 24 * 60, 2 * 24 * 60).await;
    let rang = about_tasks(&plan(&core).await)[0].clone();
    let PressOutcome::Answer(said) = pressed(&core, NOW, &rang, Action::SnoozeTomorrow).await
    else {
        panic!("the press moved the task or was dropped");
    };
    assert_eq!(said.body, "Already planned for after tomorrow");
    core.shutdown().await;
}

/// A task written in another zone is on that zone's date. Its date can be
/// tomorrow's while it is today here, and the answer says neither that it is
/// tomorrow nor later.
#[tokio::test]
async fn a_task_on_tomorrows_date_elsewhere_is_answered_as_such() {
    let dir = tempfile::tempdir().unwrap();
    let core = vault_in(dir.path(), "America/Los_Angeles").await;
    let stream = task_in(&core, "Work", 0).await.0;
    // 22:00 on 1 June in Los Angeles.
    let civil = jiff::civil::date(2026, 6, 2).at(14, 0, 0, 0);
    let task = core
        .submit(Command::CreateTask(TaskDraft {
            title: "Call Tokyo".into(),
            stream_id: Some(stream),
            planned_at: Some(SunriseTime::zoned(civil, "Asia/Tokyo")),
            reminder_lead_s: Some(600),
            ..TaskDraft::default()
        }))
        .await
        .unwrap()
        .entity;
    let planned = plan(&core).await;
    let rang = about_tasks(&planned)
        .into_iter()
        .find(|n| n.entity == Some(task))
        .unwrap();
    assert_eq!(rang.fire_at_ms, at(NOW) + (17 * 60 - 10) * 60_000);
    assert_eq!(rang.actions, [Action::MarkDone, Action::SnoozeOneHour]);
    let now_ms = u64::try_from(rang.fire_at_ms).unwrap();
    let PressOutcome::Answer(said) = pressed(&core, now_ms, rang, Action::SnoozeTomorrow).await
    else {
        panic!("the press was dropped");
    };
    assert_eq!(
        said.body,
        "Already on tomorrow's date in the task's time zone"
    );
    core.shutdown().await;
}

/// The buttons are those for when it rings. Quiet hours carry a reminder due at
/// 23:55 to 03:00 on its task's own day, where tomorrow is another day.
#[tokio::test]
async fn a_reminder_quiet_hours_carry_past_midnight_offers_tomorrow() {
    let dir = tempfile::tempdir().unwrap();
    let core = vault(dir.path()).await;
    let window = PrefValue::TimeWindow {
        start: jiff::civil::time(22, 0, 0, 0),
        end: jiff::civil::time(3, 0, 0, 0),
    };
    let key = "notifications.quiet_hours.window";
    set(&core, key, window, PrefTarget::Vault).await;
    // 00:05 in Toronto.
    task_led(&core, "Work", 16 * 60 + 5, 10).await;
    let plan = plan(&core).await;
    let rings = about_tasks(&plan)[0];
    assert_eq!(rings.fire_at_ms, at(NOW) + 19 * 60 * 60_000);
    assert!(rings.actions.contains(&Action::SnoozeTomorrow));
    core.shutdown().await;
}

/// A new time zone moves midnight, so the reminder the OS holds is replaced by
/// one with the other buttons, at the same instant.
#[tokio::test]
async fn a_new_time_zone_replaces_a_reminder_whose_buttons_change() {
    let dir = tempfile::tempdir().unwrap();
    let core = vault(dir.path()).await;
    // 00:05 on 2 June in Toronto, 21:05 on 1 June in Vancouver.
    task_led(&core, "Work", 16 * 60 + 5, 10).await;
    let east = plan(&core).await;
    core.shutdown().await;
    drop(core);
    let core = vault_in(dir.path(), "America/Vancouver").await;
    let west = schedule(&core, request(held(&east))).await.unwrap();
    let (before, after) = (about_tasks(&east)[0], about_tasks(&west)[0]);
    assert!(!before.actions.contains(&Action::SnoozeTomorrow));
    assert!(after.actions.contains(&Action::SnoozeTomorrow));
    assert_eq!(before.fire_at_ms, after.fire_at_ms);
    assert!(west.changes.replace.contains(after));
    core.shutdown().await;
}

/// `+5 min` moves the end every device announces; `Start Break` ends the
/// session and starts one, once.
#[tokio::test]
async fn a_sessions_buttons_extend_it_and_start_its_break() {
    let dir = tempfile::tempdir().unwrap();
    let core = vault(dir.path()).await;
    let (_, task) = task_in(&core, "Work", 60 * 24).await;
    core.submit(Command::StartFocus(sunrise_core::FocusStartDraft {
        task_id: task,
        kind: sunrise_domain::FocusKind::Work,
        length: sunrise_domain::SessionLength::OnePomodoro,
        energy: None,
    }))
    .await
    .unwrap();
    let end = |s: Schedule| {
        s.planned
            .into_iter()
            .find(|n| n.kind == NotificationKind::FocusEnd)
    };
    let over = end(plan(&core).await).unwrap();
    let now_ms = NOW + 26 * 60_000;
    let more = Action::AddFiveMinutes;
    assert_eq!(
        pressed(&core, now_ms, &over, more).await,
        PressOutcome::Done
    );
    let longer = end(later(&core, now_ms).await).unwrap();
    assert_eq!(longer.fire_at_ms, at(now_ms) + 5 * 60_000);

    let rest = Action::StartBreak;
    assert_eq!(
        pressed(&core, now_ms, &longer, rest).await,
        PressOutcome::Done
    );
    let running = running_sessions(&core).await.unwrap();
    assert_eq!(running.len(), 1);
    assert_eq!(running[0].kind, sunrise_domain::FocusKind::Break);
    assert_eq!(
        pressed(&core, now_ms, &longer, rest).await,
        PressOutcome::Stale
    );
    let resting = end(plan(&core).await).unwrap();
    let stop = Action::EndSession;
    assert_eq!(
        pressed(&core, NOW, &resting, stop).await,
        PressOutcome::Done
    );
    assert!(running_sessions(&core).await.unwrap().is_empty());
    core.shutdown().await;
}

/// `Skip` on a routine reminder hands back that occurrence, whose skip and its
/// undo move the plan, and `Start Focus` on a
/// block starts a session on its first open task, never a second one.
#[tokio::test]
async fn a_routine_is_skipped_and_a_blocks_task_is_focused_on() {
    let dir = tempfile::tempdir().unwrap();
    let core = vault(dir.path()).await;
    core.submit(Command::CreateRoutine(sunrise_domain::RoutineDraft {
        template: sunrise_domain::TaskTemplate {
            title: "Stretch".into(),
            stream_id: None,
            contexts: Vec::new(),
            energy: None,
            priority: None,
            estimated_duration_s: None,
            body: None,
            target_offset: None,
            hard_due_offset: None,
            unknown: sunrise_domain::Unknowns::new(),
        },
        rrule: sunrise_domain::RRule::parse("FREQ=DAILY").unwrap(),
        timezone: "America/Toronto".into(),
        starts_at: SunriseTime::floating(jiff::civil::date(2026, 6, 1).at(9, 0, 0, 0)),
        ends_at: None,
        scheduling_constraints: Vec::new(),
        catchup_policy: sunrise_domain::RoutineCatchupPolicy::Skip,
        shift_policy: sunrise_domain::ShiftPolicy::Pause,
    }))
    .await
    .unwrap();
    let now_ms = u64::try_from(at(NOW)).unwrap();
    core.submit(Command::MaterializeRoutines { now_ms })
        .await
        .unwrap();
    let due = |s: Schedule| {
        s.planned
            .into_iter()
            .find(|n| n.kind == NotificationKind::RoutineDue)
    };
    let first = due(plan(&core).await).unwrap();
    assert_eq!(first.fire_at_ms, at(NOW) + 60 * 60_000, "09:00 EDT");
    let skip = Action::Skip;
    let PressOutcome::SkipOccurrence {
        routine,
        key,
        title,
        at: was_due,
    } = pressed(&core, NOW, &first, skip).await
    else {
        panic!("the occurrence is there to skip");
    };
    assert_eq!(title, "Stretch");
    assert_eq!(was_due.as_millisecond(), first.fire_at_ms);
    let history = crate::history::UndoHistory::new();
    let command = Command::SkipRoutineOccurrence {
        id: routine,
        occurrence_key: key,
    };
    let (_, refused) = history.submit(&core, command, "skip".into()).await.unwrap();
    assert_eq!(refused, None, "it can be undone");
    let next = due(plan(&core).await).unwrap();
    assert_eq!(next.fire_at_ms, first.fire_at_ms + 24 * 60 * 60_000);
    assert_eq!(pressed(&core, NOW, &first, skip).await, PressOutcome::Stale);
    history.undo(&core).await.unwrap().unwrap();
    assert_eq!(due(plan(&core).await).unwrap(), first, "it rings again");
    history.redo(&core).await.unwrap().unwrap();
    assert_eq!(due(plan(&core).await).unwrap(), next);

    let (_, task) = task_in(&core, "Work", 5 * 60).await;
    let starts = jiff::Timestamp::from_millisecond(at(NOW) + 15 * 60_000).unwrap();
    core.submit(Command::CreateBlock(sunrise_domain::BlockDraft {
        stream_id: None,
        starts_at: SunriseTime::instant(starts),
        ends_at: SunriseTime::instant(starts + jiff::SignedDuration::from_mins(60)),
        title: Some("Deep work".into()),
        title_track_task: false,
        tasks: vec![task],
    }))
    .await
    .unwrap();
    let s = plan(&core).await;
    let block = s
        .planned
        .iter()
        .find(|n| n.kind == NotificationKind::BlockStart)
        .unwrap();
    assert_eq!(block.fire_at_ms, at(NOW), "15 minutes before");
    let focus = Action::StartFocus;
    assert_eq!(pressed(&core, NOW, block, focus).await, PressOutcome::Done);
    assert_eq!(pressed(&core, NOW, block, focus).await, PressOutcome::Done);
    let running = running_sessions(&core).await.unwrap();
    assert_eq!(running.len(), 1);
    assert_eq!(running[0].task, task);
    core.shutdown().await;
}
