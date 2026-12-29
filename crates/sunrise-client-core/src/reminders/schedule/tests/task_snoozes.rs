//! A task reminder's snooze (`docs/08-features/notifications.md` §Snooze): it
//! rings again at the time picked, whatever the task's lead time, and moves
//! the task only to a later time.

use super::*;
use crate::reminders::identifier;
use jiff::civil::{date, time};
use sunrise_domain::{
    occurrence_token, ConstraintSeverity, DateRange, ScheduleConstraint, SnoozeKey, Task,
    TaskPatch, TimeOfDayRange, Unknowns, WeekdaySet,
};

const MIN_MS: i64 = 60_000;
const DAY: i64 = 24 * 60;

/// `minutes` from [`NOW`], which is 08:00 in Toronto.
fn min(minutes: i64) -> i64 {
    at(NOW) + minutes * MIN_MS
}

fn min_u(minutes: i64) -> u64 {
    u64::try_from(min(minutes)).unwrap()
}

fn instant(minutes: i64) -> SunriseTime {
    SunriseTime::instant(jiff::Timestamp::from_millisecond(min(minutes)).unwrap())
}

/// A task at `plan`, reminded of `lead` minutes before.
async fn planned(core: &Core, plan: SunriseTime, lead: i64) -> EntityRef {
    core.submit(Command::CreateTask(TaskDraft {
        title: "Ring the bank".into(),
        planned_at: Some(plan),
        reminder_lead_s: Some(u32::try_from(lead * 60).unwrap()),
        ..TaskDraft::default()
    }))
    .await
    .unwrap()
    .entity
}

async fn read(core: &Core, id: EntityRef) -> Task {
    match core.query(Query::EntityById(id)).await.unwrap() {
        QueryResult::Task(t) => *t,
        other => panic!("{other:?}"),
    }
}

/// Press `action` at `minutes` on the reminder of `id` as its plan stands, and
/// move the task where the core says it goes, as a client does.
async fn snooze(core: &Core, minutes: i64, id: EntityRef, action: Action) -> PressOutcome {
    let plan = read(core, id).await.planned_at.unwrap();
    snooze_firing(core, minutes, id, &occurrence_token(&plan), action).await
}

async fn snooze_firing(
    core: &Core,
    minutes: i64,
    id: EntityRef,
    occurrence: &str,
    action: Action,
) -> PressOutcome {
    let p = Press {
        identifier: identifier(NotificationKind::TaskReminder, Some(id), None),
        occurrence: occurrence.to_owned(),
        action,
    };
    let done = press(core, min_u(minutes), &p).await.unwrap();
    if let PressOutcome::MoveTask(id, to) = &done {
        let to = to.clone();
        let id = *id;
        core.submit(Command::DeferTaskTo { id, to }).await.unwrap();
    }
    done
}

/// When the reminder of `id` rings next, seen at `minutes`, in minutes.
async fn rings(core: &Core, minutes: i64, id: EntityRef) -> Option<i64> {
    let s = later(core, min_u(minutes)).await;
    let mut about = s.planned.iter().filter(|n| n.entity == Some(id));
    let next = about.next().map(|n| (n.fire_at_ms - at(NOW)) / MIN_MS);
    assert!(about.next().is_none());
    next
}

