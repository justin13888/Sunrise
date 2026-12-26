//! A task's hard time-of-day window: where a drop, a ripple and an
//! unschedule may put it, and when a broken one refuses the diff.

use super::*;
use jiff::civil::Time;

pub(super) fn hard_window(start: Time, end: Time) -> ScheduleConstraint {
    ScheduleConstraint {
        time_of_day: Some(TimeOfDayRange::new(start, end)),
        days_of_week: crate::constraint::WeekdaySet::default(),
        date_range: None,
        at_place: Vec::new(),
        severity: ConstraintSeverity::Hard,
        unknown: crate::unknown::Unknowns::default(),
    }
}

fn hours(start: i8, end: i8) -> ScheduleConstraint {
    hard_window(time(start, 0, 0, 0), time(end, 0, 0, 0))
}

#[test]
fn a_drop_outside_a_hard_time_of_day_window_is_refused() {
    let mut i = base_day();
    let mut t = ptask(1, Some(at(D, 9, 0)), 30);
    t.constraints.push(hours(9, 12));
    i.tasks.push(t);
    let diff = solve(
        &i,
        &PlanIntent::MoveTask {
            task: tid(1),
            to: SlotTarget::At(at(D, 14, 0)),
        },
    )
    .unwrap();
    assert!(!diff.committable);
    assert!(diff
        .violations
        .iter()
        .any(|v| v.rule == PlanRule::OutsideTimeOfDay && v.severity == PlanSeverity::Blocking));
}

#[test]
fn a_rippled_task_with_a_hard_window_moves_only_inside_it() {
    // The task may only start 09:00–10:00; the subject takes 09:00–09:30.
    let mut i = base_day();
    let mut t = ptask(1, Some(at(D, 9, 0)), 30);
    t.constraints.push(hours(9, 10));
    i.tasks.push(t);
    i.blocks.push(pblock(1, at(D, 14, 0), at(D, 14, 30), false));
    let diff = solve(
        &i,
        &PlanIntent::MoveBlock {
            occurrence: None,
            block: bid(1),
            to_start: at(D, 9, 0),
        },
    )
    .unwrap();
    let after = slot_of(&mv(&diff, tid(1)).unwrap().after);
    assert_eq!(after, (ts(D, 9, 30), ts(D, 10, 0)), "{diff:#?}");
    assert!(diff.violations.is_empty());
}

#[test]
fn a_rippled_task_with_no_lawful_slot_keeps_the_day_with_no_time() {
    // The window 09:00–10:00 is all the subject's. An all-day plan satisfies
    // a window any part of its day is in (#1474), so the no-time lane keeps
    // it, as an ordinary submit would.
    let mut i = base_day();
    let mut t = ptask(1, Some(at(D, 9, 0)), 60);
    t.constraints.push(hours(9, 10));
    i.tasks.push(t);
    i.blocks.push(pblock(1, at(D, 14, 0), at(D, 15, 0), false));
    let diff = solve(
        &i,
        &PlanIntent::MoveBlock {
            occurrence: None,
            block: bid(1),
            to_start: at(D, 9, 0),
        },
    )
    .unwrap();
    assert_eq!(diff.unscheduled.len(), 1, "{diff:#?}");
    assert_eq!(diff.unscheduled[0].item, tid(1));
    assert_eq!(diff.unscheduled[0].day, D);
    assert!(diff.violations.is_empty(), "{diff:#?}");
    assert!(diff.committable);
}

#[test]
fn two_windows_of_one_kind_are_alternatives() {
    // "Mornings or late afternoons": a drop into either is lawful, and one
    // between them breaks both.
    let solve_at = |hour| {
        let mut i = base_day();
        let mut t = ptask(1, Some(at(D, 9, 0)), 30);
        t.constraints.push(hours(9, 12));
        t.constraints.push(hours(16, 18));
        i.tasks.push(t);
        solve(
            &i,
            &PlanIntent::MoveTask {
                task: tid(1),
                to: SlotTarget::At(at(D, hour, 0)),
            },
        )
        .unwrap()
    };
    assert!(solve_at(16).committable);
    assert!(!solve_at(14).committable);
}

#[test]
fn a_rippled_task_that_would_miss_its_hard_deadline_is_unscheduled() {
    // Due 09:30, and the subject takes 07:00–10:00: every free slot is late.
    let mut i = base_day();
    let mut t = ptask(1, Some(at(D, 9, 0)), 30);
    t.hard_due = Some(ts(D, 9, 30));
    i.tasks.push(t);
    i.blocks.push(pblock(1, at(D, 14, 0), at(D, 17, 0), false));
    let diff = solve(
        &i,
        &PlanIntent::MoveBlock {
            occurrence: None,
            block: bid(1),
            to_start: at(D, 7, 0),
        },
    )
    .unwrap();
    assert_eq!(diff.unscheduled.len(), 1, "{diff:#?}");
    assert_eq!(diff.unscheduled[0].item, tid(1));
    assert_eq!(diff.unscheduled[0].day, D);
    assert_eq!(
        diff.unscheduled[0].reason,
        UnscheduleReason::WouldViolateHard
    );
    assert!(diff.committable);
}

#[test]
fn unscheduling_onto_a_day_its_hard_window_excludes_is_refused() {
    let mut i = base_day();
    let mut t = ptask(1, Some(at(D, 9, 0)), 30);
    // Monday night into Tuesday morning: 09:00 on Tuesday is Monday's window,
    // and Tuesday itself is not a Monday.
    let mut monday_night = hours(20, 10);
    monday_night.days_of_week =
        crate::constraint::WeekdaySet::from_days([crate::rrule::Weekday::Mo]);
    t.constraints.push(monday_night);
    i.tasks.push(t);
    let diff = solve(
        &i,
        &PlanIntent::Unschedule {
            items: vec![tid(1)],
            keep: UnscheduleKeep::Day,
        },
    )
    .unwrap();
    assert!(!diff.committable, "{diff:#?}");
}

#[test]
fn a_hard_window_already_broken_elsewhere_does_not_refuse_an_unrelated_drop() {
    let mut i = base_day();
    // Task 1 may only start 09:00–12:00 and already sits at 14:00.
    let mut flagged = ptask(1, Some(at(D, 14, 0)), 30);
    flagged.constraints.push(hours(9, 12));
    i.tasks.push(flagged);
    i.tasks.push(ptask(2, Some(at(D, 9, 0)), 30));
    let diff = solve(
        &i,
        &PlanIntent::MoveTask {
            task: tid(2),
            to: SlotTarget::At(at(D, 16, 0)),
        },
    )
    .unwrap();
    let standing = diff
        .violations
        .iter()
        .find(|v| v.item == tid(1) && v.severity == PlanSeverity::Blocking)
        .expect("the broken window is still reported");
    assert!(!standing.introduced);
    assert!(diff.committable, "{diff:#?}");

    // Moving the flagged task itself to another slot outside its window
    // writes it, so the commit is answerable for it and refuses.
    let diff = solve(
        &i,
        &PlanIntent::MoveTask {
            task: tid(1),
            to: SlotTarget::At(at(D, 15, 0)),
        },
    )
    .unwrap();
    assert!(!diff.committable, "{diff:#?}");
}
