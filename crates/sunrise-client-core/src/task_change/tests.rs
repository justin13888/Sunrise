use super::*;
use crate::civil::reader_zone;
use jiff::civil::{date, DateTime};
use sunrise_id::EntityKind;

fn toronto() -> TimeZone {
    reader_zone("America/Toronto").unwrap()
}

fn at(civil: DateTime) -> Timestamp {
    civil.to_zoned(toronto()).unwrap().timestamp()
}

/// Saturday noon in Toronto, the day before spring-forward.
fn sat_noon() -> Timestamp {
    at(date(2026, 3, 7).at(12, 0, 0, 0))
}

fn nine(day: i8) -> SunriseTime {
    SunriseTime::floating(date(2026, 3, day).at(9, 0, 0, 0))
}

fn task(n: u8) -> EntityRef {
    EntityRef::new(EntityKind::Task, [n; 16])
}

fn action(change: &TaskChange, plan: Option<&SunriseTime>) -> BulkTaskAction {
    change.action(plan, sat_noon(), &toronto()).unwrap()
}

/// The plan a patch writes.
fn planned(change: &TaskChange) -> SunriseTime {
    match action(change, None) {
        BulkTaskAction::Update(patch) => patch.planned_at.unwrap().unwrap(),
        other => panic!("not an edit: {other:?}"),
    }
}

#[test]
fn a_selection_is_one_command_and_each_task_keeps_its_own_time() {
    let day = SunriseTime::all_day(date(2026, 3, 7));
    let tasks = [(task(1), Some(nine(7))), (task(2), Some(day))];
    let command = TaskChange::DeferBy(1)
        .command(tasks, sat_noon(), &toronto())
        .unwrap();
    let Command::BulkTasks(items) = command else {
        panic!("one bulk command");
    };
    assert_eq!(
        items.iter().map(|i| i.id).collect::<Vec<_>>(),
        [task(1), task(2)]
    );
    let to = |i: usize| match &items[i].action {
        BulkTaskAction::DeferTo(to) => to.clone(),
        other => panic!("not a deferral: {other:?}"),
    };
    assert_eq!(to(0), nine(8), "nine o'clock across the clock change");
    assert_eq!(to(1), SunriseTime::all_day(date(2026, 3, 8)));
}

#[test]
fn a_defer_is_a_day_on_at_the_least() {
    let BulkTaskAction::DeferTo(to) = action(&TaskChange::DeferBy(0), Some(&nine(7))) else {
        panic!("not a deferral");
    };
    assert_eq!(to, nine(8));
}

#[test]
fn a_snooze_is_a_deferral() {
    let BulkTaskAction::DeferTo(to) =
        action(&TaskChange::Snooze(SnoozeSpan::NextWeek), Some(&nine(7)))
    else {
        panic!("not a deferral");
    };
    assert_eq!(to, nine(14));
}

#[test]
fn a_schedule_is_a_wall_clock_time_or_the_day() {
    let at_ms = at(date(2026, 7, 1).at(23, 30, 0, 0)).as_millisecond();
    let pick = |has_time| planned(&TaskChange::Schedule { at_ms, has_time });
    assert_eq!(
        pick(true),
        SunriseTime::floating(date(2026, 7, 1).at(23, 30, 0, 0))
    );
    assert_eq!(pick(false), SunriseTime::all_day(date(2026, 7, 1)));
}

#[test]
fn the_plain_changes_write_only_what_they_name() {
    assert!(matches!(
        action(&TaskChange::Complete, None),
        BulkTaskAction::Complete
    ));
    assert!(matches!(
        action(&TaskChange::Delete, None),
        BulkTaskAction::Delete
    ));
    let patch = |change| match action(&change, None) {
        BulkTaskAction::Update(patch) => *patch,
        other => panic!("not an edit: {other:?}"),
    };
    let reopened = patch(TaskChange::Reopen);
    assert_eq!(reopened.state, Some(TaskState::Todo));
    assert!(reopened.stream_id.is_none());
    let moved = patch(TaskChange::Move(None));
    assert_eq!(moved.stream_id, Some(None), "out of its stream");
    assert!(moved.state.is_none());
}

#[test]
fn the_sheet_opens_on_the_one_plan_there_is() {
    let pick = |plans: &[Option<SunriseTime>], now| schedule_pick(plans, now, &toronto());
    let ahead = pick(&[Some(nine(9))], sat_noon());
    assert_eq!(ahead.at, at(date(2026, 3, 9).at(9, 0, 0, 0)));
    assert!(ahead.has_time);

    let behind = pick(&[Some(nine(2))], sat_noon());
    assert_eq!(
        behind.at,
        at(date(2026, 3, 7).at(9, 0, 0, 0)),
        "today, at its time"
    );

    let day = pick(&[Some(SunriseTime::all_day(date(2026, 3, 9)))], sat_noon());
    assert_eq!(day.at, at(date(2026, 3, 9).at(0, 0, 0, 0)));
    assert!(!day.has_time);

    for plans in [&[][..], &[None], &[Some(nine(9)), Some(nine(9))]] {
        let pick = pick(plans, sat_noon());
        assert_eq!((pick.at, pick.has_time), (sat_noon(), false));
    }
}

#[test]
fn a_capture_is_where_it_left_the_list_for() {
    let work = EntityRef::new(EntityKind::Stream, [7; 16]);
    let due = [None, None, Some(nine(9))];
    let none = [None, None, None];
    assert_eq!(
        capture_landing(Some(work), due.clone(), true),
        CaptureLanding::Stream(work)
    );
    assert_eq!(
        capture_landing(Some(work), due.clone(), false),
        CaptureLanding::Day(nine(9))
    );
    assert_eq!(
        capture_landing(None, [Some(nine(8)), Some(nine(10)), None], true),
        CaptureLanding::Day(nine(8)),
        "the plan before the target"
    );
    assert_eq!(
        capture_landing(Some(work), none.clone(), false),
        CaptureLanding::Stream(work)
    );
    assert_eq!(capture_landing(None, none, true), CaptureLanding::Inbox);
}