#[tokio::test]
async fn a_snooze_rings_at_the_time_picked_whatever_the_lead() {
    const HOUR: Action = Action::SnoozeOneHour;
    const TOMORROW: Action = Action::SnoozeTomorrow;
    // In minutes from 08:00: the task, its lead, the press, and then when it
    // rings again and where the task is.
    for (name, task, lead, press, action, again, stands) in [
        ("a day ahead, an hour on", DAY, DAY, 0, HOUR, 60, DAY),
        ("a day ahead, tomorrow", DAY, DAY, 0, TOMORROW, DAY, DAY),
        (
            "a day and an hour ahead",
            DAY + 60,
            DAY + 60,
            0,
            TOMORROW,
            DAY,
            DAY + 60,
        ),
        (
            "two days ahead",
            2 * DAY,
            2 * DAY,
            0,
            TOMORROW,
            DAY,
            2 * DAY,
        ),
        ("just before midnight", 965, 10, 955, TOMORROW, 965, 965),
        ("an hour ahead, at once", 60, 60, 0, HOUR, 60, 60),
        ("an hour ahead, late", 60, 60, 5, HOUR, 65, 65),
        (
            "a day ahead, read on the day",
            0,
            DAY,
            60,
            TOMORROW,
            DAY,
            DAY,
        ),
        ("a day ahead, on the day", 0, DAY, 60, HOUR, 120, 120),
        (
            "an hour ahead, tomorrow",
            120,
            60,
            60,
            TOMORROW,
            DAY + 60,
            DAY + 120,
        ),
        ("at the time, an hour on", 0, 0, 0, HOUR, 60, 60),
        ("at the time, tomorrow", 0, 0, 0, TOMORROW, DAY, DAY),
        ("ten days ahead", 3 * DAY, 10 * DAY, 0, HOUR, 60, 3 * DAY),
        (
            "ten days ahead, on the day",
            0,
            10 * DAY,
            60,
            HOUR,
            120,
            120,
        ),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let core = vault(dir.path()).await;
        let id = planned(&core, instant(task), lead).await;
        let rang = occurrence_token(&instant(task));
        let done = snooze(&core, press, id, action).await;
        let moves = stands != task;
        assert_eq!(matches!(done, PressOutcome::MoveTask(..)), moves, "{name}");
        assert_eq!(rings(&core, press, id).await, Some(again), "{name}");
        let t = read(&core, id).await;
        assert_eq!(t.planned_at, Some(instant(stands)), "{name}");
        assert_eq!(t.deferred_count, i64::from(moves), "{name}");
        // Pressed again it does nothing, and once it has rung it is over.
        assert_eq!(
            snooze_firing(&core, press, id, &rang, action).await,
            PressOutcome::Stale,
            "{name}"
        );
        assert_eq!(rings(&core, again + 1, id).await, None, "{name}");
        core.shutdown().await;
    }
}

/// Every reminder of a task offers both, whenever it rings.
#[tokio::test]
async fn a_reminder_of_tomorrows_task_offers_a_snooze_until_tomorrow() {
    let dir = tempfile::tempdir().unwrap();
    let core = vault(dir.path()).await;
    let id = planned(&core, instant(DAY + 60), DAY).await;
    let s = plan(&core).await;
    let n = s.planned.iter().find(|n| n.entity == Some(id)).unwrap();
    assert_eq!(n.actions, NotificationKind::TaskReminder.actions());
    assert!(n.actions.contains(&Action::SnoozeTomorrow));
    core.shutdown().await;
}

/// A time somebody picked is not held for quiet hours, whether or not the task
/// moved to it.
#[tokio::test]
async fn a_snoozed_task_rings_in_quiet_hours() {
    let dir = tempfile::tempdir().unwrap();
    let core = vault(dir.path()).await;
    let window = PrefValue::TimeWindow {
        start: time(8, 30, 0, 0),
        end: time(12, 0, 0, 0),
    };
    set(
        &core,
        "notifications.quiet_hours.window",
        window,
        PrefTarget::Vault,
    )
    .await;
    let ahead = planned(&core, instant(DAY), DAY).await;
    let due = planned(&core, instant(0), 0).await;
    for id in [ahead, due] {
        snooze(&core, 0, id, Action::SnoozeOneHour).await;
        assert_eq!(rings(&core, 0, id).await, Some(60));
    }
    core.shutdown().await;
}

