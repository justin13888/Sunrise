//! A step takes back what it wrote and nothing else: a later ending or delete
//! stays, a row the vault refuses is left out, and only a failure that may
//! pass keeps the step.

use super::every_command::{create, kept, NEW, OLD};
use super::*;
use sunrise_core::{CoreError, FocusStartDraft};
use sunrise_domain::{
    ConstraintSeverity, DateRange, FocusKind, PlacePatch, ScheduleConstraint, SessionLength,
    WeekdaySet,
};

/// Finish `task` as another device does, whatever it is in now.
async fn finish_elsewhere(v: &Vault, task: EntityRef, ending: TriageAction) -> Task {
    if v.state(task).await != TaskState::Todo {
        v.elsewhere(set_state(task, TaskState::Todo)).await;
    }
    v.elsewhere(triage(&[task], ending)).await;
    v.read(task).await
}

/// A finish belongs to the device that made it, even when another gives the
/// task the ending the step would, or did: no undo and no redo after it
/// reopens the task or writes over its completion time or reason. The other
/// row of a selection still goes both ways.
#[tokio::test]
async fn the_same_ending_given_by_another_device_is_theirs() {
    let endings = [dropped(), done_on_new_year()];
    for ending in &endings {
        for several in [false, true] {
            // This device ended the task, undid that, and redoes it.
            let v = Vault::new().await;
            let (task, other) = (v.task("A").await, v.task("B").await);
            let ids = if several {
                vec![task, other]
            } else {
                vec![task]
            };
            let left = (several, 1);
            v.act(triage(&ids, ending.clone()), "end").await;
            assert_eq!(v.undo("end").await, (true, 0));
            let theirs = finish_elsewhere(&v, task, ending.clone()).await;
            assert_eq!(v.redo("end").await, left);
            assert_eq!(v.read(task).await, theirs);
            if several {
                assert_eq!(v.undo("end").await, (true, 0));
                assert_eq!(v.state(other).await, TaskState::Todo);
            }
            assert_eq!(v.read(task).await, theirs);
            v.assert_offers(None, several.then_some("end"));

            // This device reopened a finished task, and undoes that.
            let v = Vault::new().await;
            let (task, other) = (v.task("A").await, v.task("B").await);
            let ids = if several {
                vec![task, other]
            } else {
                vec![task]
            };
            v.elsewhere(triage(&ids, ending.clone())).await;
            v.act(bulk(&ids, &to_state(TaskState::Todo)), "reopen")
                .await;
            let theirs = finish_elsewhere(&v, task, ending.clone()).await;
            assert_eq!(v.undo("reopen").await, left);
            assert_eq!(v.read(task).await, theirs);
            if several {
                assert_eq!(v.redo("reopen").await, (true, 0));
                assert_eq!(v.state(other).await, TaskState::Todo);
            }
            assert_eq!(v.read(task).await, theirs);

            // This device ended the task, and undoes that after another
            // device reopened it and ended it again.
            let v = Vault::new().await;
            let (task, other) = (v.task("A").await, v.task("B").await);
            let ids = if several {
                vec![task, other]
            } else {
                vec![task]
            };
            v.act(triage(&ids, ending.clone()), "end").await;
            let theirs = finish_elsewhere(&v, task, ending.clone()).await;
            assert_eq!(v.undo("end").await, left);
            assert_eq!(v.read(task).await, theirs);
        }
    }
}

/// An edit of a title and a state keeps to the title once another device has
/// finished the task, both ways.
#[tokio::test]
async fn a_mixed_edit_keeps_its_other_fields_and_leaves_the_ending() {
    for several in [false, true] {
        let v = Vault::new().await;
        let (task, other) = (v.task("Old").await, v.task("Old").await);
        let patch = TaskPatch {
            title: Some("New".into()),
            state: Some(TaskState::Done),
            ..TaskPatch::default()
        };
        let cmd = if several {
            bulk(&[task, other], &BulkTaskAction::Update(Box::new(patch)))
        } else {
            Command::UpdateTask { id: task, patch }
        };
        v.act(cmd, "edit").await;
        assert_eq!(v.undo("edit").await, (true, 0));
        v.elsewhere(Command::CompleteTask(task)).await;
        let theirs = v.read(task).await.completed_at;

        assert_eq!(v.redo("edit").await, (true, 1));
        assert_eq!(v.read(task).await.title, "New");
        assert_eq!(v.undo("edit").await, (true, 0));
        let now = v.read(task).await;
        assert_eq!((now.title.as_str(), now.state), ("Old", TaskState::Done));
        assert_eq!(now.completed_at, theirs);
        if several {
            assert_eq!(v.state(other).await, TaskState::Todo);
        }
    }
}

