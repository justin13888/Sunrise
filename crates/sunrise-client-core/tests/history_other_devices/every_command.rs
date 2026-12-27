//! Every command a step can hold, against what another device can do to the
//! entity it names between the step and its undo, and between the undo and
//! its redo: delete it, finish it, or take the name the replay would write.
//!
//! Whatever it was, the replay is no error, the other device's write stands,
//! and the older step can still be undone.

use super::*;
use sunrise_domain::{
    AttachmentDraft, ContextPatch, DeferTarget, PlacePatch, RoutinePatch, SavedViewPatch,
    ShiftPatch, StreamPatch,
};

/// The name an entity has before a step, and the one the step gives it.
pub(super) const OLD: &str = "old";
pub(super) const NEW: &str = "new";

/// What another device does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Theirs {
    Deletes,
    Finishes,
    TakesTheName,
}

/// What a replay answered: whether it wrote, and how many rows it left out.
type Answer = (bool, usize);

/// It took the whole step.
const TAKEN: Answer = (true, 0);
/// It left the one row alone.
const LEFT: Answer = (false, 1);
/// It left something of the first row and wrote the rest.
const PART: Answer = (true, 1);

/// One command, and what its undo and its redo answer to each of [`Theirs`],
/// in that order.
struct Case {
    name: &'static str,
    /// The command, over two entities of the kind `on`. One that names one
    /// entity takes the first.
    command: Box<dyn Fn(EntityRef, EntityRef) -> Command>,
    on: EntityKind,
    /// What another device did to the two before the step.
    before: Option<fn(EntityRef, EntityRef) -> Command>,
    undo: [Answer; 3],
    redo: [Answer; 3],
}

/// The create of an entity of `kind` called `name`.
pub(super) fn create(kind: EntityKind, name: &str) -> Command {
    let (mut create, _) = deletable()
        .into_iter()
        .find(|(_, delete)| kind == deleted_kind(*delete))
        .expect("a kind that can be deleted");
    let called = match &mut create {
        Command::CreateTask(d) => &mut d.title,
        Command::CreateStream(d) => &mut d.name,
        Command::CreateContext(d) => &mut d.name,
        Command::CreateRoutine(d) => &mut d.template.title,
        Command::CreateBlock(d) => d.title.get_or_insert_default(),
        Command::CreateSavedView(d) => &mut d.name,
        Command::CreatePlace(d) => &mut d.name,
        Command::CreateShift(d) => &mut d.name,
        other => panic!("{other:?}"),
    };
    name.clone_into(called);
    create
}

fn deleted_kind(delete: DeleteOf) -> EntityKind {
    match delete(EntityRef::new(EntityKind::Task, [1; 16])) {
        Command::DeleteTask(_) => EntityKind::Task,
        Command::DeleteStream { .. } => EntityKind::Stream,
        Command::DeleteContext(_) => EntityKind::Context,
        Command::DeleteRoutine(_) => EntityKind::Routine,
        Command::DeleteBlock { .. } => EntityKind::Block,
        Command::DeleteSavedView(_) => EntityKind::SavedView,
        Command::DeletePlace(_) => EntityKind::Place,
        Command::DeleteShift(_) => EntityKind::Shift,
        other => panic!("{other:?}"),
    }
}

pub(super) fn delete(id: EntityRef) -> Command {
    deletable()
        .into_iter()
        .map(|(_, delete)| delete)
        .find(|delete| deleted_kind(*delete) == id.kind())
        .map_or(Command::DetachFile(id), |delete| delete(id))
}

