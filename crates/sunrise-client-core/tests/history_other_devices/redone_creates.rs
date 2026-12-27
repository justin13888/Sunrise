//! A create that is undone and redone is the same entity, so the steps after
//! it, what names it, and what another device wrote to it all still hold.

use super::every_command::{create, delete, kept, rename, scan, NEW, OLD};
use super::*;
use sunrise_client_core::history::persist;
use sunrise_domain::OccurrenceKey;

const TAKEN: (bool, usize) = (true, 0);

const KINDS: [EntityKind; 8] = [
    EntityKind::Task,
    EntityKind::Stream,
    EntityKind::Context,
    EntityKind::Routine,
    EntityKind::Block,
    EntityKind::SavedView,
    EntityKind::Place,
    EntityKind::Shift,
];

impl Vault {
    /// Carry the history over as a client whose session spans processes does.
    pub(super) fn restart(&mut self) {
        let (json, dropped) = persist::to_json(&self.history.snapshot()).unwrap();
        assert_eq!(dropped, 0, "every step is written");
        self.history = UndoHistory::from_stacks(persist::from_json(&json).unwrap());
    }

    /// Everything the vault says of `id` but when it was last written.
    async fn whole(&self, id: EntityRef) -> String {
        let mut answer = self.core.query(Query::EntityById(id)).await.unwrap();
        let never = jiff::Timestamp::UNIX_EPOCH;
        match &mut answer {
            QueryResult::Task(t) => t.updated_at = never,
            QueryResult::Stream(s) => s.updated_at = never,
            QueryResult::Context(c) => c.updated_at = never,
            QueryResult::Routine(r) => r.routine.updated_at = never,
            QueryResult::Blocks(b) => b[0].block.updated_at = never,
            QueryResult::SavedViews(v) => v[0].updated_at = never,
            QueryResult::Places(p) => p[0].updated_at = never,
            QueryResult::Shifts(s) => s[0].updated_at = never,
            other => panic!("{other:?}"),
        }
        format!("{answer:?}")
    }
}

/// Create, edit and delete one entity of each kind, take all of it back and
/// do all of it again, twice, with a restart before each step or without.
/// Each step finds the entity as it left it.
#[tokio::test]
async fn the_steps_after_a_redone_create_act_on_its_entity() {
    for restarts in [false, true] {
        for kind in KINDS {
            let mut v = Vault::new().await;
            let id = v.act(create(kind, OLD), "create").await;
            let mut states = vec![v.whole(id).await];
            let mut labels = vec!["create"];
            // No edit of a block is undoable.
            if kind != EntityKind::Block {
                v.act(rename(id), "edit").await;
                labels.push("edit");
                states.push(v.whole(id).await);
            }
            v.act(delete(id), "delete").await;
            labels.push("delete");

            for round in 0..2 {
                for (i, label) in labels.iter().enumerate().rev() {
                    let why = format!("{kind:?}, {label}, round {round}, restarts: {restarts}");
                    if restarts {
                        v.restart();
                    }
                    assert_eq!(v.undo(label).await, TAKEN, "undo: {why}");
                    match i.checked_sub(1) {
                        Some(before) => assert_eq!(v.whole(id).await, states[before], "{why}"),
                        None => assert!(kept(&v, id).await.0, "deleted: {why}"),
                    }
                }
                for (i, label) in labels.iter().enumerate() {
                    let why = format!("{kind:?}, {label}, round {round}, restarts: {restarts}");
                    if restarts {
                        v.restart();
                    }
                    assert_eq!(v.redo(label).await, TAKEN, "redo: {why}");
                    match states.get(i) {
                        Some(state) => assert_eq!(&v.whole(id).await, state, "{why}"),
                        None => assert!(kept(&v, id).await.0, "deleted: {why}"),
                    }
                }
            }
        }
    }
}

/// A history written before a step kept which writes are its own still opens.
/// The redo of a create in it cannot tell whose the deletion is, so it leaves
/// the task and says so, as the undo of a deletion in it does.
#[tokio::test]
async fn a_create_in_a_file_that_names_no_writes_is_left() {
    let v = Vault::new().await;
    let task = v.act(create(EntityKind::Task, NEW), "create").await;
    v.undo("create").await;
    let (json, _) = persist::to_json(&v.history.snapshot()).unwrap();
    let mut file: serde_json::Value = serde_json::from_str(&json).unwrap();
    let step = file["undone"][0].as_object_mut().unwrap();
    assert!(step.remove("held").is_some());
    let history = UndoHistory::from_stacks(persist::from_json(&file.to_string()).unwrap());

    let step = history.redo(&v.core).await.unwrap().unwrap();
    assert_eq!((step.wrote, step.left_out), (false, 1));
    assert!(v.read(task).await.deleted);
}

