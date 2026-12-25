//! The inverse of a triage action: one bulk command putting back, per task,
//! the field the action wrote.

use super::patch_fields::{apply, day, touched, ENDING};
use super::*;

/// Two tasks holding different values in each field a triage action
/// writes, so an inverse that read the wrong task's row shows.
fn triage_rows() -> Rows {
    let first = task(1);
    let mut second = task(2);
    second.planned_at = Some(day(1));
    second.state = TaskState::InProgress;
    second.late_acknowledged_at = Some(jiff::Timestamp::UNIX_EPOCH);
    second.never_stale = true;
    Rows {
        tasks: vec![first, second],
        ..Rows::default()
    }
}

/// The triage, over the same tasks in both orders.
fn both_orders() -> [Vec<EntityRef>; 2] {
    [vec![tid(1), tid(2)], vec![tid(2), tid(1)]]
}

/// The inverse of `Triage { ids, action }`, as `(task, patch)` in the
/// order it is applied.
fn triage_inverse(
    rows: &Rows,
    ids: &[EntityRef],
    action: sunrise_domain::TriageAction,
) -> Vec<(EntityRef, TaskPatch)> {
    let back = invert(
        rows,
        &[Command::Triage {
            ids: ids.to_vec(),
            action,
        }],
    )
    .expect("invertible");
    match back.as_slice() {
        [Command::BulkTasks(items)] => items
            .iter()
            .map(|i| match &i.action {
                sunrise_core::BulkTaskAction::Update(p) => (i.id, (**p).clone()),
                other => panic!("{other:?}"),
            })
            .collect(),
        other => panic!("{other:?}"),
    }
}

/// Checks that the inverse of `action` over each order of the two tasks
/// unwinds them in reverse, writing `fields` alone, and that applying it
/// to each task after the action puts the task back.
fn check_triage_inverse(
    action: &sunrise_domain::TriageAction,
    fields: &[&str],
    after: fn(&Task) -> Task,
) {
    let rows = triage_rows();
    for ids in both_orders() {
        let back = triage_inverse(&rows, &ids, action.clone());
        let order: Vec<_> = back.iter().map(|(id, _)| *id).collect();
        let reversed: Vec<_> = ids.iter().rev().copied().collect();
        assert_eq!(
            order, reversed,
            "{action:?} over {ids:?} unwinds in reverse"
        );
        for (id, patch) in &back {
            assert_eq!(touched(patch), fields, "{action:?} on {id:?}");
            let held = rows.task(*id).expect("held");
            assert_eq!(
                &apply(&after(held), patch),
                held,
                "{action:?} on {id:?} is undone"
            );
        }
    }
}

#[test]
fn a_triage_defer_inverts_to_each_tasks_own_plan() {
    check_triage_inverse(
        &sunrise_domain::TriageAction::Defer {
            to: sunrise_domain::DeferTarget::NextFreeSlot,
        },
        &["planned_at"],
        |t| {
            let mut t = t.clone();
            // The deferral count is left out: the inverse keeps it, on
            // purpose, which `a_defer_restores_the_date_and_leaves_the_counter_alone` pins.
            t.planned_at = Some(day(20));
            t
        },
    );
}

#[test]
fn a_triage_already_done_inverts_to_each_tasks_own_state() {
    check_triage_inverse(
        &sunrise_domain::TriageAction::AlreadyDone {
            completed_at: day(1),
        },
        &ENDING,
        |t| {
            let mut t = t.clone();
            t.state = TaskState::Done;
            t.completed_at = Some(day(1));
            t
        },
    );
}

#[test]
fn a_triage_drop_inverts_to_each_tasks_own_state() {
    check_triage_inverse(
        &sunrise_domain::TriageAction::Drop {
            reason: Some("no longer needed".into()),
        },
        &ENDING,
        |t| {
            let mut t = t.clone();
            t.state = TaskState::Cancelled;
            t.cancel_reason = Some("no longer needed".into());
            t
        },
    );
}

#[test]
fn a_triage_keep_inverts_to_each_tasks_own_acknowledgement() {
    check_triage_inverse(
        &sunrise_domain::TriageAction::Keep,
        &["late_acknowledged_at"],
        |t| {
            let mut t = t.clone();
            t.late_acknowledged_at =
                Some(jiff::Timestamp::UNIX_EPOCH + jiff::SignedDuration::from_secs(3600));
            t
        },
    );
}

#[test]
fn a_triage_never_stale_inverts_to_each_tasks_own_flag() {
    check_triage_inverse(
        &sunrise_domain::TriageAction::NeverStale,
        &["never_stale"],
        |t| {
            let mut t = t.clone();
            t.never_stale = true;
            t
        },
    );
}

#[test]
fn a_triage_over_a_task_the_client_is_not_holding_is_refused() {
    let rows = triage_rows();
    let triage = Command::Triage {
        ids: vec![tid(1), tid(9)],
        action: sunrise_domain::TriageAction::Keep,
    };
    assert_eq!(
        invert(&rows, &[triage]).unwrap_err(),
        NotUndoable::Unsupported
    );
}