/// An edit of `id` that gives it the name `name`.
pub(super) fn rename(id: EntityRef) -> Command {
    let name = Some(NEW.to_owned());
    match id.kind() {
        EntityKind::Task => Command::UpdateTask {
            id,
            patch: TaskPatch {
                title: name,
                ..TaskPatch::default()
            },
        },
        EntityKind::Stream => Command::UpdateStream {
            id,
            patch: StreamPatch {
                name,
                ..StreamPatch::default()
            },
        },
        EntityKind::Context => Command::UpdateContext {
            id,
            patch: ContextPatch {
                name,
                ..ContextPatch::default()
            },
        },
        EntityKind::Routine => Command::UpdateRoutine {
            id,
            scope: sunrise_domain::RoutineScope::All,
            patch: RoutinePatch {
                paused: Some(true),
                ..RoutinePatch::default()
            },
        },
        EntityKind::SavedView => Command::UpdateSavedView {
            id,
            patch: SavedViewPatch {
                name,
                ..SavedViewPatch::default()
            },
        },
        EntityKind::Place => Command::UpdatePlace {
            id,
            patch: PlacePatch {
                name,
                ..PlacePatch::default()
            },
        },
        EntityKind::Shift => Command::UpdateShift {
            id,
            patch: ShiftPatch {
                name,
                ..ShiftPatch::default()
            },
        },
        other => panic!("{other:?}"),
    }
}

fn update(patch: TaskPatch) -> BulkTaskAction {
    BulkTaskAction::Update(Box::new(patch))
}

fn day() -> SunriseTime {
    SunriseTime::all_day(jiff::civil::date(2026, 1, 9))
}

pub(super) fn scan(parent: EntityRef) -> Command {
    Command::AttachFile(AttachmentDraft {
        parent,
        filename: "scan.pdf".into(),
        mime_type: "application/pdf".into(),
        size_bytes: 1,
        blob_key: [1; 32],
        blob_id: [1; 16],
        chunk_count: 1,
        content_hash: [1; 32],
        ciphertext_hash: [1; 32],
        width: None,
        height: None,
        thumbnail: None,
    })
}

/// An edit case: `command` over entities of `on`.
fn case(
    name: &'static str,
    on: EntityKind,
    command: impl Fn(EntityRef, EntityRef) -> Command + 'static,
    undo: [Answer; 3],
    redo: [Answer; 3],
) -> Case {
    Case {
        name,
        command: Box::new(command),
        on,
        before: None,
        undo,
        redo,
    }
}