/// A device that shows the reminder takes it down once the snooze is in its
/// vault, and rings at the time picked.
#[tokio::test]
async fn a_snooze_takes_the_reminder_off_the_other_devices() {
    let dir = tempfile::tempdir().unwrap();
    let core = vault(dir.path()).await;
    let ahead = planned(&core, instant(DAY), DAY).await;
    let due = planned(&core, instant(0), 60).await;
    let shown: Vec<_> = [(ahead, DAY), (due, 0)]
        .map(|(id, task)| DeliveredNotification {
            identifier: identifier(NotificationKind::TaskReminder, Some(id), None),
            occurrence: Some(occurrence_token(&instant(task))),
        })
        .into();
    let request = || ScheduleRequest {
        delivered: shown.clone(),
        ..request(Vec::new())
    };
    assert!(schedule(&core, request())
        .await
        .unwrap()
        .changes
        .clear
        .is_empty());
    for id in [ahead, due] {
        snooze(&core, 0, id, Action::SnoozeOneHour).await;
    }
    let after = schedule(&core, request()).await.unwrap();
    assert_eq!(after.changes.clear.len(), 2);
    core.shutdown().await;
}

/// A snooze is of one firing: a task moved since rings at its own time, and
/// one done or deleted not at all.
#[tokio::test]
async fn a_task_changed_while_its_reminder_is_snoozed() {
    let dir = tempfile::tempdir().unwrap();
    let core = vault(dir.path()).await;
    let [moved, done, deleted] = [
        planned(&core, instant(DAY), DAY).await,
        planned(&core, instant(DAY), DAY).await,
        planned(&core, instant(DAY), DAY).await,
    ];
    for id in [moved, done, deleted] {
        snooze(&core, 0, id, Action::SnoozeOneHour).await;
        assert_eq!(rings(&core, 1, id).await, Some(60));
    }
    core.submit(Command::DeferTaskTo {
        id: moved,
        to: instant(3 * DAY),
    })
    .await
    .unwrap();
    core.submit(Command::CompleteTask(done)).await.unwrap();
    core.submit(Command::DeleteTask(deleted)).await.unwrap();
    assert_eq!(rings(&core, 1, moved).await, Some(2 * DAY));
    assert_eq!(rings(&core, 1, done).await, None);
    assert_eq!(rings(&core, 1, deleted).await, None);
    core.shutdown().await;
}

/// A lead time made shorter after the snooze rang is a new time to be reminded
/// at. The one still on screen can be snoozed in its turn.
#[tokio::test]
async fn a_shorter_lead_rings_after_a_snooze_that_rang() {
    let dir = tempfile::tempdir().unwrap();
    let core = vault(dir.path()).await;
    let id = planned(&core, instant(DAY), DAY).await;
    snooze(&core, 0, id, Action::SnoozeOneHour).await;
    let shown = later(&core, min_u(1)).await;
    let shown = shown.planned.iter().find(|n| n.entity == Some(id)).unwrap();
    let patch = TaskPatch {
        reminder_lead_s: Some(Some(30 * 60)),
        ..TaskPatch::default()
    };
    core.submit(Command::UpdateTask { id, patch })
        .await
        .unwrap();
    assert_eq!(
        rings(&core, 1, id).await,
        Some(60),
        "the time picked is first"
    );
    assert_eq!(rings(&core, 61, id).await, Some(DAY - 30));
    let again = snooze_firing(&core, 61, id, &shown.occurrence, Action::SnoozeOneHour).await;
    assert_eq!(again, PressOutcome::Done);
    assert_eq!(rings(&core, 62, id).await, Some(121));
    core.shutdown().await;
}

/// The time picked is an instant, so it stays put in another zone. Once it has
/// rung, a plan that follows the reader is due again further west.
#[tokio::test]
async fn a_new_time_zone_leaves_a_snooze_where_it_is() {
    let dir = tempfile::tempdir().unwrap();
    let core = vault(dir.path()).await;
    let plan = SunriseTime::floating(date(2026, 6, 2).at(8, 0, 0, 0));
    let id = planned(&core, plan, DAY).await;
    snooze(&core, 0, id, Action::SnoozeOneHour).await;
    core.shutdown().await;
    drop(core);
    let core = vault_in(dir.path(), "America/Vancouver").await;
    assert_eq!(rings(&core, 1, id).await, Some(60));
    assert_eq!(rings(&core, 61, id).await, Some(3 * 60));
    assert_eq!(rings(&core, 3 * 60 + 1, id).await, None);
    core.shutdown().await;
}