/// An edit that names the state a task is already in did not write it, so its
/// undo leaves the state to whoever did.
#[tokio::test]
async fn an_edit_does_not_own_a_state_it_did_not_change() {
    let v = Vault::new().await;
    let task = v.task("Old").await;
    v.elsewhere(Command::CompleteTask(task)).await;
    let patch = TaskPatch {
        title: Some("New".into()),
        state: Some(TaskState::Done),
        ..TaskPatch::default()
    };
    v.act(Command::UpdateTask { id: task, patch }, "edit").await;
    let theirs = finish_elsewhere(&v, task, dropped()).await;

    assert_eq!(v.undo("edit").await, (true, 0));
    let now = v.read(task).await;
    assert_eq!(
        (now.title.as_str(), now.state),
        ("Old", TaskState::Cancelled)
    );
    assert_eq!(now.cancel_reason, theirs.cancel_reason);
}

/// A later delete stays too, though it reads exactly as the step's own.
#[tokio::test]
async fn a_delete_made_again_by_another_device_is_theirs() {
    let v = Vault::new().await;
    let (theirs, ours) = (v.task("A").await, v.task("B").await);
    v.act(bulk(&[theirs, ours], &BulkTaskAction::Delete), "delete")
        .await;
    v.elsewhere(Command::Restore(theirs)).await;
    v.elsewhere(Command::DeleteTask(theirs)).await;

    assert_eq!(v.undo("delete").await, (true, 1));
    assert!(v.read(theirs).await.deleted);
    assert!(!v.read(ours).await.deleted);
}

/// Undoing a newer step puts back what an older one wrote, so the older one
/// can still be undone, and both redone. A write by another device in between
/// ends that.
#[tokio::test]
async fn steps_on_one_task_unwind_and_replay_in_turn() {
    let v = Vault::new().await;
    let task = v.task("A").await;
    v.act(Command::CompleteTask(task), "complete").await;
    v.act(set_state(task, TaskState::Todo), "reopen").await;
    v.act(Command::DeleteTask(task), "delete").await;
    v.act(Command::Restore(task), "restore").await;
    for _ in 0..2 {
        for label in ["restore", "delete", "reopen", "complete"] {
            assert_eq!(v.undo(label).await, (true, 0), "{label}");
        }
        assert_eq!(v.state(task).await, TaskState::Todo);
        for label in ["complete", "reopen", "delete", "restore"] {
            assert_eq!(v.redo(label).await, (true, 0), "{label}");
        }
    }

    let v = Vault::new().await;
    let task = v.task("A").await;
    v.act(Command::CompleteTask(task), "complete").await;
    v.elsewhere(set_state(task, TaskState::Todo)).await;
    v.elsewhere(Command::CompleteTask(task)).await;
    v.act(set_state(task, TaskState::Todo), "reopen").await;
    assert_eq!(v.undo("reopen").await, (true, 0));
    assert_eq!(
        v.undo("complete").await,
        (false, 1),
        "that ending is theirs"
    );
    assert_eq!(v.state(task).await, TaskState::Done);
}