#[expect(clippy::too_many_lines, reason = "a flat table, one row per command")]
fn cases() -> Vec<Case> {
    use EntityKind::{Block, Context, Place, Routine, SavedView, Shift, Stream, Task};
    let all = [TAKEN; 3];
    // A task's deletion, or its ending, is no longer the step's.
    let deletion = [LEFT, TAKEN, TAKEN];
    let ending = [TAKEN, LEFT, TAKEN];
    let mixed = |a, b| {
        let title = |t: &str| TaskPatch {
            title: Some(t.into()),
            state: Some(TaskState::Done),
            ..TaskPatch::default()
        };
        bulk(&[a, b], &update(title(NEW)))
    };
    let mut cases = vec![
        case(
            "complete",
            Task,
            |a, _| Command::CompleteTask(a),
            ending,
            ending,
        ),
        case(
            "defer",
            Task,
            |id, _| Command::DeferTaskTo { id, to: day() },
            all,
            all,
        ),
        case("move to a stream", Task, to_a_stream, all, all),
        case(
            "triage: defer",
            Task,
            |a, b| {
                over(
                    a,
                    b,
                    TriageAction::Defer {
                        to: DeferTarget::At(day()),
                    },
                )
            },
            all,
            [PART, TAKEN, TAKEN],
        ),
        case(
            "triage: done",
            Task,
            |a, b| over(a, b, done_on_new_year()),
            [TAKEN, PART, TAKEN],
            [PART, PART, TAKEN],
        ),
        case(
            "triage: drop",
            Task,
            |a, b| over(a, b, dropped()),
            [TAKEN, PART, TAKEN],
            [PART, PART, TAKEN],
        ),
        case(
            "triage: keep",
            Task,
            |a, b| over(a, b, TriageAction::Keep),
            all,
            [PART, TAKEN, TAKEN],
        ),
        case(
            "triage: never stale",
            Task,
            |a, b| over(a, b, TriageAction::NeverStale),
            all,
            [PART, TAKEN, TAKEN],
        ),
        case(
            "mark triaged",
            Task,
            |a, b| Command::MarkTriaged { ids: vec![a, b] },
            all,
            all,
        ),
        case(
            "wait on a task",
            Task,
            |id, blocker| Command::SetBlocker {
                id,
                blocker,
                waits: true,
            },
            all,
            all,
        ),
        Case {
            before: Some(|a, b| Command::MarkTriaged { ids: vec![a, b] }),
            ..case(
                "return to the inbox",
                Task,
                |a, b| Command::ReturnToInbox { ids: vec![a, b] },
                all,
                all,
            )
        },
        case(
            "reorder",
            Task,
            |a, b| Command::MoveTasks {
                ids: vec![b, a],
                after: None,
                before: None,
            },
            all,
            all,
        ),
        case(
            "bulk: complete",
            Task,
            |a, b| bulk(&[a, b], &BulkTaskAction::Complete),
            [TAKEN, PART, TAKEN],
            [TAKEN, PART, TAKEN],
        ),
        case(
            "bulk: edit and complete",
            Task,
            mixed,
            [TAKEN, PART, TAKEN],
            [TAKEN, PART, TAKEN],
        ),
        case(
            "bulk: defer",
            Task,
            |a, b| bulk(&[a, b], &BulkTaskAction::DeferTo(day())),
            all,
            all,
        ),
        case(
            "bulk: delete",
            Task,
            |a, b| bulk(&[a, b], &BulkTaskAction::Delete),
            [PART, TAKEN, TAKEN],
            [PART, TAKEN, TAKEN],
        ),
        Case {
            before: Some(|a, b| bulk(&[a, b], &BulkTaskAction::Delete)),
            ..case(
                "bulk: restore",
                Task,
                |a, b| bulk(&[a, b], &BulkTaskAction::Restore),
                [PART, TAKEN, TAKEN],
                [PART, TAKEN, TAKEN],
            )
        },
        case("attach", Task, |a, _| scan(a), deletion, all),
        case(
            "end a shift",
            Shift,
            |id, _| Command::EndShift { id, at: None },
            [LEFT, TAKEN, TAKEN],
            [LEFT, TAKEN, TAKEN],
        ),
    ];
    for on in [
        Task, Stream, Context, Routine, Block, SavedView, Place, Shift,
    ] {
        // The vault takes an edit of a deleted task, stream, context or
        // routine, and a context's name can be one only once.
        let deleted = if matches!(on, SavedView | Place | Shift) {
            LEFT
        } else {
            TAKEN
        };
        let named = if on == Context { LEFT } else { TAKEN };
        if on != Block {
            let answers = [deleted, TAKEN, named];
            cases.push(case("edit", on, |a, _| rename(a), answers, answers));
        }
        cases.push(case("delete", on, |a, _| delete(a), deletion, deletion));
        cases.push(Case {
            before: Some(|a, _| delete(a)),
            ..case(
                "restore",
                on,
                |a, _| Command::Restore(a),
                deletion,
                deletion,
            )
        });
        // Its redo restores the entity, as the undo of a delete does.
        cases.push(case(
            "create",
            on,
            move |_, _| create(on, NEW),
            deletion,
            deletion,
        ));
    }
    cases
}

fn over(a: EntityRef, b: EntityRef, action: TriageAction) -> Command {
    triage(&[a, b], action)
}

fn to_a_stream(id: EntityRef, _: EntityRef) -> Command {
    Command::PromoteToStream {
        id,
        stream: EntityRef::new(EntityKind::Stream, [3; 16]),
    }
}

/// Everything another device's write must keep: whether the entity is
/// deleted, and the ending of a task.
pub(super) async fn kept(v: &Vault, id: EntityRef) -> (bool, Option<Task>) {
    match v.core.query(Query::EntityById(id)).await.unwrap() {
        QueryResult::Task(t) => (t.deleted, Some(*t)),
        QueryResult::Stream(s) => (s.deleted, None),
        QueryResult::Context(c) => (c.deleted, None),
        QueryResult::Routine(r) => (r.deleted, None),
        QueryResult::Blocks(b) => (b[0].block.deleted, None),
        QueryResult::Attachments(a) => (a[0].deleted, None),
        QueryResult::SavedViews(s) => (s[0].deleted, None),
        QueryResult::Places(p) => (p[0].deleted, None),
        QueryResult::Shifts(s) => (s[0].deleted, None),
        other => panic!("{other:?}"),
    }
}