/// Tomorrow is the reader's. A task at 14:00 on 2 June in Tokyo is at 22:00 on
/// the 1st in Los Angeles, so it goes to the 3rd there.
#[tokio::test]
async fn tomorrow_is_the_readers_for_a_task_of_another_zone() {
    let dir = tempfile::tempdir().unwrap();
    let core = vault_in(dir.path(), "America/Los_Angeles").await;
    let in_tokyo = |day| SunriseTime::zoned(date(2026, 6, day).at(14, 0, 0, 0), "Asia/Tokyo");
    let id = planned(&core, in_tokyo(2), 10).await;
    // 21:50 in Los Angeles, where NOW is 05:00.
    let rang = 17 * 60 - 10;
    assert_eq!(rings(&core, 0, id).await, Some(rang));
    snooze(&core, rang, id, Action::SnoozeTomorrow).await;
    assert_eq!(read(&core, id).await.planned_at, Some(in_tokyo(3)));
    assert_eq!(rings(&core, rang, id).await, Some(rang + DAY));
    core.shutdown().await;
}

/// The reminder of a task planned for a day is the morning brief's. Tomorrow's
/// is at tomorrow's own time, once, whichever way the two days differ.
#[tokio::test]
async fn a_days_task_is_snoozed_to_the_next_days_own_brief() {
    // In minutes from 08:00: the wake time of Monday, of Tuesday, and when
    // Tuesday's brief is, a quarter of an hour after.
    for (monday, tuesday, again) in [
        ((7, 0), (10, 0), DAY + 135),
        ((10, 0), (7, 0), DAY - 45),
        ((7, 0), (7, 0), DAY - 45),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let core = vault(dir.path()).await;
        for (day, (h, m)) in [("MO", monday), ("TU", tuesday)] {
            let window = PrefValue::DayWindow {
                wake: time(h, m, 0, 0),
                sleep: time(23, 0, 0, 0),
            };
            let key = format!("day_schedule.weekday.{day}");
            set(&core, &key, window, PrefTarget::Vault).await;
        }
        let id = planned(&core, SunriseTime::all_day(date(2026, 6, 1)), 0).await;
        snooze(&core, 150, id, Action::SnoozeTomorrow).await;
        let next = SunriseTime::all_day(date(2026, 6, 2));
        assert_eq!(read(&core, id).await.planned_at, Some(next));
        for seen in [150, again - 1] {
            assert_eq!(rings(&core, seen, id).await, Some(again), "{monday:?}");
        }
        assert_eq!(rings(&core, again + 1, id).await, None, "{monday:?}");
        core.shutdown().await;
    }
}

/// The night the clocks go back has 01:00 twice, and the reminder of a task at
/// 09:00, eight hours ahead, is due at the second. It rings then, and only then.
#[tokio::test]
async fn a_snooze_rings_once_on_the_night_the_clocks_go_back() {
    let dir = tempfile::tempdir().unwrap();
    let core = vault(dir.path()).await;
    let at_nine = |month, day| SunriseTime::floating(date(2026, month, day).at(9, 0, 0, 0));
    let id = planned(&core, at_nine(10, 31), 8 * 60).await;
    let toronto = jiff::tz::TimeZone::get("America/Toronto").unwrap();
    let start = |plan: &SunriseTime| {
        (plan.resolve_in(&toronto).unwrap().as_millisecond() - at(NOW)) / MIN_MS
    };
    let rang = start(&at_nine(10, 31)) - 8 * 60;
    snooze(&core, rang, id, Action::SnoozeTomorrow).await;
    assert_eq!(read(&core, id).await.planned_at, Some(at_nine(11, 1)));
    let again = start(&at_nine(11, 1)) - 8 * 60;
    assert_eq!(again, rang + DAY + 60);
    assert_eq!(rings(&core, rang, id).await, Some(again));
    assert_eq!(rings(&core, again - 59, id).await, Some(again));
    assert_eq!(rings(&core, again + 1, id).await, None);
    core.shutdown().await;
}