/// What a step wrote is remembered across processes.
#[tokio::test]
async fn a_written_history_still_knows_what_it_wrote() {
    use sunrise_client_core::history::persist;

    let v = Vault::new().await;
    let (theirs, ours) = (v.task("A").await, v.task("B").await);
    v.act(bulk(&[theirs, ours], &BulkTaskAction::Complete), "complete")
        .await;
    let (json, dropped) = persist::to_json(&v.history.snapshot()).unwrap();
    assert_eq!(dropped, 0);
    finish_elsewhere(&v, theirs, done_on_new_year()).await;

    let later = UndoHistory::from_stacks(persist::from_json(&json).unwrap());
    let step = later.undo(&v.core).await.unwrap().unwrap();
    assert_eq!((step.wrote, step.left_out), (true, 1));
    assert_eq!(v.state(theirs).await, TaskState::Done);
    assert_eq!(v.state(ours).await, TaskState::Todo);
}

fn only_on_the_sixth() -> ScheduleConstraint {
    let day = jiff::civil::date(2026, 1, 6);
    ScheduleConstraint {
        time_of_day: None,
        days_of_week: WeekdaySet::default(),
        date_range: Some(DateRange {
            start: day,
            end: Some(day),
            unknown: sunrise_domain::Unknowns::new(),
        }),
        at_place: Vec::new(),
        severity: ConstraintSeverity::Hard,
        unknown: sunrise_domain::Unknowns::new(),
    }
}

fn blocked_by(id: EntityRef, blockers: Vec<EntityRef>) -> Command {
    Command::UpdateTask {
        id,
        patch: TaskPatch {
            blocked_by: Some(blockers),
            ..TaskPatch::default()
        },
    }
}

/// An old value the vault no longer takes, a plan outside a window it must
/// keep or a blocker that now waits on the task, costs its own row and no
/// other, and the older step is still there.
#[tokio::test]
async fn a_row_the_vault_refuses_costs_no_other_row() {
    let on = |d| Some(SunriseTime::all_day(jiff::civil::date(2026, 1, d)));
    let plan = |d| {
        BulkTaskAction::Update(Box::new(TaskPatch {
            planned_at: Some(on(d)),
            ..TaskPatch::default()
        }))
    };
    for several in [false, true] {
        let v = Vault::new().await;
        let (stuck, free) = (v.task("A").await, v.task("B").await);
        let ids = if several {
            vec![stuck, free]
        } else {
            vec![stuck]
        };
        v.elsewhere(bulk(&ids, &plan(5))).await;
        v.act(set_state(stuck, TaskState::InProgress), "start")
            .await;
        v.act(bulk(&ids, &plan(6)), "plan").await;
        v.elsewhere(Command::UpdateTask {
            id: stuck,
            patch: TaskPatch {
                scheduling_constraints: Some(vec![only_on_the_sixth()]),
                ..TaskPatch::default()
            },
        })
        .await;

        assert_eq!(v.undo("plan").await, (several, 1));
        assert_eq!(v.read(stuck).await.planned_at, on(6));
        if several {
            assert_eq!(v.read(free).await.planned_at, on(5));
            assert_eq!(v.redo("plan").await, (true, 0));
            assert_eq!(v.read(free).await.planned_at, on(6));
            assert_eq!(v.undo("plan").await, (true, 0));
        }
        assert_eq!(v.undo("start").await, (true, 0));
    }

    let v = Vault::new().await;
    let (task, blocker) = (v.task("A").await, v.task("B").await);
    v.elsewhere(blocked_by(task, vec![blocker])).await;
    v.act(blocked_by(task, vec![]), "unblock").await;
    v.elsewhere(blocked_by(blocker, vec![task])).await;
    assert_eq!(v.undo("unblock").await, (false, 1));
    assert!(v.read(task).await.blocked_by.is_empty());
    v.assert_offers(None, None);
}

/// A failure that is not the vault's answer keeps the step and says why.
#[tokio::test]
async fn a_failure_that_may_pass_keeps_the_step() {
    let v = Vault::new().await;
    let task = v.task("A").await;
    v.act(Command::CompleteTask(task), "complete").await;
    v.act(Command::DeleteTask(task), "delete").await;
    v.undo("delete").await;
    v.core.shutdown().await;

    assert!(matches!(
        v.history.undo(&v.core).await,
        Err(CoreError::Closed)
    ));
    assert!(matches!(
        v.history.redo(&v.core).await,
        Err(CoreError::Closed)
    ));
    v.assert_offers(Some("complete"), Some("delete"));
}

