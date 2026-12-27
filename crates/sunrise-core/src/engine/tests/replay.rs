//! What a replay is told: which write an ending or a deletion is, and which
//! rows of a command the vault refuses.

use super::*;
use crate::commands::{BulkTaskAction, BulkTaskItem};
use crate::engine::{Facet, FailureClass, Marked, Replay};
use sunrise_domain::TriageAction;

fn bulk(ids: &[EntityRef], action: &BulkTaskAction) -> Command {
    let item = |id: &EntityRef| BulkTaskItem {
        id: *id,
        action: action.clone(),
    };
    Command::BulkTasks(ids.iter().map(item).collect())
}

fn to_state(state: TaskState) -> BulkTaskAction {
    BulkTaskAction::Update(Box::new(TaskPatch {
        state: Some(state),
        ..TaskPatch::default()
    }))
}

/// A mark follows the write, not the value: it changes when a task is dropped
/// again for the same reason, or its reason alone is rewritten, and stays
/// through an unrelated edit and a rebuild of the projection.
#[test]
fn a_mark_names_the_write_and_not_the_value() {
    let mut db = db();
    let e = engine();
    let id = new_task(&e, &mut db, "x");
    let ending = |db: &Db| e.marks(db, &[(id, Facet::Ending)]).unwrap();
    let drop = |reason: &str| Command::Triage {
        ids: vec![id],
        action: TriageAction::Drop {
            reason: Some(reason.into()),
        },
    };
    e.apply(&mut db, drop("moved")).unwrap();
    let first = ending(&db);
    let edit = TaskPatch {
        title: Some("y".into()),
        ..TaskPatch::default()
    };
    e.apply(&mut db, Command::UpdateTask { id, patch: edit })
        .unwrap();
    assert_eq!(ending(&db), first);
    e.rebuild_projection(&mut db).unwrap();
    assert_eq!(ending(&db), first);

    e.apply(&mut db, bulk(&[id], &to_state(TaskState::Todo)))
        .unwrap();
    e.apply(&mut db, drop("moved")).unwrap();
    let second = ending(&db);
    assert_ne!(second, first);
    e.apply(&mut db, drop("sold")).unwrap();
    assert_ne!(ending(&db), second);
}

/// A replay whose facet another write has replaced writes nothing.
#[test]
fn a_superseded_replay_writes_nothing() {
    let mut db = db();
    let e = engine();
    let (a, b) = (new_task(&e, &mut db, "a"), new_task(&e, &mut db, "b"));
    let facets = [(a, Facet::Ending), (b, Facet::Ending)];
    let mut held: Vec<Marked> = e.marks(&db, &facets).unwrap();
    e.apply(&mut db, Command::CompleteTask(a)).unwrap();
    let cmd = bulk(&[a, b], &BulkTaskAction::Complete);
    match e.replay(&mut db, &cmd, &held, &[]).unwrap() {
        Replay::Superseded(facets) => assert_eq!(facets, [(a, Facet::Ending)]),
        other => panic!("{other:?}"),
    }
    assert_eq!(read_task_t(&e, &db, b).state, TaskState::Todo);

    held = e.marks(&db, &facets).unwrap();
    match e.replay(&mut db, &cmd, &held, &[]).unwrap() {
        Replay::Applied { result, marks, .. } => {
            assert_eq!(result.unchanged, [a]);
            assert_eq!(marks, e.marks(&db, &facets).unwrap());
        }
        other => panic!("{other:?}"),
    }
}

/// Of what it is asked to watch, a replay names what it changed, as it was.
#[test]
fn a_replay_names_the_watched_facets_it_changed() {
    let mut db = db();
    let e = engine();
    let (a, b) = (new_task(&e, &mut db, "a"), new_task(&e, &mut db, "b"));
    let watched = [
        (a, Facet::Deletion),
        (a, Facet::Ending),
        (b, Facet::Deletion),
    ];
    let before = e.marks(&db, &watched).unwrap();
    let delete = Command::DeleteTask(a);
    match e.replay(&mut db, &delete, &[], &watched).unwrap() {
        Replay::Applied { moved, .. } => {
            let now = e.marks(&db, &watched[..1]).unwrap().remove(0);
            assert_ne!(now, before[0]);
            assert_eq!(moved, [(before[0].clone(), now.mark)]);
        }
        other => panic!("{other:?}"),
    }
}

/// A refusal names the rows it is for, and none for a whole command.
#[test]
fn a_refused_replay_names_the_rows() {
    let mut db = db();
    let e = engine();
    let (a, b) = (new_task(&e, &mut db, "a"), new_task(&e, &mut db, "b"));
    e.apply(&mut db, Command::DeleteTask(a)).unwrap();
    let mut refused = |cmd: Command| match e.replay(&mut db, &cmd, &[], &[]).unwrap() {
        Replay::Refused { rows } => rows,
        other => panic!("{other:?}"),
    };
    assert_eq!(refused(bulk(&[a, b], &BulkTaskAction::Restore)), [b]);
    let keep = Command::Triage {
        ids: vec![a, b],
        action: TriageAction::Keep,
    };
    assert_eq!(refused(keep), [a]);
    assert!(refused(Command::Restore(b)).is_empty());

    let closed = EngineError::Storage(sunrise_storage::DbError::Sqlite(
        rusqlite::Error::InvalidQuery,
    ));
    assert_eq!(closed.class(), FailureClass::Failed);
    assert_eq!(
        EngineError::Invalid("no".into()).class(),
        FailureClass::Refused
    );
}

/// A stream's deletion names the home of each item it moved out, as it was
/// and as it is, and leaves those out of the watched facets it changed. Its
/// undo names the items that are no longer there to go back.
#[test]
fn a_deletion_names_the_homes_it_emptied() {
    let mut db = db();
    let e = engine();
    let draft = StreamDraft {
        name: "s".into(),
        ..Default::default()
    };
    let stream = e.apply(&mut db, Command::CreateStream(draft)).unwrap();
    let id = stream.entity;
    let (a, b) = (new_task(&e, &mut db, "a"), new_task(&e, &mut db, "b"));
    for task in [a, b] {
        e.apply(
            &mut db,
            Command::PromoteToStream {
                id: task,
                stream: id,
            },
        )
        .unwrap();
    }
    let homes = [(a, Facet::Home), (b, Facet::Home)];
    let before = e.marks(&db, &homes).unwrap();
    let delete = Command::DeleteStream {
        id,
        disposition: sunrise_domain::Disposition::Detach,
    };
    let watched = [homes[0], homes[1], (id, Facet::Deletion)];
    let Replay::Applied { moved, rehomed, .. } = e.replay(&mut db, &delete, &[], &watched).unwrap()
    else {
        panic!("applied");
    };
    let after = e.marks(&db, &homes).unwrap();
    assert_eq!(rehomed.len(), 2);
    for (was, now) in rehomed {
        assert!(before.contains(&was));
        assert!(after.iter().any(|m| m.id == was.id && m.mark == now));
        assert_ne!(was.mark, now);
    }
    let moved: Vec<_> = moved.iter().map(|(was, _)| (was.id, was.facet)).collect();
    assert_eq!(moved, [(id, Facet::Deletion)]);

    e.apply(&mut db, Command::DeleteTask(b)).unwrap();
    let items = vec![a, b];
    match e
        .replay(&mut db, &Command::RestoreStream { id, items }, &after, &[])
        .unwrap()
    {
        Replay::Refused { rows } => assert_eq!(rows, [b]),
        other => panic!("{other:?}"),
    }
}