/// A task that may be planned from 07:00 to 09:00 and no later cannot go where
/// its snooze would put it. It stays, and its reminder rings all the same.
#[tokio::test]
async fn a_task_that_may_not_move_is_still_reminded_of() {
    let dir = tempfile::tempdir().unwrap();
    let core = vault(dir.path()).await;
    let hours = ScheduleConstraint {
        time_of_day: Some(TimeOfDayRange {
            start: time(7, 0, 0, 0),
            end: time(9, 0, 0, 0),
            unknown: Unknowns::new(),
        }),
        days_of_week: WeekdaySet::new(),
        date_range: None,
        at_place: Vec::new(),
        severity: ConstraintSeverity::Hard,
        unknown: Unknowns::new(),
    };
    let draft = TaskDraft {
        title: "Ring the bank".into(),
        planned_at: Some(instant(0)),
        scheduling_constraints: vec![hours],
        ..TaskDraft::default()
    };
    let id = core
        .submit(Command::CreateTask(draft))
        .await
        .unwrap()
        .entity;
    let done = snooze(&core, 30, id, Action::SnoozeOneHour).await;
    assert_eq!(done, PressOutcome::Done);
    assert_eq!(rings(&core, 30, id).await, Some(90));
    let t = read(&core, id).await;
    assert_eq!((t.planned_at, t.deferred_count), (Some(instant(0)), 0));
    // Tomorrow at 08:00 is in those hours, so then it does move.
    let shown = later(&core, min_u(31)).await;
    let shown = shown.planned.iter().find(|n| n.entity == Some(id)).unwrap();
    let done = snooze_firing(&core, 91, id, &shown.occurrence, Action::SnoozeTomorrow).await;
    assert_eq!(done, PressOutcome::MoveTask(id, instant(DAY)));
    assert_eq!(rings(&core, 91, id).await, Some(DAY));
    core.shutdown().await;
}

/// A reminder more than a week old is not read, but for one that is snoozed: a
/// task that may not move keeps its old plan until the snooze rings, and after.
#[tokio::test]
async fn a_snooze_of_a_task_a_week_overdue_still_rings() {
    let dir = tempfile::tempdir().unwrap();
    let core = vault(dir.path()).await;
    let that_day = ScheduleConstraint {
        time_of_day: None,
        days_of_week: WeekdaySet::new(),
        date_range: Some(DateRange {
            start: date(2026, 6, 1),
            end: Some(date(2026, 6, 1)),
            unknown: Unknowns::new(),
        }),
        at_place: Vec::new(),
        severity: ConstraintSeverity::Hard,
        unknown: Unknowns::new(),
    };
    let draft = TaskDraft {
        title: "Ring the bank".into(),
        planned_at: Some(instant(0)),
        scheduling_constraints: vec![that_day],
        ..TaskDraft::default()
    };
    let id = core
        .submit(Command::CreateTask(draft))
        .await
        .unwrap()
        .entity;
    let week = 7 * DAY;
    snooze(&core, week - 30, id, Action::SnoozeOneHour).await;
    for seen in [week - 30, week + 10] {
        assert_eq!(rings(&core, seen, id).await, Some(week + 30));
    }
    // On screen, its buttons still work.
    let shown = later(&core, min_u(week + 10)).await;
    let shown = shown.planned.iter().find(|n| n.entity == Some(id)).unwrap();
    let press = week + 40;
    let done = snooze_firing(&core, press, id, &shown.occurrence, Action::SnoozeTomorrow).await;
    assert_eq!(done, PressOutcome::Done);
    assert_eq!(rings(&core, press, id).await, Some(week + DAY));
    assert_eq!(rings(&core, week + DAY + 1, id).await, None);
    core.shutdown().await;
}