/// Create a task, complete it, undo both and redo both: the completion lands
/// on the task (#1543).
#[tokio::test]
async fn a_completion_is_redone_on_the_task_its_create_made() {
    let v = Vault::new().await;
    let task = v.act(create(EntityKind::Task, NEW), "create").await;
    v.act(Command::CompleteTask(task), "complete").await;
    for _ in 0..2 {
        assert_eq!(v.undo("complete").await, TAKEN);
        assert_eq!(v.state(task).await, TaskState::Todo);
        assert_eq!(v.undo("create").await, TAKEN);
        assert!(v.read(task).await.deleted);
        assert_eq!(v.redo("create").await, TAKEN);
        assert_eq!(v.redo("complete").await, TAKEN);
        // Finished again, so at the time of the redo.
        let now = v.read(task).await;
        assert_eq!((now.state, now.deleted), (TaskState::Done, false));
    }
}

/// What names the entity names it still: a task in a new stream, a task that
/// waits on a new one, a block that holds it, and a file attached to it.
#[tokio::test]
async fn what_names_a_redone_entity_still_finds_it() {
    let v = Vault::new().await;
    let stream = v.act(create(EntityKind::Stream, NEW), "stream").await;
    let blocker = v.act(create(EntityKind::Task, "first"), "first").await;
    let task = v.act(create(EntityKind::Task, "second"), "second").await;
    let edit = Command::UpdateTask {
        id: task,
        patch: TaskPatch {
            stream_id: Some(Some(stream)),
            blocked_by: Some(vec![blocker]),
            ..TaskPatch::default()
        },
    };
    v.act(edit, "place").await;
    let mut block = create(EntityKind::Block, NEW);
    if let Command::CreateBlock(BlockDraft {
        tasks, stream_id, ..
    }) = &mut block
    {
        *tasks = vec![task];
        *stream_id = Some(stream);
    }
    let block = v.act(block, "block").await;
    v.act(scan(task), "attach").await;
    let (task_was, block_was) = (v.whole(task).await, v.whole(block).await);

    let labels = ["stream", "first", "second", "place", "block", "attach"];
    for _ in 0..2 {
        for label in labels.iter().rev() {
            assert_eq!(v.undo(label).await, TAKEN, "undo {label}");
        }
        for label in labels {
            assert_eq!(v.redo(label).await, TAKEN, "redo {label}");
        }
        assert_eq!(v.whole(task).await, task_was);
        assert_eq!(v.whole(block).await, block_was);
        let files = v.core.query(Query::TaskAttachments(task)).await;
        match files.unwrap() {
            QueryResult::Attachments(a) => assert_eq!(a.len(), 1),
            other => panic!("{other:?}"),
        }
    }
}

/// Undoing a context's create takes its tag off the tasks that have it, and the
/// redo puts it back.
#[tokio::test]
async fn a_redone_context_is_on_its_tasks_again() {
    let v = Vault::new().await;
    let tag = v.act(create(EntityKind::Context, NEW), "create").await;
    let mut tagged = create(EntityKind::Task, "tagged");
    if let Command::CreateTask(draft) = &mut tagged {
        draft.contexts = vec![tag];
    }
    let task = v.elsewhere(tagged).await;
    assert_eq!(v.undo("create").await, TAKEN);
    assert!(v.read(task).await.contexts.is_empty());
    assert_eq!(v.redo("create").await, TAKEN);
    assert!(v.read(task).await.contexts.contains(&tag));
}

/// An edit another device made while the create was undone is there when the
/// redo brings the entity back.
#[tokio::test]
async fn a_redone_create_keeps_what_another_device_wrote_since() {
    let v = Vault::new().await;
    let task = v.act(create(EntityKind::Task, OLD), "create").await;
    v.undo("create").await;
    v.elsewhere(rename(task)).await;
    assert_eq!(v.redo("create").await, TAKEN);
    let now = v.read(task).await;
    assert_eq!((now.title.as_str(), now.deleted), (NEW, false));
    assert_eq!(v.undo("create").await, TAKEN);
    assert!(v.read(task).await.deleted);
}

