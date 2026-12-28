//! A skip and an un-skip of one occurrence, undone and redone: each undo puts
//! the occurrence where the step found it, and each redo where the step left
//! it, whether it is ahead or past, and whatever was done to it before.

use super::*;
use sunrise_client_core::NotUndoable;
use sunrise_domain::OccurrenceKey;

/// A daily routine at 09:00 from 20 December, in a vault that is opened on 1
/// January: what is past was never made.
async fn daily(v: &Vault) -> EntityRef {
    v.elsewhere(Command::CreateRoutine(RoutineDraft {
        template: TaskTemplate {
            title: "Water plants".into(),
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
        rrule: RRule::parse("FREQ=DAILY").unwrap(),
        timezone: "UTC".into(),
        starts_at: SunriseTime::floating(jiff::civil::date(2025, 12, 20).at(9, 0, 0, 0)),
        ends_at: None,
        scheduling_constraints: Vec::new(),
        catchup_policy: RoutineCatchupPolicy::Skip,
        shift_policy: sunrise_domain::ShiftPolicy::Pause,
    }))
    .await
}

async fn occurrence(v: &Vault, routine: EntityRef, key: &OccurrenceKey) -> EntityRef {
    match v.core.query(Query::EntityById(routine)).await {
        Ok(QueryResult::Routine(r)) => r.occurrence_task_id(key),
        other => panic!("{other:?}"),
    }
}

async fn there(v: &Vault, id: EntityRef) -> bool {
    match v.core.query(Query::EntityById(id)).await {
        Ok(QueryResult::Task(t)) => !t.deleted,
        _ => false,
    }
}

#[tokio::test]
async fn a_skip_and_an_unskip_go_back_and_forth() {
    let (past, ahead) = ("2025-12-28T09:00", "2026-01-04T09:00");
    for key in [past, ahead] {
        for before in [
            "nothing",
            "given back",
            "deleted",
            "edited",
            "edited, deleted",
            "paused",
        ] {
            for first_skips in [true, false] {
                let why = format!("{key}, {before}, skips: {first_skips}");
                let v = Vault::new().await;
                let id = daily(&v).await;
                let occurrence_key = OccurrenceKey::from(key);
                let task = occurrence(&v, id, &occurrence_key).await;
                let skip = Command::SkipRoutineOccurrence {
                    id,
                    occurrence_key: occurrence_key.clone(),
                };
                let unskip = Command::UnskipRoutineOccurrence { id, occurrence_key };
                if !["nothing", "paused"].contains(&before) {
                    v.elsewhere(skip.clone()).await;
                    v.elsewhere(unskip.clone()).await;
                    assert!(there(&v, task).await, "{why}");
                }
                if before.starts_with("edited") {
                    let patch = TaskPatch {
                        title: Some("Mine".into()),
                        ..TaskPatch::default()
                    };
                    v.elsewhere(Command::UpdateTask { id: task, patch }).await;
                }
                if before.ends_with("deleted") {
                    v.elsewhere(Command::DeleteTask(task)).await;
                }
                if before == "paused" {
                    let patch = sunrise_domain::RoutinePatch {
                        paused: Some(true),
                        ..Default::default()
                    };
                    let scope = sunrise_domain::RoutineScope::All;
                    v.elsewhere(Command::UpdateRoutine { id, scope, patch })
                        .await;
                }
                if !first_skips {
                    v.elsewhere(skip.clone()).await;
                }
                let found = there(&v, task).await;
                if first_skips && !found {
                    // There is nothing for the skip to take, so an undo would
                    // bring back what it did not.
                    let done = v.history.submit(&v.core, skip, "skip".into()).await;
                    assert_eq!(done.unwrap().1, Some(NotUndoable::Unsupported), "{why}");
                    v.assert_offers(None, None);
                    continue;
                }
                let step = if first_skips { skip } else { unskip };
                v.act(step, "step").await;
                let left = there(&v, task).await;
                let expected = if first_skips {
                    before == "edited"
                } else {
                    // A paused routine makes nothing, and that one was never
                    // made.
                    (key, before) != (past, "paused")
                };
                assert_eq!(left, expected, "{why}");
                for round in 0..3 {
                    assert_eq!(v.undo("step").await, (true, 0), "{why}");
                    assert_eq!(there(&v, task).await, found, "undo {round}: {why}");
                    assert_eq!(v.redo("step").await, (true, 0), "{why}");
                    assert_eq!(there(&v, task).await, left, "redo {round}: {why}");
                }
                if before.starts_with("edited") {
                    assert_eq!(v.read(task).await.title, "Mine");
                }
            }
        }
    }
}

/// Steps on the same occurrence unwind in turn: a skip, an un-skip and a
/// deletion, each undone and then redone.
#[tokio::test]
async fn a_run_of_steps_unwinds_and_winds_up_again() {
    for key in ["2025-12-28T09:00", "2026-01-04T09:00"] {
        let v = Vault::new().await;
        let id = daily(&v).await;
        let occurrence_key = OccurrenceKey::from(key);
        let task = occurrence(&v, id, &occurrence_key).await;
        let skip = Command::SkipRoutineOccurrence {
            id,
            occurrence_key: occurrence_key.clone(),
        };
        let unskip = Command::UnskipRoutineOccurrence { id, occurrence_key };
        v.elsewhere(skip.clone()).await;
        let steps = [
            (unskip.clone(), "give back", true),
            (skip.clone(), "skip", false),
            (unskip, "give back", true),
            (Command::DeleteTask(task), "delete", false),
        ];
        let mut states = vec![there(&v, task).await];
        for (step, label, after) in &steps {
            v.act(step.clone(), label).await;
            states.push(there(&v, task).await);
            assert_eq!(states.last(), Some(after), "{key}: {label}");
        }
        for _ in 0..2 {
            for (i, (_, label, _)) in steps.iter().enumerate().rev() {
                assert_eq!(v.undo(label).await, (true, 0), "{key}: {label}");
                assert_eq!(there(&v, task).await, states[i], "{key}: undo {label}");
            }
            for (i, (_, label, _)) in steps.iter().enumerate() {
                assert_eq!(v.redo(label).await, (true, 0), "{key}: {label}");
                assert_eq!(there(&v, task).await, states[i + 1], "{key}: redo {label}");
            }
        }
    }
}

/// What another device did to the occurrence since is not the step's: an undo
/// or a redo of a skip or an un-skip leaves its deletion, and its return.
#[tokio::test]
async fn a_later_deletion_by_another_device_stays() {
    let v = Vault::new().await;
    let id = daily(&v).await;
    let occurrence_key = OccurrenceKey::from("2026-01-04T09:00");
    let task = occurrence(&v, id, &occurrence_key).await;
    let skip = Command::SkipRoutineOccurrence {
        id,
        occurrence_key: occurrence_key.clone(),
    };
    v.act(skip, "skip").await;
    v.elsewhere(Command::Restore(task)).await;
    v.elsewhere(Command::DeleteTask(task)).await;
    assert_eq!(v.undo("skip").await, (false, 1));
    assert!(!there(&v, task).await);
}

/// A routine that repeats after completion: a skip drops the open occurrence
/// and brings the next, and an undo gives the first back.
#[tokio::test]
async fn a_skip_of_an_open_occurrence_goes_back_and_forth() {
    for state in [TaskState::Todo, TaskState::InProgress] {
        skip_an_open_occurrence(state).await;
    }
}

async fn skip_an_open_occurrence(state: TaskState) {
    let v = Vault::new().await;
    let id = daily(&v).await;
    let rrule = RRule::after_completion(3, sunrise_domain::rrule::CompletionUnit::Day);
    let patch = sunrise_domain::RoutinePatch {
        rrule: Some(rrule),
        ..Default::default()
    };
    let scope = sunrise_domain::RoutineScope::All;
    v.elsewhere(Command::UpdateRoutine { id, scope, patch })
        .await;
    let key = |place| OccurrenceKey::from(place);
    let first = occurrence(&v, id, &key("#1")).await;
    let second = occurrence(&v, id, &key("#2")).await;
    let patch = TaskPatch {
        state: (state != TaskState::Todo).then(|| state.clone()),
        ..TaskPatch::default()
    };
    v.elsewhere(Command::UpdateTask { id: first, patch }).await;
    let occurrence_key = key("#1");
    v.act(
        Command::SkipRoutineOccurrence { id, occurrence_key },
        "skip",
    )
    .await;
    for _ in 0..2 {
        assert_eq!(v.state(first).await, TaskState::Cancelled);
        assert!(there(&v, second).await);
        assert_eq!(v.undo("skip").await, (true, 0));
        assert_eq!(v.state(first).await, state);
        assert!(!there(&v, second).await);
        assert_eq!(v.redo("skip").await, (true, 0));
    }
}
