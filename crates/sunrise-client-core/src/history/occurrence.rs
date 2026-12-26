//! The steps that skip an occurrence of a routine or give one back: what each
//! found of the occurrence's task, and what an undo of it has to put back.
//!
//! The command names a routine and a key, not a task, so what the history
//! records of the task is read here.

use sunrise_core::{Command, Core, Query, QueryResult};
use sunrise_domain::{OccurrenceKey, Routine, Task, TaskPatch, TaskState};
use sunrise_id::EntityRef;

use crate::undo::{NotUndoable, UndoEntry};

/// Whether `cmd` skips an occurrence that is not there to be taken: its task
/// was deleted, or it came due and none was made. An un-skip gives such an
/// occurrence back, since the user names it, so as an undo it would bring back
/// what this step never took.
pub(super) async fn skips_nothing(core: &Core, cmd: &Command) -> bool {
    if !matches!(cmd, Command::SkipRoutineOccurrence { .. }) {
        return false;
    }
    let Some((routine, key, task)) = occurrence_of(core, cmd).await else {
        return false;
    };
    if let Some(t) = task_of(core, task).await {
        return t.deleted;
    }
    let due = routine
        .occurrence_civil(&key)
        .and_then(|c| routine.occurrence_instant(c, &core.reader_zone()));
    due.is_some_and(|at| at <= crate::vocab::instant_at(core.now_ms()))
}

/// `entry`, the step of a skip or an un-skip, with the command that puts back
/// what its inverse alone does not of `found`, the occurrence's task as the
/// step found it:
///
/// - An un-skip gives back an occurrence the user had worked on and then
///   deleted. A skip leaves such a one open, so the undo deletes it too.
/// - A skip drops the open occurrence of a routine that repeats after
///   completion, and an un-skip reopens it as not started. One that was in
///   progress is that again.
pub(super) async fn also_restoring(
    core: &Core,
    mut entry: UndoEntry,
    found: &Task,
) -> Result<UndoEntry, NotUndoable> {
    let Some(now) = task_of(core, found.id).await else {
        return Ok(entry);
    };
    let to = |state: TaskState| Command::UpdateTask {
        id: found.id,
        patch: TaskPatch {
            state: Some(state),
            ..TaskPatch::default()
        },
    };
    let (undo, redo) = if found.deleted && !now.deleted {
        let taken = core.skip_takes(found.id).await;
        if taken.map_err(|_| NotUndoable::Unsupported)? {
            return Ok(entry);
        }
        (Command::DeleteTask(found.id), Command::Restore(found.id))
    } else if found.state != TaskState::Todo && found.is_open() && !now.is_open() {
        (to(found.state.clone()), to(TaskState::Todo))
    } else {
        return Ok(entry);
    };
    entry.backward.push(undo);
    entry.forward.insert(0, redo);
    Ok(entry)
}

pub(super) async fn task_of(core: &Core, id: EntityRef) -> Option<Task> {
    match core.query(Query::EntityById(id)).await {
        Ok(QueryResult::Task(t)) => Some(*t),
        _ => None,
    }
}

/// The routine a skip or an un-skip is of, the key it names and the task of
/// that occurrence.
pub(super) async fn occurrence_of(
    core: &Core,
    cmd: &Command,
) -> Option<(Routine, OccurrenceKey, EntityRef)> {
    let (Command::SkipRoutineOccurrence { id, occurrence_key }
    | Command::UnskipRoutineOccurrence { id, occurrence_key }) = cmd
    else {
        return None;
    };
    let Ok(QueryResult::Routine(r)) = core.query(Query::EntityById(*id)).await else {
        return None;
    };
    let task = r.routine.occurrence_task_id(occurrence_key);
    Some((r.routine, occurrence_key.clone(), task))
}