impl Theirs {
    /// Do it to `id`. `name` is the one the replay would write.
    async fn happens(self, v: &Vault, id: EntityRef, name: &str) {
        let deleted = kept(v, id).await.0;
        match self {
            Self::Deletes => {
                if deleted && id.kind() != EntityKind::Attachment {
                    v.elsewhere(Command::Restore(id)).await;
                }
                v.elsewhere(delete(id)).await;
            }
            Self::Finishes if id.kind() == EntityKind::Task => {
                if v.state(id).await != TaskState::Todo {
                    v.elsewhere(set_state(id, TaskState::Todo)).await;
                }
                v.elsewhere(Command::CompleteTask(id)).await;
            }
            Self::Finishes => {}
            Self::TakesTheName if id.kind() == EntityKind::Attachment => {}
            Self::TakesTheName => {
                // Refused for a context that still holds the name itself.
                let _ = v.core.submit(create(id.kind(), name)).await;
            }
        }
    }

    /// Assert that what it did to `id` still stands, as `then` held it.
    async fn stands(self, v: &Vault, id: EntityRef, then: &(bool, Option<Task>), what: &str) {
        let now = kept(v, id).await;
        match (self, &now.1, &then.1) {
            (Self::Deletes, ..) => assert!(now.0, "{what}: still deleted"),
            (Self::Finishes, Some(now), Some(then)) => {
                assert_eq!(now.state, then.state, "{what}");
                assert_eq!(now.completed_at, then.completed_at, "{what}");
                assert_eq!(now.cancel_reason, then.cancel_reason, "{what}");
            }
            _ => {}
        }
    }
}

#[tokio::test]
async fn an_undo_of_every_command_leaves_other_devices_their_writes() {
    every_command(false).await;
}

#[tokio::test]
async fn a_redo_of_every_command_leaves_other_devices_their_writes() {
    every_command(true).await;
}

/// Each command, and each thing another device does before the undo of it, or
/// before the redo when `redoing`.
async fn every_command(redoing: bool) {
    for case in cases() {
        let theirs = [Theirs::Deletes, Theirs::Finishes, Theirs::TakesTheName];
        for (theirs, (undo, redo)) in theirs.into_iter().zip(case.undo.into_iter().zip(case.redo)) {
            // Only a task has an ending.
            if theirs == Theirs::Finishes && case.on != EntityKind::Task {
                continue;
            }
            let what = format!("{} {:?}, {theirs:?}, redo: {redoing}", case.name, case.on);
            let v = Vault::new().await;
            let older = v.task("Older").await;
            v.act(Command::CompleteTask(older), "older").await;
            let ids = [
                v.elsewhere(create(case.on, OLD)).await,
                v.elsewhere(create(case.on, "another")).await,
            ];
            if let Some(before) = case.before {
                v.elsewhere(before(ids[0], ids[1])).await;
            }
            let touched = v.act((case.command)(ids[0], ids[1]), "step").await;
            let id = if matches!(case.name, "create" | "attach") {
                touched
            } else {
                ids[0]
            };

            if redoing {
                assert_eq!(v.undo("step").await, TAKEN, "{what}: the undo before");
            }
            let name = if redoing || case.name == "create" {
                NEW
            } else {
                OLD
            };
            theirs.happens(&v, id, name).await;
            let then = kept(&v, id).await;
            let (answer, expected) = if redoing {
                (v.redo("step").await, redo)
            } else {
                (v.undo("step").await, undo)
            };
            assert_eq!(answer, expected, "{what}");
            theirs.stands(&v, id, &then, &what).await;

            // It can be replayed the other way exactly when it wrote.
            let labels = v.history.labels();
            let other_way = if redoing { labels.undo } else { labels.redo };
            assert_eq!(other_way.as_deref() == Some("step"), answer.0, "{what}");
            if redoing && answer.0 {
                v.undo("step").await;
                theirs.stands(&v, id, &then, &what).await;
            }
            assert_eq!(v.undo("older").await, TAKEN, "{what}: the older step");
            assert_eq!(v.state(older).await, TaskState::Todo, "{what}");
        }
    }
}