/// A command of a step that is refused does not hold back the others.
#[tokio::test]
async fn a_step_of_several_commands_applies_the_ones_it_can() {
    use sunrise_client_core::history::UndoStacks;
    use sunrise_client_core::undo::UndoEntry;

    let v = Vault::new().await;
    let id = v.elsewhere(Command::CreatePlace(office())).await;
    let task = v.task("Old").await;
    let place = |name: &str| Command::UpdatePlace {
        id,
        patch: PlacePatch {
            name: Some(name.into()),
            ..PlacePatch::default()
        },
    };
    let title = |title: &str| Command::UpdateTask {
        id: task,
        patch: TaskPatch {
            title: Some(title.into()),
            ..TaskPatch::default()
        },
    };
    v.elsewhere(title("New")).await;
    v.elsewhere(Command::DeletePlace(id)).await;
    let mut stacks = UndoStacks::default();
    stacks.push(UndoEntry {
        label: "both".into(),
        forward: vec![title("New"), place("Home")],
        backward: vec![place("Office"), title("Old")],
        held: Vec::new(),
    });
    let history = UndoHistory::from_stacks(stacks);

    let step = history.undo(&v.core).await.unwrap().unwrap();
    assert_eq!((step.wrote, step.left_out), (true, 1));
    assert_eq!(v.read(task).await.title, "Old");
    let step = history.redo(&v.core).await.unwrap().unwrap();
    assert_eq!((step.wrote, step.left_out), (true, 0));
    assert_eq!(v.read(task).await.title, "New");
}

/// What a command that is no step ends or deletes is its own, both ways and
/// where it repeats what a step wrote: undoing that step leaves it.
#[tokio::test]
async fn a_command_with_no_undo_keeps_what_it_wrote() {
    let v = Vault::new().await;
    let (core, history) = (&v.core, &v.history);
    let t = v.task("A").await;
    let r = v.elsewhere(create(EntityKind::Routine, NEW)).await;
    let [done, todo] = [TaskState::Done, TaskState::Todo].map(|to| set_state(t, to));
    let cases: [(Command, EntityRef, &str, serde_json::Value); 6] = [
        (done, t, "state", "cancelled".into()),
        (todo, t, "state", "done".into()),
        (Command::DeleteTask(t), t, "deleted", true.into()),
        (Command::Restore(t), t, "deleted", false.into()),
        (Command::DeleteRoutine(r), r, "deleted", true.into()),
        (Command::Restore(r), r, "deleted", false.into()),
    ];
    for (step, entity, field, value) in cases {
        let what = format!("{step:?}, then {field} {value}");
        v.act(step, "step").await;
        let settle = Command::ResolveConflict {
            entity,
            field: field.into(),
            value: serde_json::from_value(value).unwrap(),
        };
        history.submit(core, settle, what.clone()).await.unwrap();
        let then = kept(&v, entity).await;
        assert_eq!(v.undo("step").await, (false, 1), "{what}");
        assert_eq!(kept(&v, entity).await, then, "{what}");
    }

    // One that names a focus session, and finishes the task it is on.
    v.act(set_state(t, TaskState::Todo), "reopen").await;
    let focus = Command::StartFocus(FocusStartDraft {
        task_id: t,
        kind: FocusKind::Work,
        length: SessionLength::UntilDone,
        energy: None,
    });
    let end = Command::EndFocus {
        session: v.elsewhere(focus).await,
        actual_focused_ms: None,
        completed_task: true,
    };
    history.submit(core, end, "end".into()).await.unwrap();
    let then = v.read(t).await;
    assert_eq!(v.undo("reopen").await, (false, 1));
    assert_eq!(v.read(t).await, then);

    // One that names two.
    let first = v.act(create(EntityKind::Block, OLD), "a").await;
    let second = v.act(create(EntityKind::Block, NEW), "b").await;
    let merge = Command::MergeBlocks {
        a: first,
        b: second,
    };
    history.submit(core, merge, "merge".into()).await.unwrap();
    assert_eq!(v.undo("b").await, (false, 1));
    assert_eq!(v.undo("a").await, (false, 1));
}