/// Deleting a routine takes back its untouched occurrences and restoring it
/// gives them again. A step on one goes on after either, whether it is the
/// routine's create that is undone and redone or a deletion of its own.
#[tokio::test]
async fn the_steps_on_an_occurrence_go_on_after_its_routine_is_back() {
    for step in ["skip", "give back", "complete", "delete"] {
        for around in ["create", "delete routine"] {
            let why = format!("{step}, {around}");
            let v = Vault::new().await;
            let routine = v.act(create(EntityKind::Routine, NEW), "create").await;
            let (key, task) = first_occurrence(&v, routine).await;
            let skip = Command::SkipRoutineOccurrence {
                id: routine,
                occurrence_key: key.clone(),
            };
            let cmd = match step {
                "skip" => skip,
                "give back" => {
                    v.elsewhere(skip).await;
                    Command::UnskipRoutineOccurrence {
                        id: routine,
                        occurrence_key: key,
                    }
                }
                "complete" => Command::CompleteTask(task),
                _ => Command::DeleteTask(task),
            };
            let found = standing(&v, task).await;
            v.act(cmd, step).await;
            let left = standing(&v, task).await;
            assert_ne!(left, found, "{why}");
            if around == "delete routine" {
                v.act(Command::DeleteRoutine(routine), around).await;
            }
            for _ in 0..3 {
                if around == "delete routine" {
                    assert_eq!(v.undo(around).await, TAKEN, "{why}");
                    assert_eq!(standing(&v, task).await, left, "{why}");
                }
                assert_eq!(v.undo(step).await, TAKEN, "{why}");
                assert_eq!(standing(&v, task).await, found, "{why}");
                assert_eq!(v.undo("create").await, TAKEN, "{why}");
                // One that was worked on stays without its routine.
                let taken = matches!(step, "skip" | "give back");
                assert_eq!(v.read(task).await.deleted, taken, "{why}");
                assert_eq!(v.redo("create").await, TAKEN, "{why}");
                assert_eq!(standing(&v, task).await, found, "{why}");
                assert_eq!(v.redo(step).await, TAKEN, "{why}");
                assert_eq!(standing(&v, task).await, left, "{why}");
                if around == "delete routine" {
                    assert_eq!(v.redo(around).await, TAKEN, "{why}");
                }
            }
        }
    }
}

/// What another device does to an occurrence while its routine is deleted is
/// no part of the routine's return, so the step on it leaves it.
#[tokio::test]
async fn an_occurrence_another_device_deleted_since_is_left() {
    let v = Vault::new().await;
    let routine = v.act(create(EntityKind::Routine, NEW), "create").await;
    let (occurrence_key, task) = first_occurrence(&v, routine).await;
    let skip = Command::SkipRoutineOccurrence {
        id: routine,
        occurrence_key,
    };
    v.act(skip, "skip").await;
    v.undo("skip").await;
    v.undo("create").await;
    v.elsewhere(Command::Restore(task)).await;
    v.elsewhere(Command::DeleteTask(task)).await;
    assert_eq!(v.redo("create").await, TAKEN);
    assert!(v.read(task).await.deleted, "theirs");
    assert_eq!(v.redo("skip").await, (false, 1));
}

/// Whether a task is there, and its state.
async fn standing(v: &Vault, id: EntityRef) -> (bool, TaskState) {
    let t = v.read(id).await;
    (!t.deleted, t.state)
}

/// The first occurrence `routine` has made.
async fn first_occurrence(v: &Vault, routine: EntityRef) -> (OccurrenceKey, EntityRef) {
    let QueryResult::Routine(r) = v.core.query(Query::EntityById(routine)).await.unwrap() else {
        panic!("a routine");
    };
    let mut day = jiff::civil::date(2026, 1, 1);
    for _ in 0..14 {
        for hour in 0..24 {
            let key = OccurrenceKey::from(format!("{day}T{hour:02}:00").as_str());
            let task = r.occurrence_task_id(&key);
            if v.core.query(Query::EntityById(task)).await.is_ok() {
                return (key, task);
            }
        }
        day = day.tomorrow().unwrap();
    }
    panic!("an occurrence");
}

/// What marks a task's row follows an attach that is undone and redone: the
/// redo attaches the file again, and it counts once.
#[tokio::test]
async fn a_tasks_attachment_count_follows_undo_and_redo() {
    let v = Vault::new().await;
    let task = v.task("File the expenses").await;
    let count = || async {
        match v.core.query(Query::AttachmentCounts).await {
            Ok(QueryResult::AttachmentCounts(counts)) => counts.get(&task).copied(),
            other => panic!("{other:?}"),
        }
    };
    v.act(scan(task), "attach").await;
    assert_eq!(count().await, Some(1));
    v.undo("attach").await;
    assert_eq!(count().await, None, "undone");
    v.redo("attach").await;
    assert_eq!(count().await, Some(1), "redone");
    v.undo("attach").await;
    assert_eq!(count().await, None, "undone again");
}