/// What is looked up beside the seven days a plan reads is one task for each
/// snooze that may still matter and that the plan does not have. A snooze left
/// from long ago costs nothing, and neither does one of a task the plan has.
#[tokio::test]
async fn only_a_snoozed_task_the_plan_does_not_have_is_looked_up() {
    let dir = tempfile::tempdir().unwrap();
    let core = vault(dir.path()).await;
    let old = planned(&core, instant(-30 * DAY), 0).await;
    let recent = planned(&core, instant(-DAY), 0).await;
    let week = 7 * DAY;
    let since = min_u(-week);
    let settings = sunrise_domain::ReminderSettings::default();
    let read = core
        .reminder_plan(since, min_u(week), &settings)
        .unwrap()
        .intents;
    assert_eq!(read.iter().map(|i| i.entity).collect::<Vec<_>>(), [recent]);

    let snoozed = |id, plan: i64, until: i64| {
        let key = SnoozeKey {
            kind: NotificationKind::TaskReminder,
            entity: Some(id),
        };
        let of = occurrence_token(&instant(plan));
        let until_ms = min(until);
        (key, sunrise_domain::Snooze { of, until_ms })
    };
    for (what, all, looked_up) in [
        ("none stored", vec![], vec![]),
        (
            "rang long ago",
            vec![snoozed(old, -30 * DAY, -week - 1)],
            vec![],
        ),
        ("the plan has it", vec![snoozed(recent, -DAY, 60)], vec![]),
        (
            "still to come",
            vec![snoozed(old, -30 * DAY, 60)],
            vec![old],
        ),
        (
            "rang this week",
            vec![snoozed(old, -30 * DAY, -DAY)],
            vec![old],
        ),
        (
            "both",
            vec![snoozed(old, -30 * DAY, 60), snoozed(recent, -DAY, 60)],
            vec![old],
        ),
    ] {
        let all = all.into_iter().collect();
        let found = snoozed_beyond(&all, &read, since);
        let ids: Vec<_> = found.iter().map(|(id, _)| *id).collect();
        assert_eq!(ids, looked_up, "{what}");
        assert_eq!(snoozed_tasks(&core, &found).await.len(), looked_up.len());
    }
    // One since moved is looked up, and is not that firing.
    let (key, z) = snoozed(old, -31 * DAY, 60);
    let all = [(key, z)].into_iter().collect();
    let found = snoozed_beyond(&all, &read, since);
    assert_eq!(found.len(), 1);
    assert!(snoozed_tasks(&core, &found).await.is_empty());
    core.shutdown().await;
}

/// The move taken back, as Undo writes it: the task is where it was, and the
/// snooze, which names the firing it was moved to, does nothing.
#[tokio::test]
async fn an_undone_snooze_does_not_ring() {
    let dir = tempfile::tempdir().unwrap();
    let core = vault(dir.path()).await;
    let id = planned(&core, instant(0), 0).await;
    snooze(&core, 0, id, Action::SnoozeOneHour).await;
    assert_eq!(rings(&core, 0, id).await, Some(60));
    let patch = TaskPatch {
        planned_at: Some(Some(instant(0))),
        ..TaskPatch::default()
    };
    core.submit(Command::UpdateTask { id, patch })
        .await
        .unwrap();
    assert_eq!(rings(&core, 1, id).await, None);
    core.shutdown().await;
}

/// Two devices, both offline: the first moved the task to tomorrow, the second
/// only snoozed the reminder. The later snooze is the one kept, and it names a
/// firing the task no longer has. The task is planned, and nothing rings:
/// §Snooze says so.
#[tokio::test]
async fn a_snooze_of_a_firing_another_device_moved_does_not_ring() {
    let dir = tempfile::tempdir().unwrap();
    let core = vault(dir.path()).await;
    let lead = 2 * DAY;
    let id = planned(&core, instant(6 * 60), lead).await;
    let of = occurrence_token(&instant(6 * 60));
    snooze(&core, 180, id, Action::SnoozeTomorrow).await;
    let key = SnoozeKey {
        kind: NotificationKind::TaskReminder,
        entity: Some(id),
    };
    let second = PrefValue::Snooze {
        of,
        until_ms: min(245),
    };
    set(&core, &key.key(), second, PrefTarget::Vault).await;
    assert_eq!(rings(&core, 185, id).await, None);
    assert_eq!(
        read(&core, id).await.planned_at,
        Some(instant(DAY + 6 * 60))
    );
    core.shutdown().await;
}
